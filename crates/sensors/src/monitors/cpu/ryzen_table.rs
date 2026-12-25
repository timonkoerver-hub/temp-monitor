//! PM table of the System Management Unit in a Ryzen 5000 with one core chiplet.
//!
//! Field positions of PM table `0x380905` come from the project hattedsquirrel/ryzen_monitor
//! (`src/pm_tables.c`), which marks them as a guess. They were checked against the recordings
//! in `fixtures/`: sums, products and the values of MSI Afterburner match, see the tests.

use crate::model::{Channel, Unit};

pub const VERSION: u32 = 0x380905;
/// Cores that the table has room for. Processors with fewer cores leave gaps.
pub const SLOTS: usize = 8;

/// One value of the PM table: id, label, unit, index, factor.
type Field = (&'static str, &'static str, Unit, usize, f32);

const PACKAGE_FIELDS: [Field; 18] = [
    ("cpu.temp", "Temperatur", Unit::Celsius, 5, 1.0),
    ("cpu.temp.limit", "Temperaturgrenze", Unit::Celsius, 4, 1.0),
    ("cpu.ppt", "Leistung gesamt (PPT)", Unit::Watt, 1, 1.0),
    ("cpu.ppt.limit", "Grenze PPT", Unit::Watt, 0, 1.0),
    ("cpu.tdc", "Dauerstrom (TDC)", Unit::Ampere, 3, 1.0),
    ("cpu.tdc.limit", "Grenze TDC", Unit::Ampere, 2, 1.0),
    ("cpu.edc", "Spitzenstrom (EDC)", Unit::Ampere, 9, 1.0),
    ("cpu.edc.limit", "Grenze EDC", Unit::Ampere, 8, 1.0),
    // Telemetry of the voltage regulator, not the requested voltage in 39.
    ("cpu.voltage", "Kernspannung", Unit::Volt, 40, 1.0),
    ("cpu.soc.voltage", "SoC-Spannung", Unit::Volt, 45, 1.0),
    ("cpu.vddp.voltage", "VDDP-Spannung", Unit::Volt, 137, 1.0),
    ("cpu.vddg.ccd.voltage", "VDDG-Spannung CCD", Unit::Volt, 139, 1.0),
    ("cpu.vddg.iod.voltage", "VDDG-Spannung IOD", Unit::Volt, 138, 1.0),
    ("cpu.power", "Leistung Kerne und Cache", Unit::Watt, 24, 1.0),
    ("cpu.soc.power", "SoC-Leistung", Unit::Watt, 25, 1.0),
    ("cpu.fclk", "Infinity-Fabric-Takt", Unit::Megahertz, 48, 1.0),
    ("cpu.uclk", "Speichercontroller-Takt", Unit::Megahertz, 50, 1.0),
    ("cpu.mclk", "Speichertakt", Unit::Megahertz, 51, 1.0),
];

/// Index is the one of core 1, the other cores follow consecutively.
const CORE_FIELDS: [Field; 5] = [
    // Effective clock: the set clock (index 212) multiplied by the active share. Sleeping
    // cores therefore show a low value, as in Ryzen Master.
    ("clock", "Takt", Unit::Megahertz, 220, 1000.0),
    ("power", "Leistung", Unit::Watt, 172, 1.0),
    ("temp", "Temperatur", Unit::Celsius, CORE_TEMP, 1.0),
    ("voltage", "Spannung", Unit::Volt, 180, 1.0),
    ("active", "Aktive Zeit (C0)", Unit::Percent, 228, 1.0),
];
const CORE_CLOCK: usize = 0;
const CORE_TEMP: usize = 188;

/// Same order as [`convert`] fills the values.
pub fn channels(cores: usize) -> Vec<Channel> {
    let mut channels: Vec<Channel> = PACKAGE_FIELDS
        .iter()
        .map(|(id, label, unit, ..)| Channel::measured(*id, *label, *unit))
        .collect();
    for core in 1..=cores {
        channels.extend(CORE_FIELDS.iter().map(|(id, label, unit, ..)| {
            Channel::measured(
                format!("cpu.core.{core}.{id}"),
                format!("Kern {core} {label}"),
                *unit,
            )
        }));
    }
    channels.push(Channel::measured("cpu.clock", "Höchster Kerntakt", Unit::Megahertz));
    channels
}

