//! Reads all monitors once per second and keeps minimum, maximum and recent history.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::model::{Channel, Earlier, Monitor};

pub const INTERVAL: Duration = Duration::from_secs(1);
/// Number of samples in the history graph: 60 seconds.
pub const HISTORY: usize = 60;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Series {
    pub now: Option<f32>,
    pub min: Option<f32>,
    pub max: Option<f32>,
    /// Oldest first. Gaps stay gaps.
    pub history: VecDeque<Option<f32>>,
}

impl Series {
    fn push(&mut self, value: Option<f32>) {
        // A NaN from a raw register would otherwise poison minimum and maximum.
        let value = value.filter(|v| v.is_finite());
        self.now = value;
        if let Some(v) = value {
            self.min = Some(self.min.map_or(v, |m| m.min(v)));
            self.max = Some(self.max.map_or(v, |m| m.max(v)));
        }
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(value);
    }
}

pub struct Sampler {
    monitors: Vec<Box<dyn Monitor>>,
    channels: Vec<Channel>,
    series: Vec<Series>,
    buffer: Vec<Option<f32>>,
}

impl Sampler {
    pub fn new(monitors: Vec<Box<dyn Monitor>>) -> Self {
        let channels: Vec<Channel> =
            monitors.iter().flat_map(|m| m.channels().iter().cloned()).collect();
        Self {
            series: vec![Series::default(); channels.len()],
            buffer: vec![None; channels.len()],
            monitors,
            channels,
        }
    }

    pub fn channels(&self) -> &[Channel] {
        &self.channels
    }

    /// Same order as [`Sampler::channels`].
    pub fn series(&self) -> &[Series] {
        &self.series
    }

    pub fn reset_min_max(&mut self) {
        for series in &mut self.series {
            series.min = series.now;
            series.max = series.now;
        }
    }

    pub fn sample(&mut self) {
        self.buffer.fill(None);
        let mut start = 0;
        for monitor in &mut self.monitors {
            let (values, rest) = self.buffer.split_at_mut(start);
            let len = monitor.channels().len();
            let earlier = Earlier { channels: &self.channels[..start], values };
            monitor.read(earlier, &mut rest[..len]);
            start += len;
        }
        for (series, value) in self.series.iter_mut().zip(&self.buffer) {
            series.push(*value);
        }
    }
}

/// Start of the next sample. Stays on the one second grid, and skips missed slots after
/// standby instead of catching up.
pub fn next_tick(previous: Instant, now: Instant) -> Instant {
    let next = previous + INTERVAL;
    if next > now { next } else { now + INTERVAL }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Unit;

    struct Fake(Vec<Channel>, Vec<Vec<Option<f32>>>);

    impl Monitor for Fake {
        fn channels(&self) -> &[Channel] {
            &self.0
        }
        fn read(&mut self, _: Earlier<'_>, out: &mut [Option<f32>]) {
            if !self.1.is_empty() {
                out.copy_from_slice(&self.1.remove(0));
            }
        }
    }

    fn fake(id: &str, values: Vec<Option<f32>>) -> Box<dyn Monitor> {
        Box::new(Fake(
            vec![Channel::measured(id, id, Unit::Celsius)],
            values.into_iter().map(|v| vec![v]).collect(),
        ))
    }

    #[test]
    fn keeps_channels_of_several_monitors_apart() {
        let mut sampler =
            Sampler::new(vec![fake("a", vec![Some(1.0)]), fake("b", vec![Some(2.0)])]);
        sampler.sample();
        assert_eq!(sampler.channels()[1].id, "b");
        assert_eq!(sampler.series()[0].now, Some(1.0));
        assert_eq!(sampler.series()[1].now, Some(2.0));
    }

    #[test]
    fn later_monitor_sees_earlier_values_only() {
        struct Doubled(Vec<Channel>);
        impl Monitor for Doubled {
            fn channels(&self) -> &[Channel] {
                &self.0
            }
            fn read(&mut self, earlier: Earlier<'_>, out: &mut [Option<f32>]) {
                assert_eq!(earlier.get("b"), None);
                out[0] = earlier.get("a").map(|v| v * 2.0);
            }
        }
        let doubled = Doubled(vec![Channel::estimated("b", "b", Unit::Watt)]);
        let mut sampler = Sampler::new(vec![fake("a", vec![Some(4.0)]), Box::new(doubled)]);
        sampler.sample();
        assert_eq!(sampler.series()[1].now, Some(8.0));
    }

    #[test]
    fn missing_value_leaves_a_gap_and_keeps_min_max() {
        let mut sampler =
            Sampler::new(vec![fake("a", vec![Some(5.0), None, Some(f32::NAN), Some(3.0)])]);
        for _ in 0..3 {
            sampler.sample();
        }
        assert_eq!(sampler.series()[0].now, None);
        assert_eq!(sampler.series()[0].min, Some(5.0));
        sampler.sample();
        let series = &sampler.series()[0];
        assert_eq!((series.min, series.max), (Some(3.0), Some(5.0)));
        assert_eq!(series.history, [Some(5.0), None, None, Some(3.0)]);
    }

    #[test]
    fn history_is_limited() {
        let mut sampler = Sampler::new(vec![fake("a", vec![Some(1.0); HISTORY + 5])]);
        for _ in 0..HISTORY + 5 {
            sampler.sample();
        }
        assert_eq!(sampler.series()[0].history.len(), HISTORY);
    }

    #[test]
    fn tick_stays_on_grid_and_skips_after_standby() {
        let start = Instant::now();
        let tick = next_tick(start, start + Duration::from_millis(30));
        assert_eq!(tick, start + INTERVAL);
        let late = start + Duration::from_secs(100);
        assert_eq!(next_tick(start, late), late + INTERVAL);
    }
}
