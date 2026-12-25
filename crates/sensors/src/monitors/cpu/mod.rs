//! CPU: power, temperature and clocks from the processor, load and memory from Windows.
//!
//! A Ryzen 5000 with one core chiplet delivers its values in the PM table (`ryzen_table`). All
//! others are read through documented registers (`amd`, `intel`).

mod amd;
mod generic;
mod intel;
mod load;
mod processors;
mod ryzen_table;

use std::time::{Duration, Instant};

use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

use self::generic::{Capabilities, Field, Readings};
use self::load::IdleCycles;
use self::processors::Core;
use crate::model::{Channel, Earlier, Monitor, Unit};
use crate::pawnio::{Error, RyzenSmu};
use crate::platform::{self, Processor};

const RETRY: Duration = Duration::from_secs(30);

/// How this processor is read. Follows from CPUID alone, so the channels do not depend on the
/// administrator rights.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    /// Has a PM table with room for 8 cores. Its layout depends on the firmware. The registers
    /// in `Model` are only read if the layout is unknown.
    RyzenTable(amd::Model),
    Amd(amd::Model),
    Intel(Capabilities),
    Unknown,
}

impl Kind {
    fn detect(processor: &Processor, cores: usize) -> Self {
        if let Some(capabilities) = intel::capabilities(processor) {
            return Self::Intel(capabilities);
        }
        match amd::Model::detect(processor) {
            // Models with two chiplets have a longer table with other positions.
            Some(model)
                if (processor.family, processor.model) == (0x19, 0x21)
                    && (1..=ryzen_table::SLOTS).contains(&cores) =>
            {
                Self::RyzenTable(model)
            }
            Some(model) => Self::Amd(model),
            None => Self::Unknown,
        }
    }

    /// Channels of the processor itself, and where in this list the generic values belong.
    fn channels(self, cores: usize) -> (Vec<Channel>, Vec<(Field, usize)>) {
        let generic = match self {
            Self::RyzenTable(model) | Self::Amd(model) => model.capabilities(),
            Self::Intel(capabilities) => capabilities,
            Self::Unknown => Capabilities::default(),
        }
        .channels(cores);
        if !matches!(self, Self::RyzenTable(_)) {
            let fields = generic.iter().enumerate().map(|(index, (field, _))| (*field, index));
            let fields = fields.collect();
            return (generic.into_iter().map(|(_, channel)| channel).collect(), fields);
        }
        let channels = ryzen_table::channels(cores);
        let fields = generic
            .iter()
            .filter_map(|(field, wanted)| {
                Some((*field, channels.iter().position(|channel| channel.id == wanted.id)?))
            })
            .collect();
        (channels, fields)
    }

    fn open(self, cores: &[Core]) -> Option<Source> {
        match self {
            Self::RyzenTable(model) => {
                let smu = RyzenSmu::open().ok()?;
                if smu.table_version() != ryzen_table::VERSION {
                    return amd::Reader::open(model, cores).ok().map(Source::Amd);
                }
                // The table holds averages since the previous request. The first one covers an
                // unknown time, so it only marks the start of the first interval.
                let _ = smu.read_table();
                Some(Source::RyzenTable(smu))
            }
            Self::Amd(model) => amd::Reader::open(model, cores).ok().map(Source::Amd),
            Self::Intel(capabilities) => {
                intel::Reader::open(capabilities, cores).ok().map(Source::Intel)
            }
            Self::Unknown => None,
        }
    }
}

enum Source {
    /// Only with table version [`ryzen_table::VERSION`].
    RyzenTable(RyzenSmu),
    Amd(amd::Reader),
    Intel(intel::Reader),
}

pub struct CpuMonitor {
    kind: Kind,
    cores: Vec<Core>,
    /// Those of the processor first, then those of [`windows_channels`].
    channels: Vec<Channel>,
    generic_fields: Vec<(Field, usize)>,
    source: Option<Source>,
    next_open: Instant,
    cycles: IdleCycles,
}

impl CpuMonitor {
    pub fn new() -> Self {
        let cores = processors::cores();
        let kind = Kind::detect(platform::processor(), cores.len());
        let (mut channels, generic_fields) = kind.channels(cores.len());
        channels.extend(windows_channels(cores.len()));
        Self {
            source: kind.open(&cores),
            next_open: Instant::now() + RETRY,
            kind,
            cores,
            channels,
            generic_fields,
            cycles: IdleCycles::default(),
        }
    }

