//! Graphics card and frame rates.
//!
//! An NVIDIA card has priority, otherwise the largest AMD card is read. The driver of a card
//! that Windows lists may still be missing when the app starts. Its channels then exist from
//! the beginning with the usual scope and get their values as soon as the driver answers.
//! Without a supported card only the frame rates remain.

mod amd;
mod installed;
mod nvidia;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::core::HSTRING;

use crate::model::{Channel, Earlier, Monitor, Unit};
use crate::rtss::{FrameCounter, FrameStats};
use amd::Amd;
use installed::installed_cards;
use nvidia::Nvidia;

const RETRY_AFTER: Duration = Duration::from_secs(30);

/// What a card can report. Fans count from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Value {
    Temperature,
    Hotspot,
    MemoryTemperature,
    Load,
    MemoryControllerLoad,
    VideoLoad,
    BusLoad,
    Power,
    PowerLimit,
    Clock,
    MemoryClock,
    Voltage,
    Vram,
    VramLimit,
    FanSpeed(usize),
    FanRpm(usize),
    LimitedByTemperature,
    LimitedByPower,
    LimitedByVoltage,
    Idle,
}

impl Value {
    /// Every value in the order of the channels.
    fn all(fans: usize) -> impl Iterator<Item = Value> {
        use Value::*;
        [
            Temperature,
            Hotspot,
            MemoryTemperature,
            Load,
            MemoryControllerLoad,
            VideoLoad,
            BusLoad,
            Power,
            PowerLimit,
            Clock,
            MemoryClock,
            Voltage,
            Vram,
            VramLimit,
        ]
        .into_iter()
        .chain((0..fans).map(FanSpeed))
        .chain((0..fans).map(FanRpm))
        .chain([LimitedByTemperature, LimitedByPower, LimitedByVoltage, Idle])
    }

    fn channel(self) -> Channel {
        let (id, label, unit) = match self {
            Value::Temperature => ("gpu.temp", "GPU-Temperatur", Unit::Celsius),
            Value::Hotspot => ("gpu.hotspot", "Hotspot", Unit::Celsius),
            Value::MemoryTemperature => ("gpu.memory.temp", "Speichertemperatur", Unit::Celsius),
            Value::Load => ("gpu.load", "GPU-Last", Unit::Percent),
            Value::MemoryControllerLoad => {
                ("gpu.fb.load", "Speichercontroller-Last", Unit::Percent)
            }
            Value::VideoLoad => ("gpu.video.load", "Video-Last", Unit::Percent),
            Value::BusLoad => ("gpu.bus.load", "Bus-Last", Unit::Percent),
            Value::Power => ("gpu.power", "Leistung", Unit::Watt),
            Value::PowerLimit => ("gpu.power.limit", "Leistungsgrenze", Unit::Watt),
            Value::Clock => ("gpu.clock", "GPU-Takt", Unit::Megahertz),
            Value::MemoryClock => ("gpu.memory.clock", "Speichertakt", Unit::Megahertz),
            Value::Voltage => ("gpu.voltage", "Kernspannung", Unit::Volt),
            Value::Vram => ("gpu.vram", "Grafikspeicher", Unit::Megabyte),
            Value::VramLimit => ("gpu.vram.limit", "Grafikspeicher gesamt", Unit::Megabyte),
            Value::FanSpeed(fan) => {
                let number = fan + 1;
                return Channel::measured(
                    format!("gpu.fan.{number}.speed"),
                    format!("Lüfter {number}"),
                    Unit::Percent,
                );
            }
            Value::FanRpm(fan) => {
                let number = fan + 1;
                return Channel::measured(
                    format!("gpu.fan.{number}.rpm"),
                    format!("Lüfter {number} Drehzahl"),
                    Unit::Rpm,
                );
            }
            Value::LimitedByTemperature => {
                ("gpu.limited.temp", "Temperaturlimit aktiv", Unit::Flag)
            }
            Value::LimitedByPower => ("gpu.limited.power", "Leistungslimit aktiv", Unit::Flag),
            Value::LimitedByVoltage => ("gpu.limited.voltage", "Spannungslimit aktiv", Unit::Flag),
            Value::Idle => ("gpu.limited.idle", "Keine Last", Unit::Flag),
        };
        Channel::measured(id, label, unit)
    }
}

type FrameGetter = fn(&FrameStats) -> Option<f32>;

