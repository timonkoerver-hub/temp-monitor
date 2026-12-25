//! Intel Core since the second generation (Sandy Bridge).
//!
//! Source of all register facts: Intel Software Developer's Manual, volume 3 (chapters on
//! thermal monitoring and RAPL) and volume 4 (tables 2-2 and 2-20). The reading of the package
//! was compared with the Linux drivers `coretemp`, `intel_tcc` and `intel_rapl`.

use std::arch::x86_64::__cpuid;
use std::time::Instant;

use super::generic::{Capabilities, ClockMeter, EnergyMeter, Readings};
use super::processors::{Core, visit};
use crate::pawnio::{IntelMsr, IntelProcessor, Result};
use crate::platform::{Processor, Vendor};

/// Silvermont and Airmont. Their energy counter uses another unit.
const OLD_ATOMS: [u32; 6] = [0x37, 0x4A, 0x4C, 0x4D, 0x5A, 0x5D];
/// Atom processors and their successors (Goldmont, Tremont, Gracemont and later) and Xeon Phi.
/// The manual lists the core voltage only for the Core and Xeon families.
const WITHOUT_VOLTAGE: [u32; 11] =
    [0x57, 0x5C, 0x5F, 0x7A, 0x85, 0x86, 0x96, 0x9C, 0xB6, 0xBE, 0xDD];

/// Values that this processor can deliver, `None` if it is not an Intel processor.
pub fn capabilities(processor: &Processor) -> Option<Capabilities> {
    if processor.vendor != Vendor::Intel || __cpuid(0).eax < 6 {
        return None;
    }
    let power_management = __cpuid(6);
    Some(capabilities_of(processor, power_management.eax, power_management.ecx))
}

/// `eax` and `ecx` are the results of `cpuid(6)`.
fn capabilities_of(processor: &Processor, eax: u32, ecx: u32) -> Capabilities {
    // The sensor for the whole package came with Sandy Bridge. So did the energy counter, which
    // CPUID does not announce. TjMax, needed for all temperatures, is a little older.
    let package_sensor = eax >> 6 & 1 == 1;
    let old_atom = processor.family == 6 && OLD_ATOMS.contains(&processor.model);
    let power = package_sensor && !old_atom;
    Capabilities {
        temp: package_sensor,
        temp_limit: package_sensor,
        power,
        power_limit: power,
        voltage: power && processor.family == 6 && !WITHOUT_VOLTAGE.contains(&processor.model),
        clocks: ecx & 1 == 1,
        core_temps: package_sensor && eax & 1 == 1,
    }
}

pub struct Reader {
    registers: IntelProcessor,
    meters: Meters,
}

impl Reader {
    /// Also starts the first interval of the counters.
    pub fn open(capabilities: Capabilities, cores: &[Core]) -> Result<Self> {
        let registers = IntelProcessor::open()?;
        let unit = if capabilities.power { registers.read_msr(IntelMsr::PowerUnit)? } else { 0 };
        let mut reader = Self { registers, meters: Meters::new(capabilities, unit) };
        reader.read(cores);
        Ok(reader)
    }

    pub fn read(&mut self, cores: &[Core]) -> Readings {
        self.meters.read(cores, |register| self.registers.read_msr(register).ok())
    }
}

/// Everything that is remembered between two readings.
struct Meters {
    capabilities: Capabilities,
    power_unit: u64,
    energy: EnergyMeter,
    clocks: ClockMeter,
}

impl Meters {
    fn new(capabilities: Capabilities, power_unit: u64) -> Self {
        Self {
            capabilities,
            power_unit,
            energy: EnergyMeter::new(power_unit),
            clocks: ClockMeter::default(),
        }
    }

    /// `register` reads from the processor that the calling thread runs on.
    fn read(&mut self, cores: &[Core], register: impl Fn(IntelMsr) -> Option<u64>) -> Readings {
        let mut readings = Readings::new(cores.len());
        visit(cores, |stop| {
            if stop.first_of_core {
                // Performance and efficiency cores of one processor can have different ones.
                let tj_max = if self.capabilities.temp {
                    register(IntelMsr::TemperatureTarget).and_then(temperature_target)
                } else {
                    None
                };
                if self.capabilities.core_temps {
                    readings.core_temps[stop.core] =
                        register(IntelMsr::CoreThermalStatus).and_then(|r| celsius(r, tj_max?));
                }
                if stop.core == 0 {
                    self.read_package(&register, tj_max, &mut readings);
                }
            }
            if self.capabilities.clocks
                && let Some(cycles) = register(IntelMsr::ActualCycles)
            {
                self.clocks.record(stop, Instant::now(), cycles, &mut readings);
            }
        });
        readings
    }

