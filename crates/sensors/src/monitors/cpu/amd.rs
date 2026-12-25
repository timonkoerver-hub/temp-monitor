//! AMD Ryzen of family 17h to 1Ah through registers that do not depend on the firmware version.
//!
//! Register facts: Linux drivers `k10temp` (temperature), `zenpower` (voltage) and
//! `amd/power` (energy), LibreHardwareMonitor `Amd17Cpu.cs`.

use std::arch::x86_64::__cpuid;
use std::time::Instant;

use super::generic::{Capabilities, ClockMeter, EnergyMeter, Readings};
use super::processors::{Core, visit};
use crate::pawnio::{AmdFamily17, AmdMsr, AmdSmn, Result};
use crate::platform::{Processor, Vendor};

/// Some processors add an offset to the reported temperature for the fan control.
const REPORTED_OFFSETS: [(&str, f32); 6] = [
    ("Ryzen 5 1600X", 20.0),
    ("Ryzen 7 1700X", 20.0),
    ("Ryzen 7 1800X", 20.0),
    ("Ryzen 7 2700X", 10.0),
    ("Ryzen Threadripper 19", 27.0),
    ("Ryzen Threadripper 29", 27.0),
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Model {
    temperature_offset: f32,
    has_energy_counter: bool,
    has_cycle_counter: bool,
    /// Telemetry register of the core voltage, `None` where it is not known.
    voltage: Option<AmdSmn>,
}

/// Results of the instruction CPUID that say what a processor can do.
#[derive(Debug, Clone, Copy)]
struct Features {
    /// `cpuid(6).ecx`
    power_management: u32,
    /// `cpuid(0x8000_0007).edx`
    advanced_power_management: u32,
    /// `cpuid(0x8000_001E).ecx`
    nodes: u32,
}

impl Model {
    /// `None` if this processor is not an AMD Ryzen.
    pub fn detect(processor: &Processor) -> Option<Self> {
        // Asking for a leaf that does not exist gives the values of another one.
        if __cpuid(0).eax < 6 || __cpuid(0x8000_0000).eax < 0x8000_001E {
            return None;
        }
        Self::new(
            processor,
            Features {
                power_management: __cpuid(6).ecx,
                advanced_power_management: __cpuid(0x8000_0007).edx,
                nodes: __cpuid(0x8000_001E).ecx,
            },
        )
    }

    #[cfg(test)]
    pub fn with_all_features(processor: &Processor) -> Option<Self> {
        Self::new(processor, tests::ALL)
    }

    fn new(processor: &Processor, features: Features) -> Option<Self> {
        let (family, model) = (processor.family, processor.model);
        if processor.vendor != Vendor::Amd || !(0x17..=0x1A).contains(&family) {
            return None;
        }
        // The first two generations of Threadripper and Epyc consist of several complete
        // processors. Energy and voltage read there would only cover one of them.
        let single_node = features.nodes >> 8 & 0x7 == 0;
        let voltage = match (family, model) {
            // Zen and Zen+, with and without graphics.
            (0x17, 0x01 | 0x08 | 0x11 | 0x18) if single_node => Some(AmdSmn::TelemetryC),
            (0x17, 0x31) => Some(AmdSmn::Telemetry14),
            (0x17, 0x71) | (0x19, 0x21) => Some(AmdSmn::Telemetry10),
            // Later models and Zen 2 and 3 with graphics keep it elsewhere or not at all.
            _ => None,
        };
        Some(Self {
            temperature_offset: REPORTED_OFFSETS
                .iter()
                .find(|(name, _)| family == 0x17 && processor.name.contains(name))
                .map_or(0.0, |(_, offset)| *offset),
            has_energy_counter: single_node && features.advanced_power_management >> 14 & 1 == 1,
            has_cycle_counter: features.power_management & 1 == 1,
            voltage,
        })
    }

    pub fn capabilities(self) -> Capabilities {
        Capabilities {
            temp: true,
            // No register for the limits of temperature and power is documented.
            temp_limit: false,
            power: self.has_energy_counter,
            power_limit: false,
            voltage: self.voltage.is_some(),
            clocks: self.has_cycle_counter,
            // The sensors belong to the chiplets, not to the cores.
            core_temps: false,
        }
    }
}

pub struct Reader {
    registers: AmdFamily17,
    model: Model,
    energy: Option<EnergyMeter>,
    clocks: ClockMeter,
}

impl Reader {
    /// Also starts the first interval of the counters.
    pub fn open(model: Model, cores: &[Core]) -> Result<Self> {
        let registers = AmdFamily17::open()?;
        let energy = if model.has_energy_counter {
            Some(EnergyMeter::new(registers.read_msr(AmdMsr::PowerUnit)?))
        } else {
            None
        };
        let mut reader = Self { registers, model, energy, clocks: ClockMeter::default() };
        reader.read(cores);
        Ok(reader)
    }

    pub fn read(&mut self, cores: &[Core]) -> Readings {
        let mut readings = Readings::new(cores.len());
        if let Some(voltage) = self.model.voltage {
            let registers = [AmdSmn::Temperature, AmdSmn::TelemetryMissing, voltage];
            if let Ok([temperature, missing, telemetry]) = self.registers.read_smn(registers) {
                readings.temp = celsius(temperature, self.model.temperature_offset);
                readings.voltage = volts(missing, telemetry);
            }
        } else if let Ok([temperature]) = self.registers.read_smn([AmdSmn::Temperature]) {
            readings.temp = celsius(temperature, self.model.temperature_offset);
        }
        if let Some(meter) = &mut self.energy
            && let Ok(energy) = self.registers.read_msr(AmdMsr::PackageEnergy)
        {
            readings.power = meter.watts(Instant::now(), energy);
        }
        if self.model.has_cycle_counter {
            visit(cores, |stop| {
                if let Ok(cycles) = self.registers.read_msr(AmdMsr::ActualCycles) {
                    self.clocks.record(stop, Instant::now(), cycles, &mut readings);
                }
            });
        }
        readings
    }
}

/// Bits 31:21 in steps of 0.125 degrees. The range starts at -49 degrees if bit 19 or both bits
/// 17:16 are set.
fn celsius(register: u32, reported_offset: f32) -> Option<f32> {
    // Failed reads of this bus give all zeros or all ones.
    if register == 0 || register == u32::MAX {
        return None;
    }
    let shifted = register >> 19 & 1 == 1 || register >> 16 & 0b11 == 0b11;
    let start = if shifted { -49.0 } else { 0.0 };
    Some((register >> 21) as f32 * 0.125 + start - reported_offset)
}

/// Bits 23:16 are the voltage below 1.55 V in steps of 6.25 mV.
fn volts(missing: u32, telemetry: u32) -> Option<f32> {
    let steps = telemetry >> 16 & 0xFF;
    // 0 is a regulator that sends nothing. The last steps would be no voltage at all.
    (missing & 1 == 0 && (1..0xF8).contains(&steps)).then_some(1.55 - steps as f32 * 0.00625)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub const ALL: Features =
        Features { power_management: 1, advanced_power_management: 1 << 14, nodes: 0 };

    fn model(family: u32, model: u32, name: &str, features: Features) -> Option<Model> {
        let name = name.into();
        Model::new(&Processor { vendor: Vendor::Amd, family, model, name }, features)
    }

    #[test]
    fn temperature_uses_both_ranges_and_the_offset() {
        // 600 steps are 75 degrees.
        let raw = 600 << 21;
        assert_eq!(celsius(raw, 0.0), Some(75.0));
        assert_eq!(celsius(raw, 10.0), Some(65.0));
        assert_eq!(celsius(raw | 1 << 19, 0.0), Some(26.0));
        assert_eq!(celsius(raw | 0b11 << 16, 0.0), Some(26.0));
        assert_eq!(celsius(raw | 0b01 << 16, 0.0), Some(75.0));
        assert_eq!(celsius(0, 0.0), None);
        assert_eq!(celsius(u32::MAX, 0.0), None);
    }

    #[test]
    fn voltage_needs_telemetry() {
        assert_eq!(volts(0, 0x0130_0015), Some(1.25));
        assert_eq!(volts(1, 0x0130_0015), None);
        assert_eq!(volts(0, 0), None);
        assert_eq!(volts(0, u32::MAX), None);
    }

    #[test]
    fn models_differ_in_offset_and_voltage() {
        let zen_plus = model(0x17, 0x08, "AMD Ryzen 7 2700X Eight-Core Processor", ALL).unwrap();
        assert_eq!(zen_plus.temperature_offset, 10.0);
        assert_eq!(zen_plus.voltage, Some(AmdSmn::TelemetryC));
        let vermeer = model(0x19, 0x21, "AMD Ryzen 9 5900X 12-Core Processor", ALL).unwrap();
        assert_eq!(vermeer.temperature_offset, 0.0);
        assert_eq!(vermeer.voltage, Some(AmdSmn::Telemetry10));
        let zen5 = model(0x1A, 0x44, "AMD Ryzen 9 9950X 16-Core Processor", ALL).unwrap();
        assert_eq!(
            zen5.capabilities(),
            Capabilities { temp: true, power: true, clocks: true, ..Default::default() }
        );
    }

    #[test]
    fn several_nodes_have_no_common_energy_or_voltage() {
        let features = Features { nodes: 0x100, ..ALL };
        let name = "AMD Ryzen Threadripper 1950X 16-Core Processor";
        let threadripper = model(0x17, 0x01, name, features).unwrap();
        assert_eq!(threadripper.temperature_offset, 27.0);
        assert_eq!(
            threadripper.capabilities(),
            Capabilities { temp: true, clocks: true, ..Default::default() }
        );
    }

    #[test]
    fn other_processors_are_left_alone() {
        assert_eq!(model(0x15, 0x02, "AMD FX-8350", ALL), None);
        assert_eq!(model(0x1B, 0x00, "", ALL), None);
        let name = "Intel(R) Core(TM) i9-13900K".into();
        let intel = Processor { vendor: Vendor::Intel, family: 0x17, model: 0x71, name };
        assert_eq!(Model::new(&intel, ALL), None);
    }
}
