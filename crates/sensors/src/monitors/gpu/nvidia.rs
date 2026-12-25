//! NVIDIA cards: NVML, NVAPI and thermal registers.
//!
//! NVML and NVAPI work without administrator rights, the thermal registers do not.

use std::ffi::c_void;
use std::time::Instant;

use nvml_wrapper::bitmasks::device::ThrottleReasons;
use nvml_wrapper::enum_wrappers::device::{Clock, TemperatureSensor};
use nvml_wrapper::enums::device::SampleValue;
use nvml_wrapper::error::NvmlError;
use nvml_wrapper::struct_wrappers::device::FieldValueSample;
use nvml_wrapper::structs::device::FieldId;
use nvml_wrapper::sys_exports::field_id::NVML_FI_DEV_POWER_INSTANT;
use nvml_wrapper::{Device, Nvml};
use windows::Win32::System::LibraryLoader::GetProcAddress;
use windows::core::PCSTR;

use super::{Source, Value, load_system_library, plausible_temperature, system_library};
use crate::pawnio::{Error, NvidiaThermal, PciAddress};

/// More than any known card has.
const MAX_FANS: usize = 8;
/// Assumed while the driver is missing. Most cards have two that can be read separately.
const USUAL_FANS: usize = 2;

pub struct Nvidia {
    name: Option<String>,
    address: Option<PciAddress>,
    nvml: Source<NvmlSource>,
    nvapi: Source<Nvapi>,
    thermal: Source<NvidiaThermal>,
}

/// Everything that one `read` collects.
#[derive(Debug, Default)]
pub struct Reading {
    nvml: NvmlValues,
    nvapi: NvapiValues,
    thermal: ThermalValues,
}

impl Reading {
    pub fn get(&self, value: Value) -> Option<f32> {
        let Self { nvml, nvapi, thermal } = self;
        match value {
            Value::Temperature => nvml.temperature,
            Value::Hotspot => thermal.hotspot,
            Value::MemoryTemperature => thermal.memory,
            Value::Load => nvapi.loads[0],
            Value::MemoryControllerLoad => nvapi.loads[1],
            Value::VideoLoad => nvapi.loads[2],
            Value::BusLoad => nvapi.loads[3],
            Value::Power => nvml.power,
            Value::PowerLimit => nvml.power_limit,
            Value::Clock => nvml.clock,
            Value::MemoryClock => nvml.memory_clock,
            Value::Voltage => nvapi.voltage,
            Value::Vram => nvml.vram,
            Value::VramLimit => nvml.vram_total,
            Value::FanSpeed(fan) => *nvml.fan_speeds.get(fan)?,
            Value::FanRpm(fan) => *nvml.fan_rpms.get(fan)?,
            Value::LimitedByTemperature => {
                either(nvml.limited_by_temperature, nvapi.limited_by_temperature)
            }
            Value::LimitedByPower => either(nvml.limited_by_power, nvapi.limited_by_power),
            Value::LimitedByVoltage => nvapi.limited_by_voltage.map(flag),
            Value::Idle => nvapi.idle.map(flag),
        }
    }
}