    /// The values come from a source that was compared with Ryzen Master and MSI Afterburner:
    /// the PM table of a Ryzen 5000 with 8 cores. False as long as the driver does not answer.
    pub fn is_checked(&self) -> bool {
        matches!(self.source, Some(Source::RyzenTable(_))) && self.cores.len() == 8
    }

    /// `out` belongs to the channels of the processor.
    fn read_processor(&mut self, out: &mut [Option<f32>]) {
        let Some(source) = &mut self.source else {
            if Instant::now() >= self.next_open {
                self.source = self.kind.open(&self.cores);
                self.next_open = Instant::now() + RETRY;
            }
            return;
        };
        let readings = match source {
            Source::RyzenTable(smu) => match smu.read_table() {
                Ok(table) => return ryzen_table::convert(&table, out),
                Err(Error::Busy) => return,
                Err(_) => Readings::default(),
            },
            Source::Amd(reader) => reader.read(&self.cores),
            Source::Intel(reader) => reader.read(&self.cores),
        };
        if readings.is_empty() {
            // Opened again with the next reading. A single error must not cost 30 seconds, after
            // 5 without a temperature a stress test ends. Only opening in vain means waiting.
            self.source = None;
            self.next_open = Instant::now();
        }
        for (field, index) in &self.generic_fields {
            out[*index] = readings.get(*field);
        }
    }
}

impl Default for CpuMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl Monitor for CpuMonitor {
    fn channels(&self) -> &[Channel] {
        &self.channels
    }

    fn read(&mut self, _earlier: Earlier<'_>, out: &mut [Option<f32>]) {
        let from_windows = 1 + self.cores.len() + 2;
        let (processor_out, windows_out) = out.split_at_mut(self.channels.len() - from_windows);
        self.read_processor(processor_out);

        let cycles = IdleCycles::read(&self.cores);
        let (load_out, ram_out) = windows_out.split_at_mut(1 + self.cores.len());
        load_out[0] = cycles.load_since(&self.cycles, &self.cores);
        for (slot, core) in load_out[1..].iter_mut().zip(self.cores.chunks(1)) {
            *slot = cycles.load_since(&self.cycles, core);
        }
        self.cycles = cycles;

        if let Some((used, total)) = memory() {
            ram_out[0] = Some(used);
            ram_out[1] = Some(total);
        }
    }
}

/// Load of the processor and of each core, RAM and RAM limit. Available on every computer.
fn windows_channels(cores: usize) -> Vec<Channel> {
    let mut channels = vec![Channel::measured("cpu.load", "Auslastung", Unit::Percent)];
    channels.extend((1..=cores).map(|core| {
        Channel::measured(
            format!("cpu.core.{core}.load"),
            format!("Kern {core} Auslastung"),
            Unit::Percent,
        )
    }));
    channels.push(Channel::measured("cpu.ram", "Arbeitsspeicher", Unit::Gigabyte));
    channels.push(Channel::measured("cpu.ram.limit", "Arbeitsspeicher gesamt", Unit::Gigabyte));
    channels
}