    /// The registers of the package are the same on all processors. They are read on the first
    /// one because the temperature needs its `tj_max`.
    fn read_package(
        &mut self,
        register: &impl Fn(IntelMsr) -> Option<u64>,
        tj_max: Option<f32>,
        readings: &mut Readings,
    ) {
        if self.capabilities.temp {
            readings.temp =
                register(IntelMsr::PackageThermalStatus).and_then(|r| celsius(r, tj_max?));
            readings.temp_limit = tj_max;
        }
        if self.capabilities.power {
            readings.power = register(IntelMsr::PackageEnergy)
                .and_then(|energy| self.energy.watts(Instant::now(), energy));
            // Tuning programs can change the limit at any time.
            readings.power_limit = register(IntelMsr::PackagePowerLimit)
                .and_then(|limits| power_limit(limits, self.power_unit));
        }
        if self.capabilities.voltage {
            readings.voltage = register(IntelMsr::PerformanceStatus).and_then(volts);
        }
    }
}

/// Bits 23:16 are TjMax. Laptops can lower the point where the processor slows down with an
/// offset in the bits above. It is left out because its width differs between models.
fn temperature_target(register: u64) -> Option<f32> {
    Some((register >> 16 & 0xFF) as f32).filter(|celsius| *celsius > 0.0)
}

/// Bits 22:16 are the degrees below TjMax, bit 31 says that they are valid. The manual only
/// mentions bit 31 for the cores, but the package sets it too and Linux relies on it.
fn celsius(status: u64, tj_max: f32) -> Option<f32> {
    (status >> 31 & 1 == 1).then_some(tj_max - (status >> 16 & 0x7F) as f32)
}

/// The register holds a limit for lasting load (PL1, bits 14:0, active if bit 15 is set) and a
/// higher one for short time (PL2, bits 46:32, bit 47). PL2 is the counterpart of the socket
/// limit PPT of AMD: the processor does not go beyond it. PL1 counts if there is no PL2.
fn power_limit(register: u64, unit_register: u64) -> Option<f32> {
    let watts_per_step = 0.5f32.powi((unit_register & 0xF) as i32);
    let limit = |bits: u64| {
        let active = bits >> 15 & 1 == 1;
        let watts = (bits & 0x7FFF) as f32 * watts_per_step;
        // Many mainboards enter the highest possible number, 4095 W, for "no limit".
        (active && watts > 0.0 && watts < 1000.0).then_some(watts)
    };
    limit(register >> 32).or_else(|| limit(register))
}

