//! Supply rails and estimated total load.
//!
//! The power supply has no data port. The Super I/O chip of the mainboard measures the rails.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::model::{Channel, Earlier, Monitor, Unit};
use crate::pawnio::SuperIo;
use crate::platform;

const REOPEN_INTERVAL: Duration = Duration::from_secs(30);

/// One supply rail with its nominal voltage, for the tolerance track in the UI.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rail {
    /// Channel id.
    pub id: &'static str,
    /// Nominal voltage in volts.
    pub nominal: f32,
    /// Allowed deviation in both directions as a fraction of `nominal`.
    pub tolerance: f32,
    label: &'static str,
    register: u16,
    volts_per_step: f32,
}

/// Tolerance: 5 % according to the ATX specification.
///
/// Registers and the chip's own scaling (8 mV per step, 3VCC internally halved to 16 mV) are
/// those of the Linux driver `nct6775-core.c` for the NCT6798D. The board divides 5 V by 5 and
/// 12 V by 12 before the chip. LibreHardwareMonitor lists these dividers for ASUS ROG STRIX
/// X570-I, B550-I and B550-F and TUF GAMING X570-PLUS, but has no entry for the X570-F.
pub const RAILS: [Rail; 3] = [
    Rail {
        id: "psu.12v",
        nominal: 12.0,
        tolerance: 0.05,
        label: "12 V",
        register: 0x484,
        volts_per_step: 0.008 * 12.0,
    },
    Rail {
        id: "psu.5v",
        nominal: 5.0,
        tolerance: 0.05,
        label: "5 V",
        register: 0x481,
        volts_per_step: 0.008 * 5.0,
    },
    Rail {
        id: "psu.3v3",
        nominal: 3.3,
        tolerance: 0.05,
        label: "3,3 V",
        register: 0x483,
        volts_per_step: 0.008 * 2.0,
    },
];

pub struct PsuMonitor {
    channels: Vec<Channel>,
    /// [`RAILS`], or empty on a board whose scaling is not known.
    rails: &'static [Rail],
    base_load: Arc<AtomicU32>,
    chip: Option<SuperIo>,
    last_open: Instant,
}

impl PsuMonitor {
    /// `base_load` in watts covers everything except CPU and graphics card. The settings
    /// change it while the app is running.
    pub fn new(base_load: Arc<AtomicU32>) -> Self {
        if platform::has_checked_mainboard() {
            Self::with_rails(base_load, &RAILS, SuperIo::open().ok())
        } else {
            Self::with_rails(base_load, &[], None)
        }
    }

    fn with_rails(
        base_load: Arc<AtomicU32>,
        rails: &'static [Rail],
        chip: Option<SuperIo>,
    ) -> Self {
        let mut channels: Vec<Channel> =
            rails.iter().map(|rail| Channel::measured(rail.id, rail.label, Unit::Volt)).collect();
        channels.push(Channel::estimated("psu.load", "Gesamtlast", Unit::Watt));
        Self { channels, rails, base_load, chip, last_open: Instant::now() }
    }
}

impl Monitor for PsuMonitor {
    fn channels(&self) -> &[Channel] {
        &self.channels
    }

    fn read(&mut self, earlier: Earlier<'_>, out: &mut [Option<f32>]) {
        let retry = !self.rails.is_empty() && self.last_open.elapsed() >= REOPEN_INTERVAL;
        if self.chip.is_none() && retry {
            self.chip = SuperIo::open().ok();
            self.last_open = Instant::now();
        }
        let registers: Vec<u16> = self.rails.iter().map(|rail| rail.register).collect();
        let raw = self.chip.as_ref().and_then(|chip| chip.read(&registers).ok());
        if let Some(raw) = raw {
            for ((slot, rail), raw) in out.iter_mut().zip(self.rails).zip(raw) {
                *slot = volts(rail, raw);
            }
        }
        out[self.rails.len()] = total_load(earlier, self.base_load.load(Ordering::Relaxed));
    }
}

/// 0x00 and 0xFF are the ends of the converter range and never a real rail of a running PC.
fn volts(rail: &Rail, raw: u8) -> Option<f32> {
    (raw != 0x00 && raw != 0xFF).then(|| f32::from(raw) * rail.volts_per_step)
}