/// Used and total physical memory in GiB, the unit that Windows labels "GB".
fn memory() -> Option<(f32, f32)> {
    let mut status =
        MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    let gibibytes = |bytes: u64| (bytes as f64 / f64::from(1 << 30)) as f32;
    let used = status.ullTotalPhys.checked_sub(status.ullAvailPhys)?;
    Some((gibibytes(used), gibibytes(status.ullTotalPhys)))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::monitors::afterburner;
    use crate::platform::Vendor;

    struct StopAtEnd(Arc<AtomicBool>);

    impl Drop for StopAtEnd {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    const NOTHING: Earlier<'static> = Earlier { channels: &[], values: &[] };

    fn ids(channels: &[Channel]) -> Vec<&str> {
        channels.iter().map(|channel| channel.id.as_str()).collect()
    }

    #[test]
    fn all_kinds_have_unique_ids_and_a_place_for_every_generic_value() {
        let ryzen = Processor {
            vendor: Vendor::Amd,
            family: 0x19,
            model: 0x21,
            name: "AMD Ryzen 5 5600X 6-Core Processor".into(),
        };
        let model = amd::Model::with_all_features(&ryzen).unwrap();
        let everything = Capabilities {
            temp: true,
            temp_limit: true,
            power: true,
            power_limit: true,
            voltage: true,
            clocks: true,
            core_temps: true,
        };
        let kinds = [
            (Kind::RyzenTable(model), 6, 18 + 6 * 5 + 1, 4 + 6),
            (Kind::RyzenTable(model), 8, 18 + 8 * 5 + 1, 4 + 8),
            (Kind::Amd(model), 12, 4 + 12, 4 + 12),
            (Kind::Intel(everything), 24, 6 + 2 * 24, 6 + 2 * 24),
            (Kind::Unknown, 4, 0, 0),
        ];
        for (kind, cores, channel_count, field_count) in kinds {
            let (mut channels, fields) = kind.channels(cores);
            assert_eq!((channels.len(), fields.len()), (channel_count, field_count), "{kind:?}");
            let expected = match kind {
                Kind::Unknown => vec![],
                Kind::Intel(capabilities) => capabilities.channels(cores),
                Kind::RyzenTable(_) | Kind::Amd(_) => model.capabilities().channels(cores),
            };
            for ((field, index), (expected_field, expected)) in fields.iter().zip(expected) {
                assert_eq!((*field, &channels[*index].id), (expected_field, &expected.id));
                assert_eq!(channels[*index].unit, expected.unit);
            }
            channels.extend(windows_channels(cores));
            let mut ids = ids(&channels);
            for id in ["cpu.load", "cpu.core.4.load", "cpu.ram", "cpu.ram.limit"] {
                assert!(ids.contains(&id), "{id}");
            }
            ids.sort_unstable();
            ids.dedup();
            assert_eq!(ids.len(), channels.len());
        }
    }

    #[test]
    fn only_ryzen_5000_with_one_chiplet_uses_the_table() {
        let processor =
            |vendor, family, model| Processor { vendor, family, model, name: String::new() };
        let unknown = processor(Vendor::Other, 0x19, 0x21);
        assert_eq!(Kind::detect(&unknown, 8), Kind::Unknown);
        // The rest needs the CPUID results of a real Ryzen.
        let vermeer = processor(Vendor::Amd, 0x19, 0x21);
        if amd::Model::detect(&vermeer).is_some() {
            assert!(matches!(Kind::detect(&vermeer, 6), Kind::RyzenTable(_)));
            assert!(matches!(Kind::detect(&vermeer, 8), Kind::RyzenTable(_)));
            assert!(matches!(Kind::detect(&vermeer, 12), Kind::Amd(_)));
            let raphael = processor(Vendor::Amd, 0x19, 0x61);
            assert!(matches!(Kind::detect(&raphael, 8), Kind::Amd(_)));
        }
    }

    /// Runs on any computer, with and without administrator rights.
    #[test]
    fn load_and_memory_are_always_there() {
        let mut monitor = CpuMonitor::new();
        let mut out = vec![None; monitor.channels().len()];
        monitor.read(NOTHING, &mut out);
        std::thread::sleep(Duration::from_millis(50));
        out.fill(None);
        monitor.read(NOTHING, &mut out);
        let from_windows = windows_channels(monitor.cores.len()).len();
        assert!(from_windows > 3);
        assert!(out[out.len() - from_windows..].iter().all(Option::is_some));
    }

    #[test]
    #[ignore = "needs hardware"]
    fn reads_this_computer() {
        let started = Instant::now();
        let mut monitor = CpuMonitor::new();
        println!("new {:?}", started.elapsed());
        println!("{:?}, {:x?}", monitor.kind, monitor.cores);
        println!("source: {}, checked: {}", monitor.source.is_some(), monitor.is_checked());

        let mut out = vec![None; monitor.channels().len()];
        let mut durations = Vec::new();
        for _ in 0..15 {
            std::thread::sleep(Duration::from_secs(1));
            out.fill(None);
            let started = Instant::now();
            monitor.read(NOTHING, &mut out);
            durations.push(started.elapsed());
        }
        durations.sort_unstable();
        println!("read sorted {durations:?}");
        for (channel, value) in monitor.channels().iter().zip(&out) {
            println!("{} = {value:?}", channel.id);
        }
    }

    /// The only real check of the generic AMD registers: reads them next to the PM table for
    /// 10 seconds. Needs administrator rights and passes without them.
    ///
    /// The table holds averages since the last request of any program. Other monitors should be
    /// closed, otherwise the two sides cover different times.
    ///
    /// Loads every processor, because the clock of a core is the one of its busier thread, which
    /// is too low if the threads take turns.
    ///
    /// The temperature is compared with MSI Afterburner. The register belongs to the fan control
    /// and falls slowly, so after a change of the load it stays above the average in the table.
    #[test]
    #[ignore = "needs hardware"]
    fn generic_amd_registers_match_the_pm_table() {
        let cores = processors::cores();
        let Kind::RyzenTable(model) = Kind::detect(platform::processor(), cores.len()) else {
            println!("skipped: this processor has no known PM table");
            return;
        };
        let smu = match RyzenSmu::open() {
            Ok(smu) => smu,
            Err(error) => {
                println!("skipped, run as administrator: {error}");
                return;
            }
        };
        if smu.table_version() != ryzen_table::VERSION {
            println!("skipped: unknown PM table {:#X}", smu.table_version());
            return;
        }
        let mut reader = amd::Reader::open(model, &cores).expect("generic registers");
        smu.read_table().expect("PM table");

        let (channels, fields) = Kind::RyzenTable(model).channels(cores.len());
        let columns = ["cpu.temp", "cpu.ppt", "cpu.clock", "cpu.voltage"].map(|id| {
            let index = channels.iter().position(|channel| channel.id == id).expect(id);
            let field = fields.iter().find(|(_, i)| *i == index).expect(id).0;
            (id, index, field)
        });
        println!("{model:?}");
        let end = Arc::new(AtomicBool::new(false));
        for _ in cores.iter().flat_map(|core| core.processors()) {
            let end = end.clone();
            std::thread::spawn(move || {
                while !end.load(Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            });
        }
        // Ends the load also if a value is missing below.
        let _stop = StopAtEnd(end);
        std::thread::sleep(Duration::from_secs(5));
        smu.read_table().expect("PM table");
        reader.read(&cores);
        println!("Each value: PM table / generic registers. Last: temperature from Afterburner");
        println!(
            "{:>4} {:>17} {:>17} {:>17} {:>17} {:>10}",
            "s", "temp C", "power W", "clock MHz", "voltage V", "generic"
        );
        let mut sums = [(0.0f32, 0.0f32); 4];
        let mut core_sums = vec![(0.0f32, 0.0f32); cores.len()];
        let mut temperatures = Vec::new();
        const SECONDS: usize = 10;
        for second in 1..=SECONDS {
            std::thread::sleep(Duration::from_secs(1));
            let mut out = vec![None; channels.len()];
            ryzen_table::convert(&smu.read_table().expect("PM table"), &mut out);
            let started = Instant::now();
            let readings = reader.read(&cores);
            let duration = started.elapsed();

            let mut line = format!("{second:>4}");
            for ((id, index, field), sum) in columns.iter().zip(&mut sums) {
                let table = out[*index].expect(id);
                let generic = readings.get(*field).expect(id);
                let digits = if *id == "cpu.voltage" { 3 } else { 1 };
                line += &format!(" {table:>8.digits$}/{generic:>8.digits$}");
                *sum = (sum.0 + table, sum.1 + generic);
            }
            const CPU_TEMPERATURE: u32 = 0x80;
            let theirs =
                afterburner().and_then(|(_, values)| values.get(&CPU_TEMPERATURE).copied());
            if let (Some(ours), Some(theirs)) = (readings.temp, theirs) {
                temperatures.push((ours, theirs));
            }
            println!("{line} {duration:>10.0?} {theirs:?}");
            for (core, sum) in core_sums.iter_mut().enumerate() {
                let id = format!("cpu.core.{}.clock", core + 1);
                let index = channels.iter().position(|channel| channel.id == id).expect(&id);
                sum.0 += out[index].unwrap_or(f32::NAN);
                sum.1 += readings.get(Field::CoreClock(core)).unwrap_or(f32::NAN);
            }
        }

        let count = SECONDS as f32;
        println!("Averages:");
        for ((id, ..), (table, generic)) in columns.iter().zip(&sums) {
            println!("{id:<18} {:>9.3} / {:>9.3}", table / count, generic / count);
        }
        for (core, (table, generic)) in core_sums.iter().enumerate() {
            println!(
                "core {:<2} clock      {:>9.1} / {:>9.1}",
                core + 1,
                table / count,
                generic / count
            );
        }

        let [_, power, clock, voltage] = sums.map(|(t, g)| (t / count, g / count));
        let deviation =
            temperatures.iter().map(|(ours, theirs)| (ours - theirs).abs()).sum::<f32>()
                / temperatures.len().max(1) as f32;
        println!(
            "temperature: {deviation:.2} away from Afterburner in {} pairs",
            temperatures.len()
        );
        assert!(deviation <= 2.0, "temperature {temperatures:?}");
        assert!((power.0 / power.1 - 1.0).abs() <= 0.25, "power {power:?}");
        assert!((clock.0 / clock.1 - 1.0).abs() <= 0.05, "clock {clock:?}");
        assert!((voltage.0 - voltage.1).abs() <= 0.15, "voltage {voltage:?}");
    }
}