impl Nvidia {
    pub fn new() -> Self {
        Self {
            name: None,
            address: None,
            nvml: Source::new(),
            nvapi: Source::new(),
            thermal: Source::new(),
        }
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// What the card can report, `None` if there is none or its driver does not answer.
    pub fn supported(&mut self, now: Instant) -> Option<Vec<Value>> {
        self.read(now);
        let nvml = self.nvml.open.as_ref()?;
        let device = nvml.nvml.device_by_index(0).ok()?;
        let nvapi = self.nvapi.open.as_ref();
        // NVAPI belongs to every driver. If it does not answer now, it may do so later.
        let nvapi_delivers = |value| nvapi.is_none_or(|nvapi| nvapi.delivers(value));
        let values = Value::all(nvml.fans).filter(|value| match value {
            Value::Hotspot => nvml.device_id.is_some_and(has_hotspot_registers),
            Value::MemoryTemperature => nvml.device_id.is_some_and(has_memory_registers),
            Value::LimitedByTemperature | Value::LimitedByPower => {
                nvml_delivers(&device, *value) || nvapi_delivers(*value)
            }
            Value::Load
            | Value::MemoryControllerLoad
            | Value::VideoLoad
            | Value::BusLoad
            | Value::Voltage
            | Value::LimitedByVoltage
            | Value::Idle => nvapi_delivers(*value),
            _ => nvml_delivers(&device, *value),
        });
        Some(values.collect())
    }

    pub fn read(&mut self, now: Instant) -> Reading {
        let mut reading = Reading::default();
        if let Some(source) = self.nvml.get(now, NvmlSource::open) {
            reading.nvml = source.read();
            if self.name.is_none() {
                self.name.clone_from(&source.name);
            }
            self.address = source.address.or(self.address);
            if reading.nvml == NvmlValues::default() {
                self.nvml.lost(now);
            }
        }

        let Some(gpu) = self.address else { return reading };
        if let Some(nvapi) = self.nvapi.get(now, || Nvapi::open(gpu.bus)) {
            reading.nvapi = nvapi.read();
            if reading.nvapi == NvapiValues::default() {
                self.nvapi.lost(now);
            }
        }
        if let Some(thermal) = self.thermal.get(now, || NvidiaThermal::open().ok()) {
            match read_thermal(thermal, gpu) {
                Some(values) => reading.thermal = values,
                None => self.thermal.lost(now),
            }
        }
        reading
    }
}

/// Usual scope of a card that Windows lists while its driver does not answer.
pub fn expected(device_id: u16) -> Vec<Value> {
    Value::all(USUAL_FANS)
        .filter(|value| match value {
            Value::Hotspot => has_hotspot_registers(device_id),
            Value::MemoryTemperature => has_memory_registers(device_id),
            _ => true,
        })
        .collect()
}

/// Chips whose thermal registers the PawnIO module reads (`Nvidia.p`, release 0.2.12,
/// `check_thermal_architecture`): GB202, GB203, GB205, GB206 and GB207. It asks the chip, here
/// the PCI device id answers the same without rights. Ranges from <https://pci-ids.ucw.cz>.
fn has_hotspot_registers(device_id: u16) -> bool {
    // 0x2C2C and 0x2D2C are not GB20x chips but lie between them.
    matches!(device_id, 0x2B80..=0x2DFF | 0x2F00..=0x2F7F) && !matches!(device_id, 0x2C2C | 0x2D2C)
}

/// Same for the memory temperatures (`check_memory_temp_architecture`): additionally the
/// chips GA102 to GA107 (RTX 30) and AD102 to AD107 (RTX 40). Some of these cards have memory
/// without a sensor. The device id does not tell, the value then stays empty.
fn has_memory_registers(device_id: u16) -> bool {
    matches!(device_id, 0x2200..=0x223F | 0x2400..=0x28FF) || has_hotspot_registers(device_id)
}

fn flag(active: bool) -> f32 {
    f32::from(u8::from(active))
}

/// NVML and NVAPI see different causes of the same limit, so one of them is enough.
fn either(a: Option<bool>, b: Option<bool>) -> Option<f32> {
    match (a, b) {
        (None, None) => None,
        _ => Some(flag(a == Some(true) || b == Some(true))),
    }
}

#[derive(Debug, Default, PartialEq)]
struct NvmlValues {
    temperature: Option<f32>,
    power: Option<f32>,
    power_limit: Option<f32>,
    clock: Option<f32>,
    memory_clock: Option<f32>,
    vram: Option<f32>,
    vram_total: Option<f32>,
    fan_speeds: [Option<f32>; MAX_FANS],
    fan_rpms: [Option<f32>; MAX_FANS],
    limited_by_temperature: Option<bool>,
    limited_by_power: Option<bool>,
}

struct NvmlSource {
    nvml: Nvml,
    name: Option<String>,
    address: Option<PciAddress>,
    device_id: Option<u16>,
    fans: usize,
}

impl NvmlSource {
    fn open() -> Option<Self> {
        // The absolute path keeps other folders from supplying the DLL to an elevated process.
        let path = system_library("nvml.dll")?;
        let nvml = Nvml::builder().lib_path(path.as_os_str()).init().ok()?;
        let device = nvml.device_by_index(0).ok()?;
        let name = device.name().ok();
        let pci = device.pci_info().ok();
        // The lower half is the vendor.
        let device_id = pci.as_ref().map(|pci| (pci.pci_device_id >> 16) as u16);
        let address = pci.and_then(|pci| {
            Some(PciAddress {
                bus: pci.bus.try_into().ok()?,
                device: pci.device.try_into().ok()?,
                function: 0,
            })
        });
        let fans = count_fans(&device);
        Some(Self { nvml, name, address, device_id, fans })
    }

