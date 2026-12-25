//! Thread that reads the sensors once per second and serves everything that must also work
//! while the window is hidden: CSV file and in-game display.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use temp_sensors::model::Channel;
use temp_sensors::rtss;
use temp_sensors::sampler::{Sampler, Series, next_tick};
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::csv_log::CsvLog;
use crate::present::Samples;
use crate::stress::Feed;
use crate::system::{Request, log_folder};

/// Switches that the UI sets and the thread reads.
#[derive(Default)]
pub struct Controls {
    pub csv: AtomicBool,
    /// The CSV file cannot be written.
    pub csv_failed: AtomicBool,
    pub overlay: AtomicBool,
    pub reset_min_max: AtomicBool,
    /// Set while a stress test runs. It ends itself without fresh values.
    pub stress: Mutex<Option<Feed>>,
    pub stop: AtomicBool,
}

pub enum Event {
    Sampled(Vec<Series>),
    ShowWindow,
    Quit,
}

pub fn start(
    mut sampler: Sampler,
    controls: Arc<Controls>,
    notify: impl Fn(Event) + Send + 'static,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let show_request = Request::show();
        let quit_request = Request::quit();
        let channels = sampler.channels().to_vec();
        let mut log: Option<CsvLog> = None;
        let mut overlay_visible = false;
        let mut tick = Instant::now();
        while !controls.stop.load(Ordering::Relaxed) {
            sampler.sample();
            if controls.reset_min_max.swap(false, Ordering::Relaxed) {
                sampler.reset_min_max();
            }
            if let Ok(mut feed) = controls.stress.lock() {
                let samples = Samples { channels: &channels, series: sampler.series() };
                feed.take_if(|feed| !feed.send(&samples));
            }
            write_log(&mut log, &channels, sampler.series(), &controls);
            if controls.overlay.load(Ordering::Relaxed) {
                overlay_visible |= rtss::show_overlay(&overlay_text(&channels, sampler.series()));
            } else if std::mem::take(&mut overlay_visible) {
                rtss::hide_overlay();
            }
            notify(Event::Sampled(sampler.series().to_vec()));
            if quit_request.wait(0) {
                notify(Event::Quit);
            }

            tick = next_tick(tick, Instant::now());
            loop {
                let rest = tick.saturating_duration_since(Instant::now());
                // Rounded up, otherwise the last fraction of a millisecond is a busy loop.
                if !show_request.wait(rest.as_micros().div_ceil(1000) as u32) {
                    break;
                }
                notify(Event::ShowWindow);
            }
        }
        if overlay_visible {
            rtss::hide_overlay();
        }
    })
}

fn write_log(
    log: &mut Option<CsvLog>,
    channels: &[Channel],
    series: &[Series],
    controls: &Controls,
) {
    if !controls.csv.load(Ordering::Relaxed) {
        *log = None;
        controls.csv_failed.store(false, Ordering::Relaxed);
        return;
    }
    let now = unsafe { GetLocalTime() };
    if !log.as_ref().is_some_and(|log| log.is_from_today(&now)) {
        *log = CsvLog::create(&log_folder(), channels, &now).ok();
    }
    let written = log.as_mut().is_some_and(|log| log.append(series, &now).is_ok());
    if !written {
        // Tries a new file in the next second.
        *log = None;
    }
    controls.csv_failed.store(!written, Ordering::Relaxed);
}

/// Values that are missing are left out.
fn overlay_text(channels: &[Channel], series: &[Series]) -> String {
    let samples = Samples { channels, series };
    let part = |name: &str, id: &str, unit: &str| {
        let now = samples.series(id)?.now?;
        Some(format!("{name} {now:.0}{unit}"))
    };
    [part("FPS", "gpu.fps", ""), part("CPU", "cpu.temp", " °C"), part("GPU", "gpu.temp", " °C")]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("   ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use temp_sensors::model::Unit;

    #[test]
    fn overlay_leaves_out_missing_values() {
        let channels =
            ["gpu.fps", "gpu.temp", "cpu.temp"].map(|id| Channel::measured(id, "", Unit::Celsius));
        let series = [None, Some(69.4), Some(82.9)].map(|now| Series { now, ..Series::default() });
        assert_eq!(overlay_text(&channels, &series), "CPU 83 °C   GPU 69 °C");
    }
}