const FRAME_CHANNELS: [(&str, &str, Unit, FrameGetter); 5] = [
    ("gpu.fps", "Bildrate", Unit::FramesPerSecond, |f| Some(f.frames_per_second)),
    ("gpu.fps.average", "Bildrate Mittel", Unit::FramesPerSecond, |f| f.average),
    ("gpu.fps.low1", "Bildrate 1 % Low", Unit::FramesPerSecond, |f| f.low_1_percent),
    ("gpu.fps.low01", "Bildrate 0,1 % Low", Unit::FramesPerSecond, |f| f.low_01_percent),
    ("gpu.frametime", "Bildzeit", Unit::Milliseconds, |f| Some(f.frame_time_ms)),
];

/// `None` for values outside of what a sensor on a running card can report.
fn plausible_temperature(celsius: f32) -> Option<f32> {
    (celsius > 0.0 && celsius < 150.0).then_some(celsius)
}

/// A driver interface that is opened again after a pause when it is missing or lost.
struct Source<T> {
    open: Option<T>,
    next_try: Option<Instant>,
}

impl<T> Source<T> {
    fn new() -> Self {
        Self { open: None, next_try: None }
    }

    fn get(&mut self, now: Instant, open: impl FnOnce() -> Option<T>) -> Option<&T> {
        if self.open.is_none() && self.next_try.is_none_or(|at| now >= at) {
            self.open = open();
            self.next_try = Some(now + RETRY_AFTER);
        }
        self.open.as_ref()
    }

    /// For a source that no longer answers, for example after a driver update.
    fn lost(&mut self, now: Instant) {
        self.open = None;
        self.next_try = Some(now + RETRY_AFTER);
    }
}

fn system_library(name: &str) -> Option<PathBuf> {
    let mut buffer = [0u16; 260];
    let len = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    let folder = String::from_utf16(buffer.get(..len).filter(|f| !f.is_empty())?).ok()?;
    Some(PathBuf::from(folder).join(name))
}

/// The absolute path keeps other folders from supplying the DLL to an elevated process.
fn load_system_library(name: &str) -> Option<HMODULE> {
    let path = HSTRING::from(system_library(name)?.as_path());
    let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
    unsafe { LoadLibraryExW(&path, None, flags) }.ok()
}

enum Card {
    Nvidia(Box<Nvidia>),
    Amd(Amd),
    /// None or one of another maker.
    Unsupported,
}

impl Card {
    /// Also returns what the card can report. This decides about the channels.
    fn find(now: Instant) -> (Self, Vec<Value>) {
        let mut nvidia = Box::new(Nvidia::new());
        if let Some(values) = nvidia.supported(now) {
            return (Card::Nvidia(nvidia), values);
        }
        let installed = installed_cards();
        if let Some(card) = installed.iter().find(|card| card.vendor == installed::NVIDIA) {
            return (Card::Nvidia(nvidia), nvidia::expected(card.device));
        }
        let mut amd = Amd::new();
        if let Some(values) = amd.supported(now) {
            return (Card::Amd(amd), values);
        }
        if installed.iter().any(|card| card.vendor == installed::AMD) {
            return (Card::Amd(amd), amd::expected(false));
        }
        (Card::Unsupported, Vec::new())
    }
}

pub struct GpuMonitor {
    channels: Vec<Channel>,
    /// Belongs to the first channels. The frame rates follow.
    values: Vec<Value>,
    card: Card,
    frames: FrameCounter,
}

impl Default for GpuMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl GpuMonitor {
    pub fn new() -> Self {
        let (card, values) = Card::find(Instant::now());
        Self { channels: channels(&values), values, card, frames: FrameCounter::default() }
    }

    /// Model name, `None` until the driver has answered once.
    pub fn name(&self) -> Option<&str> {
        match &self.card {
            Card::Nvidia(nvidia) => nvidia.name(),
            Card::Amd(amd) => amd.name(),
            Card::Unsupported => None,
        }
    }

    /// Whether the values of this kind of card were compared with another program. That was
    /// done with an RTX 5060 Ti and MSI Afterburner, so it holds for the RTX 50 series only.
    pub fn is_checked(&self) -> bool {
        matches!(self.card, Card::Nvidia(_)) && self.name().is_some_and(is_rtx_50)
    }
}

/// Not `RTX 5000 Ada Generation`, `Quadro RTX 5000` or `RTX PRO 5000 Blackwell`.
fn is_rtx_50(name: &str) -> bool {
    name.split_once("GeForce RTX 50").is_some_and(|(_, model)| {
        model.len() >= 2 && model.as_bytes()[..2].iter().all(u8::is_ascii_digit)
    })
}

fn channels(values: &[Value]) -> Vec<Channel> {
    let frames =
        FRAME_CHANNELS.iter().map(|(id, label, unit, _)| Channel::measured(*id, *label, *unit));
    values.iter().map(|value| value.channel()).chain(frames).collect()
}