/// Bits 47:32 in steps of 1/8192 V. This is the voltage that the cores request.
fn volts(status: u64) -> Option<f32> {
    let steps = status >> 32 & 0xFFFF;
    (steps > 0).then(|| steps as f32 / 8192.0).filter(|volts| *volts < 2.5)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::Duration;

    use super::super::generic::Field;
    use super::*;

    /// Energy unit 2^-14 J, power unit 1/8 W, the usual value of Core processors.
    const UNIT: u64 = 0x000A_0E03;
    /// Digital sensor for cores and package, cycle counter.
    const EAX: u32 = 1 | 1 << 6;
    const ECX: u32 = 1;

    fn processor(family: u32, model: u32) -> Processor {
        Processor { vendor: Vendor::Intel, family, model, name: String::new() }
    }

    #[test]
    fn temperatures_count_down_from_tj_max() {
        assert_eq!(temperature_target(0x0064_0000), Some(100.0));
        // With offset 10 in the upper bits.
        assert_eq!(temperature_target(0x0A73_1400), Some(115.0));
        assert_eq!(temperature_target(0), None);
        // 0x43 are 67 degrees below TjMax.
        assert_eq!(celsius(0x8843_0800, 100.0), Some(33.0));
        assert_eq!(celsius(0x0843_0800, 100.0), None);
        assert_eq!(celsius(0x8800_0000, 100.0), Some(100.0));
    }

    #[test]
    fn power_limit_prefers_the_active_short_one() {
        // 125 W lasting and 253 W short, both active: 1000 and 2024 steps.
        let (lasting, short) = (1000u64 | 1 << 15, 2024u64 | 1 << 15);
        assert_eq!(power_limit(short << 32 | lasting, UNIT), Some(253.0));
        assert_eq!(power_limit(2024 << 32 | lasting, UNIT), Some(125.0));
        // Clamping, time window and lock around the values change nothing.
        let more = 1 << 63 | 0x43 << 48 | 1 << 16 | 0x6E << 17;
        assert_eq!(power_limit(short << 32 | lasting | more, UNIT), Some(253.0));
        assert_eq!(power_limit(0xFFF8 << 32 | 0xFFF8, UNIT), None, "4095 W is no limit");
        assert_eq!(power_limit(0xFFF8 << 32 | lasting, UNIT), Some(125.0));
        assert_eq!(power_limit(0, UNIT), None);
    }

    #[test]
    fn voltage_is_in_the_upper_half() {
        assert_eq!(volts(0x2800 << 32 | 0x2D00), Some(1.25));
        assert_eq!(volts(0x2D00), None);
        assert_eq!(volts(u64::MAX), None);
    }

    #[test]
    fn capabilities_follow_the_generation() {
        let all = Capabilities {
            temp: true,
            temp_limit: true,
            power: true,
            power_limit: true,
            voltage: true,
            clocks: true,
            core_temps: true,
        };
        // Sandy Bridge, Skylake, Alder Lake, Raptor Lake, Arrow Lake.
        for model in [0x2A, 0x5E, 0x97, 0xB7, 0xC6] {
            assert_eq!(capabilities_of(&processor(6, model), EAX, ECX), all);
        }
        // Family 18: Nova Lake.
        let without_voltage = Capabilities { voltage: false, ..all };
        for (family, model) in [(6, 0xBE), (18, 0x01)] {
            let actual = capabilities_of(&processor(family, model), EAX, ECX);
            assert_eq!(actual, without_voltage);
        }
        let bay_trail = capabilities_of(&processor(6, 0x37), EAX, ECX);
        assert!(bay_trail.temp && !bay_trail.power && !bay_trail.power_limit);
        // Nehalem has sensors in the cores only.
        let nehalem = capabilities_of(&processor(6, 0x1E), 1, ECX);
        assert_eq!(nehalem, Capabilities { clocks: true, ..Default::default() });
        // A virtual machine usually hides everything.
        assert_eq!(capabilities_of(&processor(6, 0xB7), 0, 0), Capabilities::default());
    }

    /// The registers are made up: a hybrid processor whose first core has another TjMax than the
    /// second one. The first two logical processors stand for the cores, because a virtual
    /// machine often has a single real core.
    #[test]
    fn reads_package_and_cores_of_a_hybrid_processor() {
        let cores = &[Core { group: 0, mask: 0b01 }, Core { group: 0, mask: 0b10 }];
        let capabilities = capabilities_of(&processor(6, 0xB7), EAX, ECX);
        let mut meters = Meters::new(capabilities, UNIT);
        let second_reading = Cell::new(false);
        let register = |register| {
            let on_first_core = unsafe {
                let number = windows::Win32::System::Threading::GetCurrentProcessorNumber();
                cores[0].processors().any(|processor| processor == number)
            };
            Some(match register {
                IntelMsr::TemperatureTarget if on_first_core => 100 << 16,
                IntelMsr::TemperatureTarget => 90 << 16,
                IntelMsr::CoreThermalStatus if on_first_core => 1 << 31 | 30 << 16,
                IntelMsr::CoreThermalStatus => 1 << 31 | 40 << 16,
                IntelMsr::PackageThermalStatus => 1 << 31 | 25 << 16,
                IntelMsr::PackagePowerLimit => (2024 | 1 << 15) << 32,
                IntelMsr::PerformanceStatus => 0x2800 << 32,
                IntelMsr::PackageEnergy | IntelMsr::ActualCycles if second_reading.get() => 1 << 20,
                IntelMsr::PackageEnergy | IntelMsr::ActualCycles => 0,
                IntelMsr::PowerUnit => UNIT,
            })
        };

        let first = meters.read(cores, register);
        assert_eq!(first.temp, Some(75.0));
        assert_eq!(first.temp_limit, Some(100.0));
        assert_eq!(first.core_temps, [Some(70.0), Some(50.0)]);
        assert_eq!(first.power_limit, Some(253.0));
        assert_eq!(first.voltage, Some(1.25));
        assert_eq!((first.power, first.get(Field::HighestClock)), (None, None));

        second_reading.set(true);
        std::thread::sleep(Duration::from_millis(20));
        let second = meters.read(cores, register);
        // 2^20 steps are 64 J, 2^20 cycles in at least 20 ms are at most 53 MHz.
        assert!(second.power.is_some_and(|watts| watts > 0.0 && watts <= 3200.0));
        assert!(second.core_clocks.iter().all(|c| c.is_some_and(|mhz| mhz <= 52.5)));

        let nothing = Meters::new(capabilities, UNIT).read(cores, |_| None);
        assert_eq!(nothing, Readings::new(2));
    }
}