/// `out` belongs to the channels of a processor with any number of cores.
pub fn convert(table: &[f32], out: &mut [Option<f32>]) {
    let field = |index: usize| table.get(index).copied().filter(|v| v.is_finite());
    let core_field = |(.., index, factor): Field, slot: usize| {
        field(index + slot).filter(|v| *v >= 0.0).map(|v| v * factor)
    };
    let (package_out, rest) = out.split_at_mut(PACKAGE_FIELDS.len());
    let Some((clock_out, cores_out)) = rest.split_last_mut() else { return };

    // None of these can be 0 while the processor runs, 0 means that the field is not filled.
    for (slot, (.., index, factor)) in package_out.iter_mut().zip(&PACKAGE_FIELDS) {
        *slot = field(*index).filter(|v| *v > 0.0).map(|v| v * factor);
    }
    // Clock, power and activity of a sleeping core can be 0. The temperature cannot, so it
    // tells a sleeping core from an unused slot.
    let filled: Vec<usize> = (0..SLOTS)
        .filter(|slot| field(CORE_TEMP + slot).is_some_and(|celsius| celsius > 0.0))
        .collect();
    *clock_out = filled
        .iter()
        .filter_map(|slot| core_field(CORE_FIELDS[CORE_CLOCK], *slot))
        .reduce(f32::max);
    // Windows lists only the active cores. With any other number of filled slots it is unknown
    // which slot belongs to which core.
    let (cores_out, _) = cores_out.as_chunks_mut::<{ CORE_FIELDS.len() }>();
    if filled.len() == cores_out.len() {
        for (values, slot) in cores_out.iter_mut().zip(filled) {
            *values = CORE_FIELDS.map(|core| core_field(core, slot));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHANNELS: usize = PACKAGE_FIELDS.len() + SLOTS * CORE_FIELDS.len() + 1;

    const TABLES: [&[u8]; 10] = [
        include_bytes!("../../../fixtures/pm_table_0.bin"),
        include_bytes!("../../../fixtures/pm_table_1.bin"),
        include_bytes!("../../../fixtures/pm_table_2.bin"),
        include_bytes!("../../../fixtures/pm_table_3.bin"),
        include_bytes!("../../../fixtures/pm_table_4.bin"),
        include_bytes!("../../../fixtures/pm_table_5.bin"),
        include_bytes!("../../../fixtures/pm_table_6.bin"),
        include_bytes!("../../../fixtures/pm_table_7.bin"),
        include_bytes!("../../../fixtures/pm_table_8.bin"),
        include_bytes!("../../../fixtures/pm_table_9.bin"),
    ];

    fn table(sample: usize) -> Vec<f32> {
        TABLES[sample].as_chunks().0.iter().map(|bytes| f32::from_le_bytes(*bytes)).collect()
    }

    fn converted(table: &[f32]) -> impl Fn(&str) -> Option<f32> + use<> {
        let mut out = vec![None; CHANNELS];
        convert(table, &mut out);
        let channels = channels(SLOTS);
        move |id| out[channels.iter().position(|c| c.id == id).expect(id)]
    }

    fn assert_near(actual: f32, expected: f32, tolerance: f32, what: &str) {
        assert!((actual - expected).abs() <= tolerance, "{what}: {actual} instead of {expected}");
    }

    /// Start times of the recorded samples in milliseconds.
    fn sample_times() -> Vec<i64> {
        include_str!("../../../fixtures/registers.txt")
            .lines()
            .filter_map(|line| line.strip_prefix("sample ")?.split_once(" at ")?.1.parse().ok())
            .collect()
    }

    /// Afterburner publishes the averages of the same second about 0.5 s later.
    fn afterburner(sample: usize) -> impl Fn(&str) -> f32 {
        let time = sample_times()[sample] + 500;
        let line = include_str!("../../../fixtures/afterburner.txt")
            .lines()
            .min_by_key(|line| {
                (line.split_once(' ').unwrap().0.parse::<i64>().unwrap() - time).abs()
            })
            .unwrap();
        move |name| {
            let values = line.split_once(' ').unwrap().1;
            let value = values.split(';').find_map(|v| v.strip_prefix(name)?.strip_prefix('='));
            value.expect(name).parse().unwrap()
        }
    }

    #[test]
    fn ids_are_unique_and_complete() {
        let channels = channels(SLOTS);
        let mut ids: Vec<&str> = channels.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids.len(), CHANNELS);
        for id in ["cpu.temp", "cpu.clock", "cpu.core.8.active"] {
            assert!(ids.contains(&id), "{id}");
        }
        for (id, ..) in CORE_FIELDS {
            assert!(ids.contains(&format!("cpu.core.1.{id}").as_str()), "{id}");
        }
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), channels.len());
    }

    #[test]
    fn converts_recorded_table() {
        let value = converted(&table(6));
        for (id, expected) in [
            ("cpu.temp.limit", 90.0),
            ("cpu.ppt.limit", 142.0),
            ("cpu.tdc.limit", 95.0),
            ("cpu.edc.limit", 140.0),
            ("cpu.temp", 79.21),
            ("cpu.ppt", 103.05),
            ("cpu.tdc", 64.21),
            ("cpu.edc", 132.4),
            ("cpu.voltage", 1.270),
            ("cpu.soc.voltage", 0.994),
            ("cpu.vddp.voltage", 0.900),
            ("cpu.vddg.ccd.voltage", 0.900),
            ("cpu.vddg.iod.voltage", 0.900),
            ("cpu.power", 78.44),
            ("cpu.soc.power", 7.909),
            // DDR4-3200, confirmed by Windows (ConfiguredClockSpeed 3200).
            ("cpu.fclk", 1600.0),
            ("cpu.uclk", 1600.0),
            ("cpu.mclk", 1600.0),
            ("cpu.clock", 4287.0),
            ("cpu.core.1.active", 100.0),
            ("cpu.core.3.temp", 76.04),
            ("cpu.core.8.voltage", 1.120),
        ] {
            assert_near(value(id).expect(id), expected, expected * 0.001, id);
        }
    }

    /// The parts of the socket power add up, and voltage times current gives the power.
    #[test]
    fn recorded_fields_are_consistent() {
        for sample in 0..TABLES.len() {
            let table = table(sample);
            let value = converted(&table);
            let parts = value("cpu.power").unwrap()
                + value("cpu.soc.power").unwrap()
                + table[26..=28].iter().sum::<f32>();
            assert_near(value("cpu.ppt").unwrap(), parts, 0.3, "socket power");
            let soc = value("cpu.soc.voltage").unwrap() * table[46];
            assert_near(value("cpu.soc.power").unwrap(), soc, 0.05, "soc power");
            for core in 0..SLOTS {
                let active = value(&format!("cpu.core.{}.active", core + 1)).unwrap();
                assert_near(active + table[236 + core] + table[244 + core], 100.0, 0.1, "C states");
                let clock = value(&format!("cpu.core.{}.clock", core + 1)).unwrap();
                // Sample 0 averages over a long time with changing clocks.
                if sample > 0 {
                    assert_near(clock, table[212 + core] * 10.0 * active, 60.0, "effective clock");
                }
            }
        }
    }

    /// Sample 0 is left out: it averages over the unknown time before the recording.
    #[test]
    fn matches_afterburner() {
        for sample in 1..TABLES.len() {
            let value = converted(&table(sample));
            let reference = afterburner(sample);
            for core in 1..=SLOTS {
                let power = reference(&format!("CPU{} power", 2 * core - 1));
                let id = format!("cpu.core.{core}.power");
                assert_near(value(&id).unwrap(), power, power * 0.05, &id);
            }
            // Afterburner shows the momentary value, the table an average of the second.
            let tolerance = if sample == 1 { 6.0 } else { 3.0 };
            let temperature = reference("CPU temperature");
            assert_near(value("cpu.temp").unwrap(), temperature, tolerance, "cpu.temp");
        }
    }

    #[test]
    fn unfilled_table_gives_no_values() {
        for table in [vec![0.0; 1024], vec![f32::from_bits(u32::MAX); 1024], vec![]] {
            let mut out = vec![None; CHANNELS];
            convert(&table, &mut out);
            assert!(out.iter().all(Option::is_none));
        }
    }

    #[test]
    fn sleeping_core_reports_zero() {
        let mut table = table(6);
        table[220] = 0.0;
        table[228] = 0.0;
        let value = converted(&table);
        assert_eq!(value("cpu.core.1.clock"), Some(0.0));
        assert_eq!(value("cpu.core.1.active"), Some(0.0));
    }

    /// Six active cores in slots 1, 2, 4, 5, 7 and 8, as in a Ryzen 5 5600X.
    #[test]
    fn gaps_are_closed_if_the_number_of_cores_matches() {
        let mut table = table(6);
        for gap in [2, 5] {
            table[CORE_TEMP + gap] = 0.0;
            table[220 + gap] = 9.0;
        }
        let channels = channels(6);
        let mut out = vec![None; channels.len()];
        convert(&table, &mut out);
        let value = |id: &str| out[channels.iter().position(|c| c.id == id).expect(id)];
        for (core, slot) in [0, 1, 3, 4, 6, 7].into_iter().enumerate() {
            let id = format!("cpu.core.{}.temp", core + 1);
            assert_eq!(value(&id), Some(table[CORE_TEMP + slot]), "{id}");
        }
        assert!(value("cpu.clock").unwrap() < 5000.0, "an unused slot is no core");
        assert_eq!(value("cpu.ppt"), Some(table[1]));
    }

    #[test]
    fn unclear_slots_leave_only_the_values_of_the_package() {
        let mut table = table(6);
        table[CORE_TEMP + 2] = 0.0;
        // Seven filled slots, but six cores.
        let channels = channels(6);
        let mut out = vec![None; channels.len()];
        convert(&table, &mut out);
        for (channel, value) in channels.iter().zip(&out) {
            assert_eq!(value.is_none(), channel.id.starts_with("cpu.core."), "{}", channel.id);
        }
    }
}