/// CPU socket and whole graphics card are fed separately, so nothing is counted twice.
fn total_load(earlier: Earlier<'_>, base_load: u32) -> Option<f32> {
    Some(earlier.get("cpu.ppt")? + earlier.get("gpu.power")? + base_load as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Voltages of all samples in a recording, in the order of [`RAILS`].
    fn recorded(text: &str) -> Vec<[f32; 3]> {
        text.lines()
            .filter(|line| line.starts_with("sio["))
            .map(|line| {
                RAILS.map(|rail| {
                    let key = format!("sio[{:03x}]=", rail.register);
                    let start = line.find(&key).unwrap() + key.len();
                    let raw = u8::from_str_radix(&line[start..start + 2], 16).unwrap();
                    volts(&rail, raw).unwrap()
                })
            })
            .collect()
    }

    fn read_load(monitor: &mut PsuMonitor, ppt: Option<f32>, gpu: Option<f32>) -> Option<f32> {
        let channels = [
            Channel::measured("cpu.ppt", "", Unit::Watt),
            Channel::measured("gpu.power", "", Unit::Watt),
        ];
        let mut out = [None; 4];
        monitor.read(Earlier { channels: &channels, values: &[ppt, gpu] }, &mut out);
        assert_eq!(out[..3], [None; 3]);
        out[3]
    }

    #[test]
    fn recorded_rails_match_nominal_voltage() {
        let mut samples = recorded(include_str!("../../fixtures/registers.txt"));
        samples.extend(recorded(include_str!("../../fixtures/registers_later.txt")));
        assert_eq!(samples.len(), 20);
        for (value, expected) in samples[0].iter().zip([12.096, 5.04, 3.296]) {
            assert!((value - expected).abs() < 0.001, "{value} instead of {expected}");
        }
        for sample in samples {
            for (value, rail) in sample.iter().zip(&RAILS) {
                assert!((value / rail.nominal - 1.0).abs() <= rail.tolerance, "{value} {rail:?}");
            }
        }
    }

    #[test]
    fn invalid_raw_values_are_missing() {
        assert_eq!(volts(&RAILS[0], 0x00), None);
        assert_eq!(volts(&RAILS[0], 0xFF), None);
    }

    #[test]
    fn load_follows_base_load_and_needs_both_values() {
        let base_load = Arc::new(AtomicU32::new(50));
        let mut monitor = PsuMonitor::with_rails(base_load.clone(), &RAILS, None);
        assert_eq!(read_load(&mut monitor, Some(100.0), Some(140.5)), Some(290.5));
        base_load.store(60, Ordering::Relaxed);
        assert_eq!(read_load(&mut monitor, Some(100.0), Some(140.5)), Some(300.5));
        assert_eq!(read_load(&mut monitor, None, Some(140.5)), None);
        assert_eq!(read_load(&mut monitor, Some(100.0), None), None);
    }

    #[test]
    fn unknown_board_has_only_the_estimate() {
        let mut monitor = PsuMonitor::with_rails(Arc::new(AtomicU32::new(50)), &[], None);
        let channels = [
            Channel::measured("cpu.ppt", "", Unit::Watt),
            Channel::measured("gpu.power", "", Unit::Watt),
        ];
        let mut out = [None];
        let values = [Some(80.0), Some(200.0)];
        monitor.read(Earlier { channels: &channels, values: &values }, &mut out);
        assert_eq!(monitor.channels().len(), 1);
        assert_eq!(out, [Some(330.0)]);
    }

    #[test]
    #[ignore = "needs hardware"]
    fn live_rails() {
        let mut monitor = PsuMonitor::new(Arc::default());
        let mut out = [None; 4];
        let start = Instant::now();
        for _ in 0..100 {
            monitor.read(Earlier { channels: &[], values: &[] }, &mut out);
        }
        println!("{out:?}, {:?} per read", start.elapsed() / 100);
        if let Err(error) = SuperIo::open() {
            panic!("{error}");
        }
        for (value, rail) in out.iter().zip(&RAILS) {
            let value = value.expect(rail.id);
            assert!((value / rail.nominal - 1.0).abs() <= rail.tolerance, "{value} {rail:?}");
        }
    }
}