impl Monitor for GpuMonitor {
    fn channels(&self) -> &[Channel] {
        &self.channels
    }

    fn read(&mut self, _earlier: Earlier<'_>, out: &mut [Option<f32>]) {
        let now = Instant::now();
        let frames = self.frames.read();
        let (card, rates) = out.split_at_mut(self.values.len().min(out.len()));
        for (slot, (_, _, _, value)) in rates.iter_mut().zip(&FRAME_CHANNELS) {
            *slot = frames.as_ref().and_then(*value);
        }
        let slots = card.iter_mut().zip(&self.values);
        match &mut self.card {
            Card::Nvidia(nvidia) => {
                let reading = nvidia.read(now);
                slots.for_each(|(slot, value)| *slot = reading.get(*value));
            }
            Card::Amd(amd) => {
                let reading = amd.read(now);
                slots.for_each(|(slot, value)| *slot = reading.get(*value));
            }
            Card::Unsupported => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::afterburner;

    /// Channels of the RTX 5060 Ti. Settings and CSV files refer to them.
    const RTX_5060_TI: [&str; 27] = [
        "gpu.temp",
        "gpu.hotspot",
        "gpu.memory.temp",
        "gpu.load",
        "gpu.fb.load",
        "gpu.video.load",
        "gpu.bus.load",
        "gpu.power",
        "gpu.power.limit",
        "gpu.clock",
        "gpu.memory.clock",
        "gpu.voltage",
        "gpu.vram",
        "gpu.vram.limit",
        "gpu.fan.1.speed",
        "gpu.fan.2.speed",
        "gpu.fan.1.rpm",
        "gpu.fan.2.rpm",
        "gpu.limited.temp",
        "gpu.limited.power",
        "gpu.limited.voltage",
        "gpu.limited.idle",
        "gpu.fps",
        "gpu.fps.average",
        "gpu.fps.low1",
        "gpu.fps.low01",
        "gpu.frametime",
    ];

    fn ids(channels: &[Channel]) -> Vec<&str> {
        channels.iter().map(|channel| channel.id.as_str()).collect()
    }

    #[test]
    fn channels_follow_the_values_and_end_with_the_frame_rates() {
        let all: Vec<Value> = Value::all(2).collect();
        assert_eq!(ids(&channels(&all)), RTX_5060_TI);
        assert_eq!(ids(&channels(&[])), RTX_5060_TI[22..]);
        assert_eq!(ids(&channels(&[Value::FanRpm(2)]))[0], "gpu.fan.3.rpm");
    }

    #[test]
    fn unsupported_card_leaves_the_frame_rates() {
        let mut monitor = GpuMonitor {
            channels: channels(&[]),
            values: Vec::new(),
            card: Card::Unsupported,
            frames: FrameCounter::default(),
        };
        assert_eq!((monitor.name(), monitor.is_checked()), (None, false));
        let mut out = vec![None; monitor.channels().len()];
        monitor.read(Earlier { channels: &[], values: &[] }, &mut out);
        assert_eq!(out.len(), 5);
    }

    #[test]
    fn only_the_rtx_50_series_is_checked() {
        assert!(is_rtx_50("NVIDIA GeForce RTX 5060 Ti"));
        assert!(is_rtx_50("NVIDIA GeForce RTX 5090 Laptop GPU"));
        for other in [
            "NVIDIA GeForce RTX 4060 Ti",
            "NVIDIA GeForce RTX 3050",
            "NVIDIA RTX 5000 Ada Generation",
            "NVIDIA RTX PRO 5000 Blackwell",
            "Quadro RTX 5000",
            "AMD Radeon RX 9070 XT",
        ] {
            assert!(!is_rtx_50(other), "{other}");
        }
    }

    #[test]
    fn missing_source_is_opened_again_after_a_pause() {
        let start = Instant::now();
        let mut source = Source::<u8>::new();
        assert_eq!(source.get(start, || None), None);
        assert_eq!(source.get(start + Duration::from_secs(29), || Some(1)), None);
        assert_eq!(source.get(start + Duration::from_secs(30), || Some(1)), Some(&1));
        source.lost(start + Duration::from_secs(40));
        assert_eq!(source.get(start + Duration::from_secs(41), || Some(2)), None);
        assert_eq!(source.get(start + Duration::from_secs(70), || Some(2)), Some(&2));
    }

    #[test]
    fn missing_library_is_no_error() {
        assert!(load_system_library("temp-monitor-does-not-exist.dll").is_none());
    }

    #[test]
    #[ignore = "needs hardware"]
    fn live_values_match_afterburner() {
        // Channel, Afterburner source id, accepted mean deviation.
        const PAIRS: [(&str, u32, f32); 18] = [
            ("gpu.temp", 0x00, 1.0),
            ("gpu.load", 0x30, 2.0),
            ("gpu.fb.load", 0x32, 2.0),
            ("gpu.video.load", 0x33, 2.0),
            ("gpu.bus.load", 0x34, 5.0),
            ("gpu.power", 0x61, 15.0),
            // An idle card changes its clock by hundreds of MHz several times per second, which
            // gave mean deviations of 28 to 112. Under steady load it was 0 to 1.3.
            ("gpu.clock", 0x20, 200.0),
            ("gpu.memory.clock", 0x22, 0.0),
            ("gpu.voltage", 0x40, 0.05),
            ("gpu.vram", 0x31, 20.0),
            // Afterburner shows the requested speed, NVML the current step on the way there.
            ("gpu.fan.1.speed", 0x10, 10.0),
            ("gpu.fan.2.speed", 0x12, 10.0),
            ("gpu.fan.1.rpm", 0x11, 20.0),
            ("gpu.fan.2.rpm", 0x13, 20.0),
            ("gpu.limited.temp", 0x70, 0.2),
            ("gpu.limited.power", 0x71, 0.2),
            ("gpu.limited.voltage", 0x72, 0.2),
            ("gpu.limited.idle", 0x74, 0.2),
        ];
        let started = Instant::now();
        let mut monitor = GpuMonitor::new();
        println!("new {:?}, {:?}", started.elapsed(), monitor.name());
        let ids: Vec<String> = ids(monitor.channels()).into_iter().map(str::to_owned).collect();
        if monitor.name().is_some_and(|name| name.ends_with("RTX 5060 Ti")) {
            assert_eq!(ids, RTX_5060_TI);
            assert!(monitor.is_checked());
            // Without a driver the channels would come from the list of Windows.
            let card = installed::PciId { vendor: installed::NVIDIA, device: 0x2D04 };
            assert!(installed_cards().contains(&card));
        }
        let mut out = vec![None; ids.len()];
        let mut times = Vec::new();
        let mut pairs: Vec<Vec<(f32, f32)>> = vec![Vec::new(); PAIRS.len()];
        for _ in 0..30 {
            // Sample right after Afterburner has polled, so that both see the same moment.
            let mut before = afterburner().map(|(time, _)| time);
            for _ in 0..300 {
                std::thread::sleep(Duration::from_millis(5));
                let now = afterburner().map(|(time, _)| time);
                if now != before {
                    break;
                }
                before = now;
            }
            let started = Instant::now();
            monitor.read(Earlier { channels: &[], values: &[] }, &mut out);
            times.push(started.elapsed());
            let Some((_, theirs)) = afterburner() else { continue };
            for (pairs, (id, source, _)) in pairs.iter_mut().zip(PAIRS) {
                let ours = ids.iter().position(|channel| channel == id).and_then(|i| out[i]);
                if let (Some(ours), Some(theirs)) = (ours, theirs.get(&source)) {
                    pairs.push((ours, *theirs));
                }
            }
        }
        for (id, value) in ids.iter().zip(&out) {
            println!("{id:22} {value:?}");
        }
        for (pairs, (id, _, tolerance)) in pairs.iter().zip(PAIRS) {
            // Afterburner does not run or does not monitor this value.
            if pairs.is_empty() {
                println!("{id:22} no reference");
                continue;
            }
            let n = pairs.len() as f32;
            let mean = |f: fn(&(f32, f32)) -> f32| pairs.iter().map(f).sum::<f32>() / n;
            let deviation = mean(|p| (p.0 - p.1).abs());
            println!(
                "{id:22} n={n} ours {:.3} theirs {:.3} mean deviation {deviation:.3} max {:.3}",
                mean(|p| p.0),
                mean(|p| p.1),
                pairs.iter().map(|p| (p.0 - p.1).abs()).fold(0.0, f32::max),
            );
            assert!(deviation <= tolerance, "{id} deviates by {deviation}");
        }
        times.sort_unstable();
        println!("read min {:?} median {:?} max {:?}", times[0], times[15], times[29]);
        for id in ["gpu.temp", "gpu.clock", "gpu.load", "gpu.voltage", "gpu.fan.2.rpm"] {
            let index = ids.iter().position(|channel| channel == id).unwrap();
            assert!(out[index].is_some(), "{id} is missing");
        }
    }
}