    fn read(&self) -> NvmlValues {
        self.nvml
            .device_by_index(0)
            .map(|device| read_device(&device, self.fans))
            .unwrap_or_default()
    }
}

/// Older drivers cannot count, there the fans are those that answer.
fn count_fans(device: &Device<'_>) -> usize {
    let answering =
        |_| (0..MAX_FANS as u32).take_while(|fan| device.fan_speed(*fan).is_ok()).count();
    device.num_fans().map_or_else(answering, |fans| fans as usize).min(MAX_FANS)
}

/// Whether the card can answer at all. Other errors can pass, for example a card that sleeps.
fn possible<T>(answer: Result<T, NvmlError>) -> bool {
    !matches!(
        answer,
        Err(NvmlError::NotSupported
            | NvmlError::FunctionNotFound
            | NvmlError::FailedToLoadSymbol(_))
    )
}

fn nvml_delivers(device: &Device<'_>, value: Value) -> bool {
    match value {
        Value::Temperature => possible(device.temperature(TemperatureSensor::Gpu)),
        Value::Power => read_power(device).is_some() || possible(device.power_usage()),
        Value::PowerLimit => possible(device.enforced_power_limit()),
        Value::Clock => possible(device.clock_info(Clock::Graphics)),
        Value::MemoryClock => possible(device.clock_info(Clock::Memory)),
        Value::Vram | Value::VramLimit => possible(device.memory_info()),
        Value::FanSpeed(fan) => possible(device.fan_speed(fan as u32)),
        Value::FanRpm(fan) => possible(device.fan_speed_rpm(fan as u32)),
        Value::LimitedByTemperature | Value::LimitedByPower => {
            possible(device.current_throttle_reasons())
        }
        _ => false,
    }
}

/// Milliwatts. The momentary power is closest to what Afterburner shows. `power_usage` is a
/// one second average that trails load changes, so only cards without the field use it.
fn read_power(device: &Device<'_>) -> Option<u32> {
    let mut fields =
        device.field_values_for(&[FieldId(NVML_FI_DEV_POWER_INSTANT)]).unwrap_or_default();
    match fields.pop() {
        Some(Ok(FieldValueSample { value: Ok(SampleValue::U32(milliwatts)), .. })) => {
            Some(milliwatts)
        }
        _ => device.power_usage().ok(),
    }
}

fn read_device(device: &Device<'_>, fans: usize) -> NvmlValues {
    let watts = |milliwatts: u32| milliwatts as f32 / 1000.0;
    let mebibytes = |bytes: u64| (bytes as f64 / 1_048_576.0) as f32;
    let memory = device.memory_info().ok();
    let limits = device.current_throttle_reasons().ok();
    let per_fan = |read: &dyn Fn(u32) -> Result<u32, NvmlError>| {
        std::array::from_fn(|fan| {
            (fan < fans).then(|| read(fan as u32).ok()).flatten().map(|value| value as f32)
        })
    };
    NvmlValues {
        temperature: device
            .temperature(TemperatureSensor::Gpu)
            .ok()
            .and_then(|t| plausible_temperature(t as f32)),
        power: read_power(device).map(watts),
        power_limit: device.enforced_power_limit().ok().map(watts),
        clock: device.clock_info(Clock::Graphics).ok().map(|mhz| mhz as f32),
        memory_clock: device.clock_info(Clock::Memory).ok().map(|mhz| mhz as f32),
        // NVML counts memory held by the driver separately. Afterburner includes it, and only
        // then does the value reach the limit when the memory is full.
        vram: memory.as_ref().map(|m| mebibytes(m.used + m.reserved)),
        vram_total: memory.as_ref().map(|m| mebibytes(m.total)),
        fan_speeds: per_fan(&|fan| device.fan_speed(fan)),
        fan_rpms: per_fan(&|fan| device.fan_speed_rpm(fan)),
        limited_by_temperature: limits.map(|l| {
            l.intersects(
                ThrottleReasons::SW_THERMAL_SLOWDOWN | ThrottleReasons::HW_THERMAL_SLOWDOWN,
            )
        }),
        limited_by_power: limits.map(|l| {
            l.intersects(ThrottleReasons::SW_POWER_CAP | ThrottleReasons::HW_POWER_BRAKE_SLOWDOWN)
        }),
    }
}

#[derive(Debug, Default, PartialEq)]
struct NvapiValues {
    /// GPU, frame buffer, video engine, bus.
    loads: [Option<f32>; 4],
    voltage: Option<f32>,
    limited_by_temperature: Option<bool>,
    limited_by_power: Option<bool>,
    limited_by_voltage: Option<bool>,
    idle: Option<bool>,
}

/// `NvPhysicalGpuHandle`, an opaque pointer that only the driver interprets.
type GpuHandle = usize;
type QueryInterfaceFn = unsafe extern "C" fn(u32) -> *const c_void;
type InitializeFn = unsafe extern "C" fn() -> i32;
type EnumGpusFn = unsafe extern "C" fn(*mut GpuHandle, *mut u32) -> i32;
type BusIdFn = unsafe extern "C" fn(GpuHandle, *mut u32) -> i32;
type StatusFn = unsafe extern "C" fn(GpuHandle, *mut c_void) -> i32;

/// Function numbers. The first four are public in `nvapi_interface.h` of the NVAPI SDK, the
/// last two are undocumented and listed in `sys/src/nvid.rs` of the crate `nvapi-rs`.
const INITIALIZE: u32 = 0x0150_E828;
const ENUM_PHYSICAL_GPUS: u32 = 0xE5AC_921F;
const GET_BUS_ID: u32 = 0x1BE0_B8E5;
const GET_DYNAMIC_PSTATES_INFO_EX: u32 = 0x60DE_D2ED;
const CLIENT_VOLT_RAILS_GET_STATUS: u32 = 0x465F_9BCF;
const PERF_POLICIES_GET_STATUS: u32 = 0x3D35_8A0C;

/// Structure sizes in 32-bit words, all version 1.
///
/// `NV_GPU_DYNAMIC_PSTATES_INFO_EX` (`nvapi.h`): version, flags, 8 pairs of present bit and
/// percentage.
const LOAD_WORDS: usize = 2 + 8 * 2;
/// `NV_GPU_CLIENT_VOLT_RAILS_STATUS_V1` (`nvapi-rs`, `gpu/power.rs`): version, flags,
/// 8 unused, microvolts, 8 unknown.
const VOLTAGE_WORDS: usize = 2 + 8 + 1 + 8;
/// `NV_GPU_PERF_STATUS_V1` (same file): 0x550 bytes, active limits at byte 16.
const LIMIT_WORDS: usize = 0x550 / 4;

struct Nvapi {
    gpu: GpuHandle,
    loads: Option<StatusFn>,
    voltage: Option<StatusFn>,
    limits: Option<StatusFn>,
}

impl Nvapi {
    /// Selects the card on the given PCI bus, so that all sources describe the same one.
    fn open(bus: u8) -> Option<Self> {
        unsafe {
            let module = load_system_library("nvapi64.dll")?;
            let query = GetProcAddress(module, PCSTR(c"nvapi_QueryInterface".as_ptr().cast()))?;
            let query = std::mem::transmute::<unsafe extern "system" fn() -> isize, QueryInterfaceFn>(
                query,
            );
            // An unknown number gives a null pointer, which is `None` for a function pointer.
            let initialize =
                std::mem::transmute::<*const c_void, Option<InitializeFn>>(query(INITIALIZE))?;
            let enumerate = std::mem::transmute::<*const c_void, Option<EnumGpusFn>>(query(
                ENUM_PHYSICAL_GPUS,
            ))?;
            let bus_id = std::mem::transmute::<*const c_void, Option<BusIdFn>>(query(GET_BUS_ID))?;
            let status = |id| std::mem::transmute::<*const c_void, Option<StatusFn>>(query(id));

            if initialize() != 0 {
                return None;
            }
            // NVAPI_MAX_PHYSICAL_GPUS is 64.
            let mut gpus: [GpuHandle; 64] = [0; 64];
            let mut count = 0;
            if enumerate(gpus.as_mut_ptr(), &mut count) != 0 {
                return None;
            }
            let gpu = gpus.iter().take(count as usize).copied().find(|gpu| {
                let mut found = 0;
                bus_id(*gpu, &mut found) == 0 && found == u32::from(bus)
            })?;
            Some(Self {
                gpu,
                loads: status(GET_DYNAMIC_PSTATES_INFO_EX),
                voltage: status(CLIENT_VOLT_RAILS_GET_STATUS),
                limits: status(PERF_POLICIES_GET_STATUS),
            })
        }
    }

