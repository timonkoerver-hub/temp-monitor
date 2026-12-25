//! AMD cards through the AMD Display Library (ADL), part of the graphics driver.
//!
//! Structures, sensor numbers and function signatures come from the headers of ADL SDK 18.0,
//! <https://github.com/GPUOpen-LibrariesAndSDKs/display-library>. Only functions that read
//! are loaded. Nothing here has run on a real card yet, the tests use a made-up library.

use std::ffi::{CStr, c_void};
use std::ptr;
use std::time::Instant;

use windows::Win32::System::Com::CoTaskMemAlloc;
use windows::Win32::System::LibraryLoader::GetProcAddress;
use windows::core::PCSTR;

use super::installed::AMD;
use super::{Source, Value, load_system_library, plausible_temperature};

const ADL_OK: i32 = 0;
const ADL_ERR_NOT_SUPPORTED: i32 = -8;
const ADL_MAX_ADAPTERS: i32 = 250;
const ADL_MAX_PATH: usize = 256;
const ADL_PMLOG_MAX_SENSORS: usize = 256;
const ADL_ASIC_INTEGRATED: i32 = 1 << 1;
const ADL_ASIC_FUSION: i32 = 1 << 5;
/// Cards since Radeon VII and RX 5000. `ADL2_New_QueryPMLogData_Get` belongs to it.
const OVERDRIVE_8: i32 = 8;

type Text = [u8; ADL_MAX_PATH];

/// `AdapterInfo`, Windows variant.
#[repr(C)]
struct AdapterInfo {
    size: i32,
    index: i32,
    udid: Text,
    bus: i32,
    device: i32,
    function: i32,
    vendor: i32,
    name: Text,
    display_name: Text,
    present: i32,
    exists: i32,
    driver_path: Text,
    driver_path_ext: Text,
    pnp_string: Text,
    os_display_index: i32,
}

/// `ADLMemoryInfoX4`. `ADLMemoryInfo2` is the same without the last three fields.
#[repr(C)]
struct MemoryInfo {
    /// Bytes. On a processor with graphics the part of the RAM that is reserved for it.
    size: i64,
    kind: Text,
    bandwidth: i64,
    hyper_memory_size: i64,
    invisible_size: i64,
    visible_size: i64,
    vendor_revision: i64,
    bandwidth_x2: i64,
    bit_rate_x2: i64,
}

/// `ADLSingleSensorData`
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct SensorData {
    supported: i32,
    value: i32,
}

/// `ADLPMLogDataOutput`
#[repr(C)]
#[derive(Debug)]
struct SensorLog {
    size: i32,
    sensors: [SensorData; ADL_PMLOG_MAX_SENSORS],
}

/// Indices from the enum `ADL_PMLOG_SENSORS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sensor {
    GfxClock = 1,
    MemoryClock = 2,
    EdgeTemperature = 8,
    MemoryTemperature = 9,
    FanRpm = 14,
    FanPercentage = 15,
    GfxActivity = 19,
    MemoryActivity = 20,
    /// Millivolts.
    GfxVoltage = 21,
    AsicPower = 23,
    HotspotTemperature = 27,
    GfxTemperature = 28,
    BoardPower = 73,
}

impl SensorLog {
    fn is_supported(&self, sensor: Sensor) -> bool {
        self.sensors[sensor as usize].supported != 0
    }

    /// `None` if the card lacks the sensor or the value cannot be true. Standing still is a
    /// valid state of fans and load, while clock, voltage and power of a running card are
    /// never 0.
    fn value(&self, sensor: Sensor) -> Option<f32> {
        if !self.is_supported(sensor) {
            return None;
        }
        let value = self.sensors[sensor as usize].value;
        let within =
            |range: std::ops::RangeInclusive<i32>| range.contains(&value).then_some(value as f32);
        match sensor {
            Sensor::GfxClock | Sensor::MemoryClock => within(1..=10_000),
            Sensor::EdgeTemperature
            | Sensor::MemoryTemperature
            | Sensor::HotspotTemperature
            | Sensor::GfxTemperature => plausible_temperature(value as f32),
            Sensor::FanRpm => within(0..=10_000),
            Sensor::FanPercentage | Sensor::GfxActivity | Sensor::MemoryActivity => within(0..=100),
            Sensor::GfxVoltage => within(1..=2_000).map(|millivolts| millivolts / 1000.0),
            Sensor::AsicPower | Sensor::BoardPower => within(1..=2_000),
        }
    }
}

