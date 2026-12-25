//! Mainboard temperatures, fans and voltages from the Super I/O chip (Nuvoton NCT6798D).
//!
//! Register addresses and scaling: Linux `drivers/hwmon/nct6775-core.c` (kind `nct6798`),
//! cross-checked with LibreHardwareMonitor `Lpc/Nct677X.cs`.
//!
//! Fan headers: `FanInfo.data` of the ASUS fan service, generated for the ROG STRIX X570-F
//! Gaming, names the register bank of each header: chassis 1 = 1, CPU = 2, chassis 2 = 3,
//! M.2 = 8, AIO pump = 9, water pump = 0xA. These are the chip's fan inputs 1 to 6 in the
//! order chassis 1, CPU, chassis 2, M.2, AIO, water pump. The CPU_OPT header and the chipset
//! sensors are attached to the embedded controller, which is not read, see [`crate::pawnio`].

use std::time::{Duration, Instant};

use crate::model::{Channel, Earlier, Monitor, Unit};
use crate::pawnio::{Error, SuperIo};
use crate::platform;

const REOPEN_INTERVAL: Duration = Duration::from_secs(30);

/// Millivolts per step. Inputs that the chip halves internally count double.
const DIRECT: f32 = 8.0;
const HALVED: f32 = 16.0;

const BATTERY_CONTROL: u16 = 0x05D;
const CPUTIN: u16 = 0x150;
const CPUTIN_FRACTION: u16 = 0x151;
const CPUTIN_SOURCE: u16 = 0x622;
const VCORE: u16 = 0x480;
const STANDBY: u16 = 0x487;
const BATTERY: u16 = 0x488;
const SYSTIN: u16 = 0x490;
/// Speed of fan input 1 in rpm, high byte first. The other inputs follow in steps of two.
const FAN: u16 = 0x4C0;

/// Everything read per second, sorted by bank to keep the number of bank switches low.
const REGISTERS: [u16; 20] = [
    BATTERY_CONTROL,
    CPUTIN,
    CPUTIN_FRACTION,
    VCORE,
    STANDBY,
    BATTERY,
    SYSTIN,
    FAN,
    FAN + 1,
    FAN + 2,
    FAN + 3,
    FAN + 4,
    FAN + 5,
    FAN + 6,
    FAN + 7,
    FAN + 8,
    FAN + 9,
    FAN + 10,
    FAN + 11,
    CPUTIN_SOURCE,
];

#[derive(Clone, Copy)]
enum Source {
    Board,
    CpuSocket,
    Voltage(u16, f32),
    Battery,
    /// First of the two registers.
    Fan(u16),
}

const CHANNELS: [(&str, &str, Unit, Source); 11] = [
    ("board.temp", "Mainboard", Unit::Celsius, Source::Board),
    ("board.cpu.temp", "CPU-Sockel", Unit::Celsius, Source::CpuSocket),
    ("board.vcore", "CPU-Kernspannung", Unit::Volt, Source::Voltage(VCORE, DIRECT)),
    ("board.standby", "3,3 V Standby", Unit::Volt, Source::Voltage(STANDBY, HALVED)),
    ("board.battery", "CMOS-Batterie", Unit::Volt, Source::Battery),
    ("board.fan.cpu", "CPU-Lüfter", Unit::Rpm, Source::Fan(FAN + 2)),
    ("board.fan.1", "Gehäuselüfter 1", Unit::Rpm, Source::Fan(FAN)),
    ("board.fan.2", "Gehäuselüfter 2", Unit::Rpm, Source::Fan(FAN + 4)),
    ("board.fan.3", "M.2-Lüfter", Unit::Rpm, Source::Fan(FAN + 6)),
    ("board.fan.4", "AIO-Pumpe", Unit::Rpm, Source::Fan(FAN + 8)),
    ("board.fan.5", "Wasserpumpe", Unit::Rpm, Source::Fan(FAN + 10)),
];

/// `register` returns the raw value of one of [`REGISTERS`].
fn convert(source: Source, register: impl Fn(u16) -> Option<u8>) -> Option<f32> {
    match source {
        Source::Board => celsius(register(SYSTIN)?),
        Source::CpuSocket => {
            // This register shows whichever input the firmware selected, 2 is CPUTIN. It is
            // used because the fixed CPUTIN register 0x491 has no half degrees.
            if register(CPUTIN_SOURCE)? & 0x1F != 2 {
                return None;
            }
            let half = register(CPUTIN_FRACTION)? >> 7;
            Some(celsius(register(CPUTIN)?)? + f32::from(half) * 0.5)
        }
        Source::Voltage(address, step) => volts(register(address)?, step),
        Source::Battery => {
            // With bit 0 off the chip does not measure the battery. Switching it on would be
            // a write.
            if register(BATTERY_CONTROL)? & 1 == 0 {
                return None;
            }
            volts(register(BATTERY)?, HALVED)
        }
        Source::Fan(address) => {
            let rpm = u16::from_be_bytes([register(address)?, register(address + 1)?]);
            (rpm != u16::MAX).then_some(f32::from(rpm))
        }
    }
}

