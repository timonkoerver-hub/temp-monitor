//! What the documented registers of AMD and Intel processors have in common.

use std::time::{Duration, Instant};

use super::processors::Stop;
use crate::model::{Channel, Unit};

/// A counter reading older than this says nothing about now. After standby the counters may also
/// have started again, which a 32 bit counter does not show.
const LONGEST_INTERVAL: Duration = Duration::from_secs(5);

/// Values that this processor model can deliver, known without access to its registers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub temp: bool,
    pub temp_limit: bool,
    pub power: bool,
    pub power_limit: bool,
    pub voltage: bool,
    pub clocks: bool,
    pub core_temps: bool,
}

/// Names one value of [`Readings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Temp,
    TempLimit,
    Power,
    PowerLimit,
    Voltage,
    HighestClock,
    CoreClock(usize),
    CoreTemp(usize),
}

impl Capabilities {
    pub fn channels(self, cores: usize) -> Vec<(Field, Channel)> {
        let package = [
            (self.temp, Field::Temp, "cpu.temp", "Temperatur", Unit::Celsius),
            (
                self.temp_limit,
                Field::TempLimit,
                "cpu.temp.limit",
                "Temperaturgrenze",
                Unit::Celsius,
            ),
            (self.power, Field::Power, "cpu.ppt", "Leistung gesamt", Unit::Watt),
            (self.power_limit, Field::PowerLimit, "cpu.ppt.limit", "Leistungsgrenze", Unit::Watt),
            (self.voltage, Field::Voltage, "cpu.voltage", "Kernspannung", Unit::Volt),
            (
                self.clocks && cores > 0,
                Field::HighestClock,
                "cpu.clock",
                "Höchster Kerntakt",
                Unit::Megahertz,
            ),
        ];
        let mut channels: Vec<(Field, Channel)> = package
            .into_iter()
            .filter(|(available, ..)| *available)
            .map(|(_, field, id, label, unit)| (field, Channel::measured(id, label, unit)))
            .collect();
        for core in 0..cores {
            let mut push = |field, id, label, unit| {
                let number = core + 1;
                let id = format!("cpu.core.{number}.{id}");
                let label = format!("Kern {number} {label}");
                channels.push((field, Channel::measured(id, label, unit)));
            };
            if self.clocks {
                push(Field::CoreClock(core), "clock", "Takt", Unit::Megahertz);
            }
            if self.core_temps {
                push(Field::CoreTemp(core), "temp", "Temperatur", Unit::Celsius);
            }
        }
        channels
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Readings {
    pub temp: Option<f32>,
    pub temp_limit: Option<f32>,
    pub power: Option<f32>,
    pub power_limit: Option<f32>,
    pub voltage: Option<f32>,
    pub core_clocks: Vec<Option<f32>>,
    pub core_temps: Vec<Option<f32>>,
}

impl Readings {
    pub fn new(cores: usize) -> Self {
        Self { core_clocks: vec![None; cores], core_temps: vec![None; cores], ..Self::default() }
    }

    /// Every register failed, so the connection to the driver is probably gone.
    pub fn is_empty(&self) -> bool {
        let package = [self.temp, self.temp_limit, self.power, self.power_limit, self.voltage];
        package.iter().chain(&self.core_clocks).chain(&self.core_temps).all(Option::is_none)
    }

    pub fn get(&self, field: Field) -> Option<f32> {
        match field {
            Field::Temp => self.temp,
            Field::TempLimit => self.temp_limit,
            Field::Power => self.power,
            Field::PowerLimit => self.power_limit,
            Field::Voltage => self.voltage,
            Field::HighestClock => self.core_clocks.iter().copied().flatten().reduce(f32::max),
            Field::CoreClock(core) => self.core_clocks.get(core).copied().flatten(),
            Field::CoreTemp(core) => self.core_temps.get(core).copied().flatten(),
        }
    }
}

/// Last reading of a counter that only goes up.
#[derive(Debug, Clone, Copy, Default)]
struct Counter(Option<(Instant, u64)>);

impl Counter {
    /// Increase per second since the previous reading. `difference` takes the older value first.
    fn rate(
        &mut self,
        now: Instant,
        value: u64,
        difference: impl FnOnce(u64, u64) -> Option<u64>,
    ) -> Option<f64> {
        let (then, before) = self.0.replace((now, value))?;
        let elapsed = now.checked_duration_since(then)?;
        if elapsed.is_zero() || elapsed > LONGEST_INTERVAL {
            return None;
        }
        Some(difference(before, value)? as f64 / elapsed.as_secs_f64())
    }
}

/// Package power from an energy counter with 32 bits. AMD and Intel use the same format: the
/// unit register holds the exponent of the energy unit in bits 12:8.
#[derive(Debug)]
pub struct EnergyMeter {
    joules_per_step: f64,
    counter: Counter,
}

impl EnergyMeter {
    pub fn new(unit_register: u64) -> Self {
        let exponent = (unit_register >> 8 & 0x1F) as i32;
        Self { joules_per_step: 0.5f64.powi(exponent), counter: Counter::default() }
    }

    /// Average power in watts since the previous call.
    pub fn watts(&mut self, now: Instant, register: u64) -> Option<f32> {
        // The counter starts again at 0 after a few minutes under load.
        let steps = self.counter.rate(now, register & 0xFFFF_FFFF, |before, after| {
            Some(u64::from((after as u32).wrapping_sub(before as u32)))
        })?;
        // A running processor needs energy. A counter that stands still is not implemented.
        Some((steps * self.joules_per_step) as f32).filter(|watts| *watts > 0.0)
    }
}

/// Effective clock from the register APERF, which counts the clock cycles of a logical processor
/// and stands still while it sleeps. Sleeping cores therefore show a low value, as in the PM
/// table and in Ryzen Master. No base clock is needed, so different core types do not matter.
#[derive(Debug, Default)]
pub struct ClockMeter(Vec<Counter>);

impl ClockMeter {
    /// The two threads of a core count separately. The core gets the value of the busier one,
    /// because how much they were awake at the same time is unknown.
    pub fn record(&mut self, stop: Stop, now: Instant, cycles: u64, readings: &mut Readings) {
        if self.0.len() <= stop.processor {
            self.0.resize(stop.processor + 1, Counter::default());
        }
        let clock = self.0[stop.processor]
            .rate(now, cycles, |before, after| after.checked_sub(before))
            .map(|hertz| (hertz / 1e6) as f32)
            // The reading itself takes cycles. More than 10 GHz is a counter that was reset.
            .filter(|megahertz| *megahertz > 0.0 && *megahertz < 10_000.0);
        if let Some(slot) = readings.core_clocks.get_mut(stop.core) {
            *slot = [*slot, clock].into_iter().flatten().reduce(f32::max);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn power_uses_unit_time_and_wrap_around() {
        // Default unit of both makers: 2^-16 J on AMD, here 2^-14 J as on Intel Core.
        let mut meter = EnergyMeter::new(0x000A_0E03);
        let start = Instant::now();
        assert_eq!(meter.watts(start, 0xFFFF_0000), None);
        // 0x0001_0000 steps to the wrap around and 0x0009_0000 after it are 40 J in 0.5 s.
        assert_eq!(meter.watts(start + SECOND / 2, 0x0009_0000), Some(80.0));
        // The upper half of the register is reserved.
        assert_eq!(meter.watts(start + SECOND * 3 / 2, 0xABCD_0000_000D_0000), Some(16.0));
        assert_eq!(meter.watts(start + SECOND * 5 / 2, 0x000D_0000), None, "stands still");
    }

    #[test]
    fn long_gaps_only_start_a_new_interval() {
        let mut meter = EnergyMeter::new(0x0A_0E03);
        let start = Instant::now();
        assert_eq!(meter.watts(start, 1 << 20), None);
        assert_eq!(meter.watts(start + SECOND * 60, 0), None);
        assert_eq!(meter.watts(start + SECOND * 61, 1 << 14), Some(1.0));
        assert_eq!(meter.watts(start + SECOND * 61, 1 << 15), None, "no time has passed");
    }

    #[test]
    fn core_clock_is_the_one_of_the_busier_thread() {
        let stops = [(0, true, 0), (0, false, 1), (1, true, 2)]
            .map(|(core, first_of_core, processor)| Stop { core, first_of_core, processor });
        let mut meter = ClockMeter::default();
        let start = Instant::now();
        let mut read = |now, cycles: [u64; 3]| {
            let mut readings = Readings::new(2);
            for (stop, cycles) in stops.into_iter().zip(cycles) {
                meter.record(stop, now, cycles, &mut readings);
            }
            readings
        };
        assert_eq!(read(start, [0, 0, 9_000_000_000]).core_clocks, [None, None]);
        let readings = read(start + SECOND * 2, [1_000_000_000, 9_000_000_000, 9_100_000_000]);
        assert_eq!(readings.core_clocks, [Some(4500.0), Some(50.0)]);
        assert_eq!(readings.get(Field::HighestClock), Some(4500.0));
        assert_eq!(readings.get(Field::CoreClock(1)), Some(50.0));
        // A counter that went back or jumped was reset.
        let readings = read(start + SECOND * 3, [0, 9_000_000_000, u64::MAX]);
        assert_eq!(readings.core_clocks, [None, None]);
    }

    #[test]
    fn channels_follow_the_capabilities() {
        let ids = |capabilities: Capabilities, cores| -> Vec<String> {
            capabilities.channels(cores).into_iter().map(|(_, channel)| channel.id).collect()
        };
        assert!(ids(Capabilities::default(), 8).is_empty());
        let clocks = Capabilities { clocks: true, ..Default::default() };
        assert!(ids(clocks, 0).is_empty());
        assert_eq!(ids(clocks, 2), ["cpu.clock", "cpu.core.1.clock", "cpu.core.2.clock"]);
    }
}