/// `ADL_CONTEXT_HANDLE`
type Context = *mut c_void;
type Allocate = unsafe extern "system" fn(i32) -> *mut c_void;
type NumberFn = unsafe extern "C" fn(Context, i32, *mut i32) -> i32;
type MemoryInfoFn = unsafe extern "C" fn(Context, i32, *mut MemoryInfo) -> i32;

/// The callback is `__stdcall`, the functions have the default convention of C. On 64-bit
/// Windows both are the same.
#[derive(Clone, Copy)]
struct Functions {
    create: unsafe extern "C" fn(Allocate, i32, *mut Context) -> i32,
    destroy: unsafe extern "C" fn(Context) -> i32,
    adapter_count: unsafe extern "C" fn(Context, *mut i32) -> i32,
    adapter_info: unsafe extern "C" fn(Context, *mut AdapterInfo, i32) -> i32,
    /// Type bits, then a mask of the valid ones.
    asic_type: Option<unsafe extern "C" fn(Context, i32, *mut i32, *mut i32) -> i32>,
    /// Supported, enabled, version.
    overdrive: Option<unsafe extern "C" fn(Context, i32, *mut i32, *mut i32, *mut i32) -> i32>,
    memory_info: Option<MemoryInfoFn>,
    /// Megabytes.
    memory_usage: Option<NumberFn>,
    sensors: Option<unsafe extern "C" fn(Context, i32, *mut SensorLog) -> i32>,
}

impl Functions {
    /// `None` without an AMD driver.
    fn load() -> Option<Self> {
        let module = load_system_library("atiadlxx.dll")?;
        type Symbol = unsafe extern "system" fn() -> isize;
        let symbol = |name: &CStr| unsafe { GetProcAddress(module, PCSTR(name.as_ptr().cast())) };
        // The target types are those of the fields, which follow the SDK.
        macro_rules! function {
            ($name:literal) => {
                symbol($name).map(|f| unsafe { std::mem::transmute::<Symbol, _>(f) })
            };
        }
        Some(Self {
            create: function!(c"ADL2_Main_Control_Create")?,
            destroy: function!(c"ADL2_Main_Control_Destroy")?,
            adapter_count: function!(c"ADL2_Adapter_NumberOfAdapters_Get")?,
            adapter_info: function!(c"ADL2_Adapter_AdapterInfo_Get")?,
            asic_type: function!(c"ADL2_Adapter_ASICFamilyType_Get"),
            overdrive: function!(c"ADL2_Overdrive_Caps"),
            memory_info: function!(c"ADL2_Adapter_MemoryInfoX4_Get")
                .or_else(|| function!(c"ADL2_Adapter_MemoryInfo2_Get")),
            // Counted by Windows, so the same as in the task manager. Older drivers only have
            // the second function.
            memory_usage: function!(c"ADL2_Adapter_DedicatedVRAMUsage_Get")
                .or_else(|| function!(c"ADL2_Adapter_VRAMUsage_Get")),
            sensors: function!(c"ADL2_New_QueryPMLogData_Get"),
        })
    }
}

/// ADL uses it for lists that it hands over. The functions above only fill our own buffers.
unsafe extern "system" fn allocate(size: i32) -> *mut c_void {
    unsafe { CoTaskMemAlloc(size.max(0) as usize) }
}

#[derive(Debug, Clone, PartialEq)]
struct Adapter {
    index: i32,
    name: Option<String>,
    /// Graphics part of a processor.
    integrated: bool,
    memory_bytes: Option<i64>,
}

/// The card with the most memory. A processor can reserve more RAM for its graphics than a
/// real card has, so it only wins if there is no other. ADL lists a card once per output, the
/// first entry is as good as the others.
fn select(adapters: Vec<Adapter>) -> Option<Adapter> {
    let rank = |adapter: &Adapter| (!adapter.integrated, adapter.memory_bytes);
    adapters.into_iter().reduce(|best, next| if rank(&next) > rank(&best) { next } else { best })
}