/// Signed degrees. An open or shorted input ends up at the edges of the range, a board at or
/// below 0 °C is not realistic, and 0xFF is -1.
fn celsius(raw: u8) -> Option<f32> {
    (1..=125).contains(&raw).then(|| f32::from(raw))
}

/// 0 is invalid too: the chip could not answer without these voltages.
fn volts(raw: u8, millivolts_per_step: f32) -> Option<f32> {
    (1..u8::MAX).contains(&raw).then(|| f32::from(raw) * millivolts_per_step / 1000.0)
}

/// On a board other than the checked one there are no channels, and the chip is not touched.
pub struct BoardMonitor {
    channels: Vec<Channel>,
    chip: Option<SuperIo>,
    last_open: Instant,
}

impl BoardMonitor {
    pub fn new() -> Self {
        Self::on_board(platform::has_checked_mainboard())
    }

    fn on_board(checked: bool) -> Self {
        let channels = CHANNELS
            .iter()
            .filter(|_| checked)
            .map(|(id, label, unit, _)| Channel::measured(*id, *label, *unit))
            .collect();
        let chip = if checked { SuperIo::open().ok() } else { None };
        Self { channels, chip, last_open: Instant::now() }
    }
}

impl Default for BoardMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl Monitor for BoardMonitor {
    fn channels(&self) -> &[Channel] {
        &self.channels
    }