    fn read(&self) -> NvapiValues {
        let limits = self.status(self.limits).as_ref().map(parse_limits).unwrap_or_default();
        NvapiValues {
            loads: self.status(self.loads).as_ref().map(parse_loads).unwrap_or_default(),
            voltage: self.status(self.voltage).ok().as_ref().and_then(parse_voltage),
            ..limits
        }
    }

    fn delivers(&self, value: Value) -> bool {
        let load = |domain: usize| match self.status::<LOAD_WORDS>(self.loads) {
            Ok(words) => has_load(&words, domain),
            Err(error) => !is_permanent(error),
        };
        match value {
            Value::Load => load(0),
            Value::MemoryControllerLoad => load(1),
            Value::VideoLoad => load(2),
            Value::BusLoad => load(3),
            Value::Voltage => !self.status::<VOLTAGE_WORDS>(self.voltage).is_err_and(is_permanent),
            Value::LimitedByTemperature
            | Value::LimitedByPower
            | Value::LimitedByVoltage
            | Value::Idle => !self.status::<LIMIT_WORDS>(self.limits).is_err_and(is_permanent),
            _ => false,
        }
    }

    fn status<const WORDS: usize>(&self, function: Option<StatusFn>) -> Result<[u32; WORDS], i32> {
        let function = function.ok_or(NO_IMPLEMENTATION)?;
        call_status(|buffer| unsafe { function(self.gpu, buffer) })
    }
}

/// From `nvapi_lite_common.h` of the NVAPI SDK.
const ERROR: i32 = -1;
const NO_IMPLEMENTATION: i32 = -3;
const INCOMPATIBLE_STRUCT_VERSION: i32 = -9;
const NOT_SUPPORTED: i32 = -104;

/// Errors that stay as long as card and driver are the same.
fn is_permanent(error: i32) -> bool {
    matches!(error, NO_IMPLEMENTATION | INCOMPATIBLE_STRUCT_VERSION | NOT_SUPPORTED)
}

/// Zeroed structure followed by spare room. The driver rejects an unknown version, and should
/// it write more than the version promises, the excess lands in the spare room.
#[repr(C, align(8))]
struct StatusBuffer<const WORDS: usize> {
    words: [u32; WORDS],
    spare: [u32; 1024],
}

/// The version word contains the size of the structure, so both always come from `WORDS`.
fn call_status<const WORDS: usize>(
    function: impl FnOnce(*mut c_void) -> i32,
) -> Result<[u32; WORDS], i32> {
    let version = (WORDS * 4) as u32 | 1 << 16;
    let mut buffer = StatusBuffer { words: [0; WORDS], spare: [0; 1024] };
    buffer.words[0] = version;
    let result = function((&raw mut buffer).cast());
    let intact = buffer.words[0] == version && buffer.spare.iter().all(|word| *word == 0);
    match result {
        0 if intact => Ok(buffer.words),
        0 => Err(ERROR),
        error => Err(error),
    }
}

fn has_load(words: &[u32; LOAD_WORDS], domain: usize) -> bool {
    words[2 + domain * 2] & 1 == 1
}

fn parse_loads(words: &[u32; LOAD_WORDS]) -> [Option<f32>; 4] {
    [0, 1, 2, 3].map(|domain| {
        let percent = words[3 + domain * 2];
        (has_load(words, domain) && percent <= 100).then_some(percent as f32)
    })
}

fn parse_voltage(words: &[u32; VOLTAGE_WORDS]) -> Option<f32> {
    let microvolts = words[10];
    (1..2_000_000).contains(&microvolts).then(|| microvolts as f32 / 1e6)
}

/// Bits: 1 power, 2 temperature, 4 reliability voltage, 8 operating voltage, 16 no load.
fn parse_limits(words: &[u32; LIMIT_WORDS]) -> NvapiValues {
    let active = |mask: u32| Some(words[4] & mask != 0);
    NvapiValues {
        limited_by_power: active(1),
        limited_by_temperature: active(2),
        limited_by_voltage: active(4 | 8),
        idle: active(16),
        ..NvapiValues::default()
    }
}

#[derive(Debug, Default)]
struct ThermalValues {
    hotspot: Option<f32>,
    memory: Option<f32>,
}

/// `None` if the driver refuses both queries. A busy hardware lock only costs this sample.
fn read_thermal(thermal: &NvidiaThermal, gpu: PciAddress) -> Option<ThermalValues> {
    let channels = thermal.read_channels(gpu);
    let memory = thermal.read_memory(gpu);
    if let (Err(Error::Driver(_)), Err(Error::Driver(_))) = (&channels, &memory) {
        return None;
    }
    Some(ThermalValues {
        hotspot: channels.ok().and_then(|raw| parse_hotspot(raw[0])),
        memory: memory.ok().and_then(|chips| hottest(&chips)),
    })
}

/// Bit 30 marks a valid sample, the lower 16 bits are 1/256 degrees Celsius.
fn parse_hotspot(raw: u32) -> Option<f32> {
    (raw & 1 << 30 != 0).then(|| (raw & 0xFFFF) as f32 / 256.0).and_then(plausible_temperature)
}

fn hottest(chips: &[Option<i32>]) -> Option<f32> {
    chips.iter().flatten().filter_map(|t| plausible_temperature(*t as f32)).reduce(f32::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers from the lines `prefix ... Ok([...])` of a recording.
    fn recorded(file: &str, prefix: &str) -> Vec<Vec<String>> {
        file.lines()
            .filter_map(|line| line.strip_prefix(prefix)?.strip_prefix(" Ok([")?.strip_suffix("])"))
            .map(|list| list.split(", ").map(str::to_owned).collect())
            .collect()
    }

    const RECORDINGS: [&str; 2] = [
        include_str!("../../../fixtures/registers.txt"),
        include_str!("../../../fixtures/registers_later.txt"),
    ];

    #[test]
    fn hotspot_matches_the_recording() {
        let hotspots = RECORDINGS.map(|file| {
            recorded(file, "gpu channels")
                .iter()
                .map(|raw| parse_hotspot(u32::from_str_radix(&raw[0], 16).unwrap()).unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(hotspots[0].len(), 10);
        // 0x46D8 / 256 and 0x49C8 / 256.
        assert_eq!((hotspots[0][0], hotspots[1][0]), (70.84375, 73.78125));
        // Afterburner showed at most 63 degrees on the main sensor during the first recording.
        assert!(hotspots.iter().flatten().all(|t| (65.0..80.0).contains(t)));
    }

    #[test]
    fn memory_temperature_is_the_hottest_chip() {
        let hottest_chips = RECORDINGS.map(|file| {
            recorded(file, "gpu memory")
                .iter()
                .map(|chips| {
                    let chips: Vec<Option<i32>> = chips
                        .iter()
                        .map(|c| Some(c.strip_prefix("Some(")?.strip_suffix(")")?.parse().unwrap()))
                        .collect();
                    hottest(&chips).unwrap()
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(hottest_chips[0], [74.0, 74.0, 74.0, 74.0, 74.0, 68.0, 72.0, 72.0, 74.0, 74.0]);
        assert_eq!(hottest_chips[1][0], 76.0);
    }

    #[test]
    fn invalid_temperatures_give_no_value() {
        assert_eq!(parse_hotspot(0x0000_46D8), None);
        assert_eq!(parse_hotspot(0x4000_0000), None);
        assert_eq!(parse_hotspot(0x4000_FFFF), None);
        assert_eq!(parse_hotspot(0xBADF_1100), None);
        assert_eq!(hottest(&[None, Some(0), Some(255)]), None);
    }

    #[test]
    fn loads_need_the_present_bit() {
        let mut words = [0; LOAD_WORDS];
        words[2..10].copy_from_slice(&[1, 90, 1, 77, 0, 5, 1, 101]);
        assert_eq!(parse_loads(&words), [Some(90.0), Some(77.0), None, None]);
    }

    #[test]
    fn voltage_and_limits_are_at_their_offsets() {
        let mut words = [0; VOLTAGE_WORDS];
        assert_eq!(parse_voltage(&words), None);
        words[10] = 1_035_000;
        assert_eq!(parse_voltage(&words), Some(1.035));

        let mut words = [0; LIMIT_WORDS];
        words[4] = 4 | 1;
        let limits = parse_limits(&words);
        assert_eq!(limits.limited_by_power, Some(true));
        assert_eq!(limits.limited_by_voltage, Some(true));
        assert_eq!(limits.limited_by_temperature, Some(false));
        assert_eq!(limits.idle, Some(false));
    }

    #[test]
    fn structure_versions_match_the_published_sizes() {
        fn version<const WORDS: usize>() -> u32 {
            let mut version = 0;
            let answer = call_status::<WORDS>(|buffer| {
                version = unsafe { buffer.cast::<u32>().read() };
                0
            });
            assert!(answer.is_ok());
            version
        }
        assert_eq!(version::<LOAD_WORDS>(), 0x1_0048);
        assert_eq!(version::<VOLTAGE_WORDS>(), 0x1_004C);
        assert_eq!(version::<LIMIT_WORDS>(), 0x1_0550);
    }

    #[test]
    fn rejected_or_oversized_answers_give_no_value() {
        let write = |index: usize, result: i32| {
            call_status::<4>(|buffer| unsafe {
                buffer.cast::<u32>().add(index).write(7);
                result
            })
        };
        assert_eq!(write(1, 0).map(|words| words[1]), Ok(7));
        // NVAPI_INCOMPATIBLE_STRUCT_VERSION
        assert_eq!(write(1, -9), Err(INCOMPATIBLE_STRUCT_VERSION));
        assert_eq!(write(0, 0), Err(ERROR));
        assert_eq!(write(4, 0), Err(ERROR));
    }

    #[test]
    fn one_source_is_enough_for_a_limit() {
        assert_eq!(either(None, None), None);
        assert_eq!(either(Some(false), None), Some(0.0));
        assert_eq!(either(Some(false), Some(true)), Some(1.0));
    }

    #[test]
    fn missing_sources_give_no_value() {
        assert!(Value::all(MAX_FANS + 1).all(|value| Reading::default().get(value).is_none()));
    }

    #[test]
    fn thermal_registers_depend_on_the_chip() {
        let thermal = |id| (has_hotspot_registers(id), has_memory_registers(id));
        // RTX 5090, 5080, 5070, 5060 Ti and 5060 Laptop.
        for id in [0x2B85, 0x2C02, 0x2F04, 0x2D04, 0x2D19] {
            assert_eq!(thermal(id), (true, true), "{id:#x}");
        }
        // RTX 3090, 3060 Ti, 3050 Laptop, 4090, 4070 and 4060.
        for id in [0x2204, 0x2486, 0x25A2, 0x2684, 0x2786, 0x2882] {
            assert_eq!(thermal(id), (false, true), "{id:#x}");
        }
        // GTX 1080, RTX 2080, GTX 1660 Ti, H100, B200 and a chip between the GB203 ids.
        for id in [0x1B80, 0x1E87, 0x2182, 0x2330, 0x2901, 0x2C2C] {
            assert_eq!(thermal(id), (false, false), "{id:#x}");
        }
    }

    #[test]
    fn card_without_driver_has_the_usual_scope() {
        assert_eq!(expected(0x2D04), Value::all(2).collect::<Vec<_>>());
        let gtx_1080 = expected(0x1B80);
        assert_eq!(gtx_1080.len(), 20);
        assert!(!gtx_1080.contains(&Value::Hotspot));
    }

    #[test]
    fn only_permanent_errors_remove_a_channel() {
        assert!(possible(Ok(1)));
        assert!(possible::<u32>(Err(NvmlError::GpuLost)));
        assert!(!possible::<u32>(Err(NvmlError::NotSupported)));
        assert!(is_permanent(NOT_SUPPORTED));
        // NVAPI_GPU_NOT_POWERED
        assert!(!is_permanent(-220));
    }
}