fn text(raw: &Text) -> Option<String> {
    let end = raw.iter().position(|byte| *byte == 0).unwrap_or(raw.len());
    let text = String::from_utf8_lossy(&raw[..end]).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// ADL reads the hexadecimal vendor id as a decimal number and reports 1002 (known from
/// LibreHardwareMonitor).
fn is_amd(info: &AdapterInfo) -> bool {
    info.vendor == i32::from(AMD)
        || info.vendor == 1002
        || text(&info.udid).is_some_and(|udid| udid.starts_with("PCI_VEN_1002"))
}

/// An open library with the selected card.
struct Adl {
    functions: Functions,
    context: Context,
    adapter: Adapter,
}

// ADL leaves it to the caller that calls do not overlap, and does not care about the thread.
// The only owner is the monitor, which reads with `&mut self`.
unsafe impl Send for Adl {}

impl Drop for Adl {
    fn drop(&mut self) {
        unsafe { (self.functions.destroy)(self.context) };
    }
}

impl Adl {
    fn open() -> Option<Self> {
        Self::start(Functions::load()?)
    }

    fn start(functions: Functions) -> Option<Self> {
        let mut context = ptr::null_mut();
        // 1: only adapters that are present and enabled.
        if unsafe { (functions.create)(allocate, 1, &mut context) } != ADL_OK {
            return None;
        }
        // Exists before the search, so that every way out destroys the context.
        let mut adl = Self {
            functions,
            context,
            adapter: Adapter { index: -1, name: None, integrated: false, memory_bytes: None },
        };
        adl.adapter = select(adl.adapters())?;
        Some(adl)
    }

    fn adapters(&self) -> Vec<Adapter> {
        let mut count = 0;
        if unsafe { (self.functions.adapter_count)(self.context, &mut count) } != ADL_OK
            || !(1..=ADL_MAX_ADAPTERS).contains(&count)
        {
            return Vec::new();
        }
        let mut list: Vec<AdapterInfo> =
            // All fields are numbers, for which zero is valid.
            (0..count).map(|_| unsafe { std::mem::zeroed() }).collect();
        let bytes = size_of_val(list.as_slice()) as i32;
        if unsafe { (self.functions.adapter_info)(self.context, list.as_mut_ptr(), bytes) }
            != ADL_OK
        {
            return Vec::new();
        }
        list.iter()
            .filter(|info| is_amd(info))
            .map(|info| Adapter {
                index: info.index,
                name: text(&info.name),
                integrated: self.is_integrated(info.index),
                memory_bytes: self.memory_bytes(info.index),
            })
            .collect()
    }

    fn is_integrated(&self, index: i32) -> bool {
        let (mut types, mut valid) = (0, 0);
        self.functions.asic_type.is_some_and(|read| unsafe {
            read(self.context, index, &mut types, &mut valid) == ADL_OK
        }) && types & valid & (ADL_ASIC_INTEGRATED | ADL_ASIC_FUSION) != 0
    }

    fn memory_bytes(&self, index: i32) -> Option<i64> {
        // All fields are numbers, for which zero is valid.
        let mut info: MemoryInfo = unsafe { std::mem::zeroed() };
        let result = unsafe { (self.functions.memory_info?)(self.context, index, &mut info) };
        (result == ADL_OK && info.size > 0).then_some(info.size)
    }

    fn has_overdrive_8(&self) -> bool {
        let (mut supported, mut enabled, mut version) = (0, 0, 0);
        self.functions.overdrive.is_some_and(|read| unsafe {
            read(self.context, self.adapter.index, &mut supported, &mut enabled, &mut version)
                == ADL_OK
        }) && version >= OVERDRIVE_8
    }

    /// Megabytes, or the error code.
    fn memory_usage(&self) -> Result<f32, i32> {
        let read = self.functions.memory_usage.ok_or(ADL_ERR_NOT_SUPPORTED)?;
        let mut megabytes = -1;
        match unsafe { read(self.context, self.adapter.index, &mut megabytes) } {
            ADL_OK if megabytes >= 0 => Ok(megabytes as f32),
            ADL_OK => Err(-1),
            error => Err(error),
        }
    }

    fn sensors(&self) -> Option<SensorLog> {
        let mut log = SensorLog {
            size: 0,
            sensors: [SensorData { supported: 0, value: 0 }; ADL_PMLOG_MAX_SENSORS],
        };
        let result =
            unsafe { (self.functions.sensors?)(self.context, self.adapter.index, &mut log) };
        (result == ADL_OK).then_some(log)
    }

    /// Without an answer the driver version tells whether the card has sensors at all. Older
    /// ones then leave only the memory.
    fn delivers(&self, value: Value, log: Option<&SensorLog>) -> bool {
        match (value, log) {
            (Value::Vram, _) => self.memory_usage() != Err(ADL_ERR_NOT_SUPPORTED),
            (Value::VramLimit, _) => self.adapter.memory_bytes.is_some(),
            (_, Some(log)) => {
                sources(value, self.adapter.integrated).iter().any(|s| log.is_supported(*s))
            }
            (_, None) => {
                self.functions.sensors.is_some()
                    && self.has_overdrive_8()
                    && expected(self.adapter.integrated).contains(&value)
            }
        }
    }
}

/// Sensors for a value, the preferred one first.
///
/// Power: the whole board, as NVML reports it, because the value counts for the power supply.
/// LibreHardwareMonitor uses that sensor for RX 7000 and later. Older cards only report the
/// ASIC, without the losses of the voltage regulators, fans and lighting, so their value is
/// too low. The ASIC power of a processor with graphics contains its cores,
/// which `cpu.ppt` already counts, so there is no value.
fn sources(value: Value, integrated: bool) -> &'static [Sensor] {
    match value {
        // Processors with graphics may lack the edge sensor.
        Value::Temperature => &[Sensor::EdgeTemperature, Sensor::GfxTemperature],
        Value::Hotspot => &[Sensor::HotspotTemperature],
        Value::MemoryTemperature => &[Sensor::MemoryTemperature],
        Value::Load => &[Sensor::GfxActivity],
        Value::MemoryControllerLoad => &[Sensor::MemoryActivity],
        Value::Power if !integrated => &[Sensor::BoardPower, Sensor::AsicPower],
        Value::Clock => &[Sensor::GfxClock],
        Value::MemoryClock => &[Sensor::MemoryClock],
        Value::Voltage => &[Sensor::GfxVoltage],
        // ADL has one value for all fans of a card.
        Value::FanSpeed(0) => &[Sensor::FanPercentage],
        Value::FanRpm(0) => &[Sensor::FanRpm],
        _ => &[],
    }
}