    fn read(&mut self, _earlier: Earlier<'_>, out: &mut [Option<f32>]) {
        if self.channels.is_empty() {
            return;
        }
        if self.chip.is_none() && self.last_open.elapsed() >= REOPEN_INTERVAL {
            self.last_open = Instant::now();
            self.chip = SuperIo::open().ok();
        }
        let Some(chip) = &self.chip else { return };
        match chip.read(&REGISTERS) {
            Ok(raw) => {
                let register = |address| {
                    let index = REGISTERS.iter().position(|known| *known == address)?;
                    raw.get(index).copied()
                };
                for (slot, (.., source)) in out.iter_mut().zip(CHANNELS) {
                    *slot = convert(source, register);
                }
            }
            Err(Error::Busy) => {}
            // The handle may be dead, for example after an update of PawnIO.
            Err(_) => self.chip = None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    type Sample = HashMap<u16, u8>;

    fn samples(recording: &str) -> Vec<Sample> {
        let samples: Vec<Sample> = recording
            .lines()
            .filter(|line| line.starts_with("sio["))
            .map(|line| {
                let mut sample: Sample = line
                    .split_whitespace()
                    .map(|entry| {
                        let (address, value) =
                            entry.strip_prefix("sio[").unwrap().split_once("]=").unwrap();
                        (
                            u16::from_str_radix(address, 16).unwrap(),
                            u8::from_str_radix(value, 16).unwrap(),
                        )
                    })
                    .collect();
                // Not part of the recording. Assumes that battery monitoring is on.
                sample.insert(BATTERY_CONTROL, 1);
                sample
            })
            .collect();
        assert_eq!(samples.len(), 10);
        samples
    }

    fn early() -> Vec<Sample> {
        samples(include_str!("../../fixtures/registers.txt"))
    }

    fn later() -> Vec<Sample> {
        samples(include_str!("../../fixtures/registers_later.txt"))
    }

    fn value(sample: &Sample, id: &str) -> Option<f32> {
        let (.., source) = CHANNELS.iter().find(|(known, ..)| *known == id).unwrap();
        convert(*source, |address| {
            assert!(REGISTERS.contains(&address), "{address:#05x} is not read");
            sample.get(&address).copied()
        })
    }

    fn mean(samples: &[Sample], id: &str) -> f32 {
        samples.iter().map(|s| value(s, id).unwrap()).sum::<f32>() / samples.len() as f32
    }

    #[test]
    fn registers_are_sorted_and_unique() {
        assert!(REGISTERS.is_sorted_by(|a, b| a < b));
    }

    #[test]
    fn converts_first_recorded_sample() {
        let sample = &early()[0];
        let expected = [
            ("board.temp", Some(33.0)),
            ("board.cpu.temp", Some(45.0)),
            ("board.vcore", Some(1.248)),
            ("board.standby", Some(3.424)),
            ("board.battery", Some(3.344)),
            ("board.fan.cpu", Some(1200.0)),
            ("board.fan.1", Some(1030.0)),
            ("board.fan.2", Some(1158.0)),
            ("board.fan.3", Some(0.0)),
            ("board.fan.4", Some(0.0)),
            ("board.fan.5", Some(0.0)),
        ];
        assert_eq!(expected.map(|(id, _)| id), CHANNELS.map(|(id, ..)| id));
        for (id, expected) in expected {
            assert_eq!(value(sample, id), expected, "{id}");
        }
    }

    #[test]
    fn cpu_socket_has_half_degrees() {
        assert_eq!(value(&early()[9], "board.cpu.temp"), Some(45.5));
        // The whole degrees agree with the fixed CPUTIN register.
        for sample in early().iter().chain(&later()) {
            assert_eq!(value(sample, "board.cpu.temp").unwrap().floor(), f32::from(sample[&0x491]));
        }
    }

    #[test]
    fn cpu_socket_needs_the_expected_source() {
        let mut sample = early().remove(0);
        sample.insert(CPUTIN_SOURCE, 1);
        assert_eq!(value(&sample, "board.cpu.temp"), None);
    }

    /// The chip also provides the tachometer period, 13 bits at 1.35 MHz.
    #[test]
    fn fan_speed_matches_tachometer_period() {
        for sample in early().iter().chain(&later()) {
            for (id, period) in
                [("board.fan.1", 0x4B0), ("board.fan.cpu", 0x4B2), ("board.fan.2", 0x4B4)]
            {
                let count = u32::from(sample[&period]) << 5 | u32::from(sample[&(period + 1)]);
                let rpm = value(sample, id).unwrap();
                assert!((rpm - 1.35e6 / count as f32).abs() < 2.0, "{id}: {rpm}, count {count}");
            }
        }
    }

    #[test]
    fn cpu_fan_reacts_most_to_a_warmer_cpu() {
        let growth = |id| mean(&later(), id) / mean(&early(), id);
        assert!(mean(&later(), "board.cpu.temp") > mean(&early(), "board.cpu.temp"));
        assert!(growth("board.fan.cpu") > 1.2);
        assert!(growth("board.fan.1") < 1.1);
        assert!(growth("board.fan.2") < 1.1);
    }

    /// Index 40 and 41 of the PM table hold the core voltage as seen by the CPU.
    #[test]
    fn vcore_is_close_to_the_pm_table() {
        for (index, sample) in early().iter().enumerate() {
            let path = format!("{}/fixtures/pm_table_{index}.bin", env!("CARGO_MANIFEST_DIR"));
            let table = std::fs::read(path).unwrap();
            let vcore = value(sample, "board.vcore").unwrap();
            for entry in [40, 41] {
                let bytes = table[entry * 4..][..4].try_into().unwrap();
                let reference = f32::from_le_bytes(bytes);
                assert!((vcore - reference).abs() < 0.045, "{index}: {vcore} and {reference}");
            }
        }
    }

    #[test]
    fn invalid_raw_values_are_none() {
        let all = |raw: u8| -> Sample { REGISTERS.iter().map(|r| (*r, raw)).collect() };
        for (id, ..) in CHANNELS {
            assert_eq!(value(&all(0xFF), id), None, "{id}");
            assert_eq!(value(&Sample::new(), id), None, "{id}");
        }
        assert_eq!(celsius(0x80), None);
        assert_eq!(celsius(0), None);
        assert_eq!(volts(0, DIRECT), None);
    }

    #[test]
    fn unknown_board_has_no_channels_and_opens_no_chip() {
        let mut monitor = BoardMonitor::on_board(false);
        monitor.last_open -= REOPEN_INTERVAL;
        monitor.read(Earlier { channels: &[], values: &[] }, &mut []);
        assert!(monitor.channels().is_empty() && monitor.chip.is_none());
    }

    #[test]
    fn battery_needs_active_monitoring() {
        let mut sample = early().remove(0);
        sample.insert(BATTERY_CONTROL, 0);
        assert_eq!(value(&sample, "board.battery"), None);
    }

    /// Without administrator rights this checks that all channels exist and stay empty.
    #[test]
    #[ignore = "needs hardware"]
    fn reads_real_hardware() {
        let mut monitor = BoardMonitor::new();
        let mut out = vec![None; monitor.channels().len()];
        let mut slowest = Duration::ZERO;
        for _ in 0..20 {
            out.fill(None);
            let start = Instant::now();
            monitor.read(Earlier { channels: &[], values: &[] }, &mut out);
            slowest = slowest.max(start.elapsed());
        }
        println!("chip open: {}, slowest read: {slowest:?}", monitor.chip.is_some());
        for (channel, value) in monitor.channels().iter().zip(&out) {
            println!("{}: {value:?}", channel.id);
        }
        if monitor.chip.is_some() {
            assert!(out[0].is_some());
        } else {
            assert!(out.iter().all(Option::is_none));
        }
    }
}