/// Usual scope of a card whose driver does not answer.
pub fn expected(integrated: bool) -> Vec<Value> {
    Value::all(1)
        .filter(|value| match value {
            Value::Vram | Value::VramLimit => true,
            Value::FanSpeed(_) | Value::FanRpm(_) => !integrated,
            _ => !sources(*value, integrated).is_empty(),
        })
        .collect()
}

/// Everything that one `read` collects.
#[derive(Debug, Default)]
pub struct Reading {
    log: Option<SensorLog>,
    integrated: bool,
    has_edge_temperature: bool,
    has_board_power: bool,
    vram: Option<f32>,
    vram_total: Option<f32>,
}

impl Reading {
    pub fn get(&self, value: Value) -> Option<f32> {
        match value {
            Value::Vram => return self.vram,
            Value::VramLimit => return self.vram_total,
            _ => {}
        }
        let sources = sources(value, self.integrated);
        let sensor = match value {
            Value::Temperature if !self.has_edge_temperature => sources.last(),
            Value::Power if !self.has_board_power => sources.last(),
            _ => sources.first(),
        }?;
        self.log.as_ref()?.value(*sensor)
    }
}

pub struct Amd {
    name: Option<String>,
    adl: Source<Adl>,
    /// Set by the first valid value and then kept. A sample without it gives no value instead
    /// of one from the other sensor, which measures something else.
    has_edge_temperature: bool,
    has_board_power: bool,
}

impl Amd {
    pub fn new() -> Self {
        Self { name: None, adl: Source::new(), has_edge_temperature: false, has_board_power: false }
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// What the card can report, `None` if there is none or its driver does not answer.
    pub fn supported(&mut self, now: Instant) -> Option<Vec<Value>> {
        self.supported_by(now, Adl::open)
    }

    fn supported_by(
        &mut self,
        now: Instant,
        open: impl FnOnce() -> Option<Adl>,
    ) -> Option<Vec<Value>> {
        let reading = self.read_from(now, open);
        let adl = self.adl.open.as_ref()?;
        let log = reading.log.as_ref();
        Some(Value::all(1).filter(|value| adl.delivers(*value, log)).collect())
    }

    pub fn read(&mut self, now: Instant) -> Reading {
        self.read_from(now, Adl::open)
    }

    fn read_from(&mut self, now: Instant, open: impl FnOnce() -> Option<Adl>) -> Reading {
        let Some(adl) = self.adl.get(now, open) else { return Reading::default() };
        if self.name.is_none() {
            self.name.clone_from(&adl.adapter.name);
        }
        let log = adl.sensors();
        let has = |sensor| log.as_ref().is_some_and(|log| log.value(sensor).is_some());
        self.has_edge_temperature |= has(Sensor::EdgeTemperature);
        self.has_board_power |= has(Sensor::BoardPower);
        let mebibytes = |bytes: i64| (bytes as f64 / 1_048_576.0) as f32;
        let reading = Reading {
            integrated: adl.adapter.integrated,
            has_edge_temperature: self.has_edge_temperature,
            has_board_power: self.has_board_power,
            vram: adl.memory_usage().ok(),
            vram_total: adl.adapter.memory_bytes.map(mebibytes),
            log,
        };
        if reading.log.is_none() && reading.vram.is_none() {
            self.adl.lost(now);
        }
        reading
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::mem::offset_of;
    use std::time::Duration;

    use super::*;

    #[test]
    fn structures_have_the_published_layout() {
        assert_eq!(size_of::<AdapterInfo>(), 1572);
        assert_eq!(offset_of!(AdapterInfo, bus), 264);
        assert_eq!(offset_of!(AdapterInfo, vendor), 276);
        assert_eq!(offset_of!(AdapterInfo, name), 280);
        assert_eq!(offset_of!(AdapterInfo, present), 792);
        assert_eq!(offset_of!(AdapterInfo, os_display_index), 1568);
        assert_eq!(size_of::<MemoryInfo>(), 320);
        // Size of ADLMemoryInfo2.
        assert_eq!(offset_of!(MemoryInfo, vendor_revision), 296);
        assert_eq!(size_of::<SensorLog>(), 4 + 256 * 8);
        assert_eq!(offset_of!(SensorLog, sensors), 4);
    }

    /// What the made-up library reports, one per thread and therefore per test.
    #[derive(Default)]
    struct Machine {
        cards: Vec<Card>,
        overdrive: i32,
        contexts: i32,
    }

    #[derive(Clone, Default)]
    struct Card {
        name: &'static str,
        vendor: i32,
        udid: &'static str,
        asic_type: i32,
        memory_bytes: i64,
        /// `Err` is the code that ADL returns.
        used: Option<Result<i32, i32>>,
        sensors: Option<Vec<(Sensor, i32)>>,
    }

    thread_local! {
        static MACHINE: RefCell<Machine> = RefCell::default();
    }

    fn with_card(index: i32, answer: impl FnOnce(&Card) -> i32) -> i32 {
        // ADL_ERR_INVALID_ADL_IDX. Indices are 10 apart from the position in the list.
        MACHINE.with_borrow(|m| m.cards.get((index - 10) as usize).map_or(-5, answer))
    }

    unsafe extern "C" fn create(_: Allocate, connected: i32, context: *mut Context) -> i32 {
        assert_eq!(connected, 1);
        MACHINE.with_borrow_mut(|m| m.contexts += 1);
        unsafe { context.write(ptr::dangling_mut()) };
        ADL_OK
    }

    unsafe extern "C" fn refuse(_: Allocate, _: i32, _: *mut Context) -> i32 {
        -1
    }

    unsafe extern "C" fn destroy(context: Context) -> i32 {
        assert!(!context.is_null());
        MACHINE.with_borrow_mut(|m| m.contexts -= 1);
        ADL_OK
    }

    unsafe extern "C" fn adapter_count(_: Context, count: *mut i32) -> i32 {
        unsafe { count.write(MACHINE.with_borrow(|m| m.cards.len() as i32)) };
        ADL_OK
    }

    unsafe extern "C" fn adapter_info(_: Context, out: *mut AdapterInfo, bytes: i32) -> i32 {
        MACHINE.with_borrow(|m| {
            assert_eq!(bytes as usize, m.cards.len() * size_of::<AdapterInfo>());
            for (position, card) in m.cards.iter().enumerate() {
                let info = unsafe { &mut *out.add(position) };
                info.index = position as i32 + 10;
                info.vendor = card.vendor;
                info.name[..card.name.len()].copy_from_slice(card.name.as_bytes());
                info.udid[..card.udid.len()].copy_from_slice(card.udid.as_bytes());
            }
        });
        ADL_OK
    }

    unsafe extern "C" fn asic_type(_: Context, card: i32, out: *mut i32, valid: *mut i32) -> i32 {
        with_card(card, |card| {
            unsafe {
                out.write(card.asic_type);
                valid.write(0xFF);
            }
            ADL_OK
        })
    }

    unsafe extern "C" fn overdrive(
        _: Context,
        _: i32,
        _: *mut i32,
        _: *mut i32,
        version: *mut i32,
    ) -> i32 {
        unsafe { version.write(MACHINE.with_borrow(|m| m.overdrive)) };
        ADL_OK
    }

    unsafe extern "C" fn memory_info(_: Context, card: i32, info: *mut MemoryInfo) -> i32 {
        with_card(card, |card| {
            unsafe { (*info).size = card.memory_bytes };
            ADL_OK
        })
    }

    unsafe extern "C" fn memory_usage(_: Context, card: i32, megabytes: *mut i32) -> i32 {
        with_card(card, |card| match card.used {
            Some(Ok(used)) => {
                unsafe { megabytes.write(used) };
                ADL_OK
            }
            Some(Err(error)) => error,
            None => ADL_ERR_NOT_SUPPORTED,
        })
    }

    unsafe extern "C" fn sensors(_: Context, card: i32, out: *mut SensorLog) -> i32 {
        with_card(card, |card| match &card.sensors {
            Some(sensors) => {
                unsafe { out.write(log(sensors)) };
                ADL_OK
            }
            None => -1,
        })
    }

    const LIBRARY: Functions = Functions {
        create,
        destroy,
        adapter_count,
        adapter_info,
        asic_type: Some(asic_type),
        overdrive: Some(overdrive),
        memory_info: Some(memory_info),
        memory_usage: Some(memory_usage),
        sensors: Some(sensors),
    };

    fn log(sensors: &[(Sensor, i32)]) -> SensorLog {
        let mut log = SensorLog {
            size: 0,
            sensors: [SensorData { supported: 0, value: 0 }; ADL_PMLOG_MAX_SENSORS],
        };
        for (sensor, value) in sensors {
            log.sensors[*sensor as usize] = SensorData { supported: 1, value: *value };
        }
        log
    }

    fn install(cards: Vec<Card>) {
        MACHINE.set(Machine { cards, overdrive: 8, contexts: 0 });
    }

    fn update(change: impl FnOnce(&mut Card)) {
        MACHINE.with_borrow_mut(|m| change(&mut m.cards[0]));
    }

    const GIB: i64 = 1 << 30;

    fn rx_7800_xt() -> Card {
        Card {
            name: "AMD Radeon RX 7800 XT",
            vendor: 1002,
            udid: "PCI_VEN_1002&DEV_747E&SUBSYS_0",
            asic_type: 1,
            memory_bytes: 16 * GIB,
            used: Some(Ok(1234)),
            sensors: Some(vec![
                (Sensor::GfxClock, 2430),
                (Sensor::MemoryClock, 2425),
                (Sensor::EdgeTemperature, 55),
                (Sensor::MemoryTemperature, 78),
                (Sensor::FanRpm, 0),
                (Sensor::FanPercentage, 0),
                (Sensor::GfxActivity, 97),
                (Sensor::MemoryActivity, 41),
                (Sensor::GfxVoltage, 893),
                (Sensor::AsicPower, 212),
                (Sensor::HotspotTemperature, 71),
                (Sensor::BoardPower, 260),
            ]),
        }
    }

    fn processor_graphics() -> Card {
        Card {
            name: "AMD Radeon(TM) Graphics",
            vendor: 0x1002,
            asic_type: ADL_ASIC_FUSION,
            // Reserved by the firmware, more than the real card has.
            memory_bytes: 32 * GIB,
            used: Some(Ok(300)),
            sensors: Some(vec![
                (Sensor::GfxClock, 400),
                (Sensor::GfxTemperature, 48),
                (Sensor::GfxActivity, 3),
                (Sensor::AsicPower, 35),
            ]),
            ..Card::default()
        }
    }

    fn open() -> Option<Adl> {
        Adl::start(LIBRARY)
    }

    fn ids(values: &[Value]) -> Vec<String> {
        values.iter().map(|value| value.channel().id).collect()
    }

    #[test]
    fn real_card_wins_and_reports_the_whole_board() {
        install(vec![processor_graphics(), rx_7800_xt(), rx_7800_xt()]);
        let mut amd = Amd::new();
        let now = Instant::now();
        let values = amd.supported_by(now, open).unwrap();
        assert_eq!(amd.name(), Some("AMD Radeon RX 7800 XT"));
        assert_eq!(amd.adl.open.as_ref().unwrap().adapter.index, 11);
        assert_eq!(values, expected(false));
        assert_eq!(
            ids(&values),
            [
                "gpu.temp",
                "gpu.hotspot",
                "gpu.memory.temp",
                "gpu.load",
                "gpu.fb.load",
                "gpu.power",
                "gpu.clock",
                "gpu.memory.clock",
                "gpu.voltage",
                "gpu.vram",
                "gpu.vram.limit",
                "gpu.fan.1.speed",
                "gpu.fan.1.rpm",
            ]
        );
        let reading = amd.read_from(now, || None);
        let numbers: Vec<f32> = values.iter().map(|value| reading.get(*value).unwrap()).collect();
        assert_eq!(
            numbers,
            [55.0, 71.0, 78.0, 97.0, 41.0, 260.0, 2430.0, 2425.0, 0.893, 1234.0, 16384.0, 0.0, 0.0]
        );
        drop(amd);
        assert_eq!(MACHINE.with_borrow(|m| m.contexts), 0);
    }

    #[test]
    fn most_memory_wins_among_real_cards() {
        let adapter = |index, integrated, gib: Option<i64>| Adapter {
            index,
            name: None,
            integrated,
            memory_bytes: gib.map(|gib| gib * GIB),
        };
        let selected = |list: Vec<Adapter>| select(list).map(|adapter| adapter.index);
        assert_eq!(selected(vec![]), None);
        assert_eq!(
            selected(vec![adapter(0, false, Some(8)), adapter(1, false, Some(16))]),
            Some(1)
        );
        assert_eq!(selected(vec![adapter(0, false, Some(8)), adapter(1, false, Some(8))]), Some(0));
        assert_eq!(selected(vec![adapter(0, true, Some(32)), adapter(1, false, None)]), Some(1));
        assert_eq!(selected(vec![adapter(0, true, None)]), Some(0));
    }

    #[test]
    fn processor_graphics_alone_has_no_power_and_no_fan() {
        install(vec![processor_graphics()]);
        let mut amd = Amd::new();
        let values = amd.supported_by(Instant::now(), open).unwrap();
        assert_eq!(
            ids(&values),
            ["gpu.temp", "gpu.load", "gpu.clock", "gpu.vram", "gpu.vram.limit"]
        );
        let reading = amd.read_from(Instant::now(), || None);
        assert_eq!(reading.get(Value::Temperature), Some(48.0));
        assert_eq!(reading.get(Value::Power), None);
    }

    #[test]
    fn older_card_falls_back_to_the_asic_power() {
        let mut card = rx_7800_xt();
        card.sensors = Some(vec![(Sensor::AsicPower, 180), (Sensor::BoardPower, 0)]);
        install(vec![card]);
        let mut amd = Amd::new();
        assert_eq!(amd.read_from(Instant::now(), open).get(Value::Power), Some(180.0));
        // Once the board has answered, a gap is not filled with the lower ASIC value.
        update(|card| {
            card.sensors = Some(vec![(Sensor::AsicPower, 180), (Sensor::BoardPower, 230)])
        });
        assert_eq!(amd.read_from(Instant::now(), || None).get(Value::Power), Some(230.0));
        update(|card| card.sensors = Some(vec![(Sensor::AsicPower, 180), (Sensor::BoardPower, 0)]));
        assert_eq!(amd.read_from(Instant::now(), || None).get(Value::Power), None);
    }

    #[test]
    fn card_without_sensor_log_keeps_its_memory() {
        let mut card = rx_7800_xt();
        card.sensors = None;
        install(vec![card]);
        // The driver supports the log, so the failure is temporary.
        assert_eq!(Amd::new().supported_by(Instant::now(), open).unwrap(), expected(false));
        MACHINE.with_borrow_mut(|m| m.overdrive = 7);
        let values = Amd::new().supported_by(Instant::now(), open).unwrap();
        assert_eq!(values, [Value::Vram, Value::VramLimit]);
    }

    #[test]
    fn implausible_values_give_no_value() {
        let value = |sensor, raw| log(&[(sensor, raw)]).value(sensor);
        assert_eq!(value(Sensor::EdgeTemperature, 0), None);
        assert_eq!(value(Sensor::HotspotTemperature, 255), None);
        assert_eq!(value(Sensor::GfxClock, 0), None);
        assert_eq!(value(Sensor::GfxActivity, 65_535), None);
        assert_eq!(value(Sensor::GfxActivity, 0), Some(0.0));
        assert_eq!(value(Sensor::GfxVoltage, -1), None);
        assert_eq!(value(Sensor::FanRpm, 65_535), None);
        assert_eq!(value(Sensor::BoardPower, 0), None);
        assert_eq!(log(&[]).value(Sensor::GfxActivity), None);

        let mut card = rx_7800_xt();
        card.used = Some(Ok(-1));
        card.memory_bytes = 0;
        install(vec![card]);
        let mut amd = Amd::new();
        let reading = amd.read_from(Instant::now(), open);
        assert_eq!((reading.get(Value::Vram), reading.get(Value::VramLimit)), (None, None));
    }

    #[test]
    fn library_without_amd_card_is_closed_again() {
        let nvidia = Card { vendor: 0x10DE, ..rx_7800_xt() };
        install(vec![Card { udid: "PCI_VEN_10DE&DEV_2D04", ..nvidia }]);
        assert!(open().is_none());
        install(vec![]);
        assert!(open().is_none());
        assert_eq!(MACHINE.with_borrow(|m| m.contexts), 0);
        assert!(Adl::start(Functions { create: refuse, ..LIBRARY }).is_none());
        assert_eq!(MACHINE.with_borrow(|m| m.contexts), 0);
    }

    #[test]
    fn missing_driver_is_no_card_and_can_come_later() {
        install(vec![rx_7800_xt()]);
        let mut amd = Amd::new();
        let start = Instant::now();
        assert_eq!(amd.supported_by(start, || None), None);
        assert_eq!(amd.name(), None);
        assert_eq!(amd.read_from(start, open).get(Value::Load), None);
        let later = start + Duration::from_secs(30);
        assert_eq!(amd.read_from(later, open).get(Value::Load), Some(97.0));
        assert_eq!(amd.name(), Some("AMD Radeon RX 7800 XT"));
        // Removed by a driver update.
        update(|card| {
            card.sensors = None;
            card.used = Some(Err(-1));
        });
        assert_eq!(amd.read_from(later, open).get(Value::VramLimit), Some(16384.0));
        assert!(amd.adl.open.is_none());
        assert_eq!(MACHINE.with_borrow(|m| m.contexts), 0);
    }

    #[test]
    fn real_library_opens_only_with_an_amd_driver() {
        let installed = super::super::system_library("atiadlxx.dll").is_some_and(|p| p.exists());
        if !installed {
            assert!(Functions::load().is_none());
            assert_eq!(Amd::new().supported(Instant::now()), None);
        }
    }
}
