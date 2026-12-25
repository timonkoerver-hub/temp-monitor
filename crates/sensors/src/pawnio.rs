//! Read-only hardware access through the signed PawnIO driver.
//!
//! The modules can also write SMU registers, send SMU commands and drive I/O ports. Only the
//! typed read functions below are public, `Executor::execute` stays private. The writes that
//! remain are the ones needed to select which register is read next. The modules for processor
//! registers have a function `ioctl_write_msr`, which this file must never call.
//!
//! The ASUS embedded controller (chipset temperature and fan) is left out on purpose. On this
//! board it stays on register bank 2, so reading needs a bank switch that can collide with the
//! firmware. The ASUS WMI method `BREC` avoids that but did not return on this board.

use std::ffi::{CStr, c_void};
use std::sync::OnceLock;
use std::time::Duration;

use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HLOCAL, LocalFree, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::{HRESULT, HSTRING, PCSTR, PCWSTR, w};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// PawnIO is not installed or its library lacks an expected function.
    LibraryMissing,
    /// The driver returned an error, for example access denied without administrator rights.
    Driver(HRESULT),
    /// Another program held the shared hardware lock for too long.
    Busy,
    /// The hardware answered with something this code does not support.
    Unsupported(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::LibraryMissing => write!(f, "PawnIO is not installed"),
            Error::Driver(code) => write!(f, "PawnIO error {:#010X}: {}", code.0, code.message()),
            Error::Busy => write!(f, "hardware lock is held by another program"),
            Error::Unsupported(what) => write!(f, "not supported: {what}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Whether the driver can be reached at all. Without it most sensors stay silent.
pub fn is_installed() -> bool {
    Library::get().is_ok()
}

type OpenFn = unsafe extern "system" fn(*mut HANDLE) -> HRESULT;
type LoadFn = unsafe extern "system" fn(HANDLE, *const u8, usize) -> HRESULT;
type ExecuteFn = unsafe extern "system" fn(
    HANDLE,
    PCSTR,
    *const u64,
    usize,
    *mut u64,
    usize,
    *mut usize,
) -> HRESULT;
type CloseFn = unsafe extern "system" fn(HANDLE) -> HRESULT;

struct Library {
    open: OpenFn,
    load: LoadFn,
    execute: ExecuteFn,
    close: CloseFn,
}

impl Library {
    fn get() -> Result<&'static Library> {
        static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
        LIBRARY.get_or_init(Self::load_from_program_files).as_ref().ok_or(Error::LibraryMissing)
    }

    /// Uses the absolute install path. A search path lookup would let another folder supply
    /// the DLL to this elevated process.
    fn load_from_program_files() -> Option<Library> {
        unsafe {
            let folder =
                SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None).ok()?;
            let path = folder.to_string();
            CoTaskMemFree(Some(folder.0 as *const c_void));
            let path = HSTRING::from(format!("{}\\PawnIO\\PawnIOLib.dll", path.ok()?));
            let module = LoadLibraryExW(
                &path,
                None,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
            .ok()?;
            let symbol = |name: &CStr| GetProcAddress(module, PCSTR(name.as_ptr().cast()));
            // The signatures come from PawnIOLib.h, version 2.2.0.
            Some(Library {
                open: std::mem::transmute::<unsafe extern "system" fn() -> isize, OpenFn>(symbol(
                    c"pawnio_open",
                )?),
                load: std::mem::transmute::<unsafe extern "system" fn() -> isize, LoadFn>(symbol(
                    c"pawnio_load",
                )?),
                execute: std::mem::transmute::<unsafe extern "system" fn() -> isize, ExecuteFn>(
                    symbol(c"pawnio_execute")?,
                ),
                close: std::mem::transmute::<unsafe extern "system" fn() -> isize, CloseFn>(
                    symbol(c"pawnio_close")?,
                ),
            })
        }
    }
}

/// One loaded module.
struct Executor {
    library: &'static Library,
    handle: HANDLE,
}

// The handle is an ordinary kernel handle and every call takes `&self` on one thread at a time.
unsafe impl Send for Executor {}

impl Executor {
    fn load(module: &'static [u8]) -> Result<Self> {
        let library = Library::get()?;
        let mut handle = HANDLE::default();
        unsafe { (library.open)(&mut handle) }.ok().map_err(|e| Error::Driver(e.code()))?;
        let executor = Self { library, handle };
        unsafe { (library.load)(handle, module.as_ptr(), module.len()) }
            .ok()
            .map_err(|e| Error::Driver(e.code()))?;
        Ok(executor)
    }

    fn execute(&self, function: &CStr, input: &[u64], output: &mut [u64]) -> Result<()> {
        let mut returned = 0usize;
        unsafe {
            (self.library.execute)(
                self.handle,
                PCSTR(function.as_ptr().cast()),
                input.as_ptr(),
                input.len(),
                output.as_mut_ptr(),
                output.len(),
                &mut returned,
            )
        }
        .ok()
        .map_err(|e| Error::Driver(e.code()))
    }
}

impl Drop for Executor {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.library.close)(self.handle);
        }
    }
}

/// System-wide lock shared with other monitoring programs.
struct HardwareLock(HANDLE);

unsafe impl Send for HardwareLock {}

impl HardwareLock {
    const PCI: PCWSTR = w!("Global\\Access_PCI");
    const ISA_BUS: PCWSTR = w!("Global\\Access_ISABUS.HTP.Method");

    fn open(name: PCWSTR) -> Result<Self> {
        unsafe {
            // Everyone may use the lock, otherwise programs without administrator rights
            // could not take part when this process creates it first.
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w!("D:(A;;GA;;;WD)"),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
            .map_err(|e| Error::Driver(e.code()))?;
            let attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0,
                bInheritHandle: false.into(),
            };
            let handle = CreateMutexW(Some(&attributes), false, name);
            LocalFree(Some(HLOCAL(descriptor.0)));
            handle.map(Self).map_err(|e| Error::Driver(e.code()))
        }
    }

    /// Short, so that a stuck foreign program costs one missing value, not the 1 s cycle.
    fn hold(&self) -> Result<LockGuard<'_>> {
        self.hold_within(50)
    }

    /// Longer, because without its first access a monitor has no values at all.
    fn hold_to_open(&self) -> Result<LockGuard<'_>> {
        self.hold_within(1000)
    }

    fn hold_within(&self, milliseconds: u32) -> Result<LockGuard<'_>> {
        match unsafe { WaitForSingleObject(self.0, milliseconds) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(LockGuard(self)),
            _ => Err(Error::Busy),
        }
    }
}

impl Drop for HardwareLock {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct LockGuard<'a>(&'a HardwareLock);

impl Drop for LockGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0.0);
        }
    }
}

/// AMD System Management Unit: the PM table with power, current, voltage and clock values.
pub struct RyzenSmu {
    executor: Executor,
    lock: HardwareLock,
    version: u32,
}

impl RyzenSmu {
    /// Largest table the module can return: one 4 KiB page.
    const TABLE_QWORDS: usize = 512;

    pub fn open() -> Result<Self> {
        let executor = Executor::load(include_bytes!("../modules/RyzenSMU.bin"))?;
        let lock = HardwareLock::open(HardwareLock::PCI)?;
        let mut resolved = [0u64; 2];
        {
            let _guard = lock.hold_to_open()?;
            executor.execute(c"ioctl_resolve_pm_table", &[], &mut resolved)?;
        }
        Ok(Self { executor, lock, version: resolved[0] as u32 })
    }

    /// Layout version of the PM table. Offsets are only valid for a known version.
    pub fn table_version(&self) -> u32 {
        self.version
    }

    pub fn smu_version(&self) -> Result<u32> {
        let _guard = self.lock.hold()?;
        let mut out = [0u64; 1];
        self.executor.execute(c"ioctl_get_smu_version", &[], &mut out)?;
        Ok(out[0] as u32)
    }

    /// Asks the SMU for current values and returns the table as consecutive floats.
    pub fn read_table(&self) -> Result<Vec<f32>> {
        let result = self.request_table();
        if !matches!(result, Err(Error::Driver(_))) {
            return result;
        }
        // Measured on a Ryzen 7 5800X3D: the SMU often refuses a request that comes within a
        // millisecond after the last one.
        std::thread::sleep(Duration::from_millis(5));
        self.request_table()
    }

    fn request_table(&self) -> Result<Vec<f32>> {
        let mut raw = [0u64; Self::TABLE_QWORDS];
        {
            let _guard = self.lock.hold()?;
            self.executor.execute(c"ioctl_update_pm_table", &[], &mut [])?;
            self.executor.execute(c"ioctl_read_pm_table", &[], &mut raw)?;
        }
        Ok(raw
            .iter()
            .flat_map(|q| [f32::from_bits(*q as u32), f32::from_bits((*q >> 32) as u32)])
            .collect())
    }
}

/// Model specific registers that [`AmdFamily17`] reads. Addresses: AMD Processor Programming
/// Reference for family 17h.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum AmdMsr {
    /// `RAPL_PWR_UNIT`
    PowerUnit = 0xC001_0299,
    /// `PKG_ENERGY_STAT`
    PackageEnergy = 0xC001_029B,
    /// `APERF_READONLY`
    ActualCycles = 0xC000_00E8,
}

/// Registers of the System Management Network that [`AmdFamily17`] reads. Addresses: Linux
/// driver `k10temp`, voltages: LibreHardwareMonitor and the Linux driver `zenpower`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum AmdSmn {
    /// `THM_TCON_CUR_TMP`
    Temperature = 0x0005_9800,
    /// Bit 0 is set if the voltage regulator sends no values for the cores.
    TelemetryMissing = 0x0005_A008,
    /// Telemetry of the voltage regulator. Which one belongs to the cores depends on the model.
    TelemetryC = 0x0005_A00C,
    Telemetry10 = 0x0005_A010,
    Telemetry14 = 0x0005_A014,
}

/// Processor registers of AMD family 17h to 1Ah.
pub struct AmdFamily17 {
    executor: Executor,
    lock: HardwareLock,
}

impl AmdFamily17 {
    pub fn open() -> Result<Self> {
        Ok(Self {
            executor: Executor::load(include_bytes!("../modules/AMDFamily17.bin"))?,
            lock: HardwareLock::open(HardwareLock::PCI)?,
        })
    }

    /// Reads the register of the logical processor that the calling thread runs on.
    pub fn read_msr(&self, register: AmdMsr) -> Result<u64> {
        let mut out = [0u64; 1];
        self.executor.execute(c"ioctl_read_msr", &[register as u64], &mut out)?;
        Ok(out[0])
    }

    /// Reads all registers under one lock.
    pub fn read_smn<const N: usize>(&self, registers: [AmdSmn; N]) -> Result<[u32; N]> {
        let _guard = self.lock.hold()?;
        let mut values = [0u32; N];
        for (value, register) in values.iter_mut().zip(registers) {
            let mut out = [0u64; 1];
            self.executor.execute(c"ioctl_read_smn", &[register as u64], &mut out)?;
            *value = out[0] as u32;
        }
        Ok(values)
    }
}

/// Model specific registers that [`IntelProcessor`] reads. Addresses: Intel Software
/// Developer's Manual, volume 4, tables 2-2 and 2-20.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum IntelMsr {
    /// `IA32_APERF`
    ActualCycles = 0xE8,
    /// `IA32_PERF_STATUS`
    PerformanceStatus = 0x198,
    /// `IA32_THERM_STATUS`
    CoreThermalStatus = 0x19C,
    /// `MSR_TEMPERATURE_TARGET`
    TemperatureTarget = 0x1A2,
    /// `IA32_PACKAGE_THERM_STATUS`
    PackageThermalStatus = 0x1B1,
    /// `MSR_RAPL_POWER_UNIT`
    PowerUnit = 0x606,
    /// `MSR_PKG_POWER_LIMIT`
    PackagePowerLimit = 0x610,
    /// `MSR_PKG_ENERGY_STATUS`
    PackageEnergy = 0x611,
}

/// Processor registers of Intel processors.
pub struct IntelProcessor {
    executor: Executor,
}

impl IntelProcessor {
    pub fn open() -> Result<Self> {
        Ok(Self { executor: Executor::load(include_bytes!("../modules/IntelMSR.bin"))? })
    }

    /// Reads the register of the logical processor that the calling thread runs on.
    pub fn read_msr(&self, register: IntelMsr) -> Result<u64> {
        let mut out = [0u64; 1];
        self.executor.execute(c"ioctl_read_msr", &[register as u64], &mut out)?;
        Ok(out[0])
    }
}

/// Hardware monitor block of the Nuvoton NCT6798D Super I/O chip.
pub struct SuperIo {
    executor: Executor,
    lock: HardwareLock,
    base: u16,
    chip_id: u16,
}

impl SuperIo {
    const HARDWARE_MONITOR_DEVICE: u64 = 0x0B;
    const BANK_SELECT: u8 = 0x4E;

    pub fn open() -> Result<Self> {
        let executor = Executor::load(include_bytes!("../modules/LpcIO.bin"))?;
        let lock = HardwareLock::open(HardwareLock::ISA_BUS)?;
        for slot in 0..2u64 {
            let found = {
                let _guard = lock.hold_to_open()?;
                Self::detect(&executor, slot)?
            };
            if let Some((chip_id, base)) = found {
                return Ok(Self { executor, lock, base, chip_id });
            }
        }
        Err(Error::Unsupported("no NCT6798D Super I/O chip found"))
    }

    fn detect(executor: &Executor, slot: u64) -> Result<Option<(u16, u16)>> {
        let port = if slot == 0 { 0x2E } else { 0x4E };
        let read_word = |register: u64| -> Result<u16> {
            let mut out = [0u64; 1];
            executor.execute(c"ioctl_superio_inw", &[register], &mut out)?;
            Ok(out[0] as u16)
        };
        executor.execute(c"ioctl_select_slot", &[slot], &mut [])?;
        // Enter and leave configuration mode as described in the Nuvoton data sheet.
        executor.execute(c"ioctl_pio_outb", &[port, 0x87], &mut [])?;
        executor.execute(c"ioctl_pio_outb", &[port, 0x87], &mut [])?;
        let result = (|| {
            let chip_id = read_word(0x20)?;
            if chip_id & 0xFFF8 != 0xD428 {
                return Ok(None);
            }
            // The driver only opens I/O ports that it has found itself.
            executor.execute(c"ioctl_find_bars", &[], &mut [])?;
            executor.execute(
                c"ioctl_superio_outb",
                &[0x07, Self::HARDWARE_MONITOR_DEVICE],
                &mut [],
            )?;
            let base = read_word(0x60)?;
            if base < 0x100 || base & 0x07 != 0 {
                return Err(Error::Unsupported("hardware monitor address is not set"));
            }
            Ok(Some((chip_id, base)))
        })();
        let left = executor.execute(c"ioctl_pio_outb", &[port, 0xAA], &mut []);
        let result = result?;
        left?;
        Ok(result)
    }

    pub fn chip_id(&self) -> u16 {
        self.chip_id
    }

    /// Reads registers addressed as `bank << 8 | register`. All registers are read under one
    /// lock and the previously selected bank is restored.
    pub fn read(&self, registers: &[u16]) -> Result<Vec<u8>> {
        let _guard = self.lock.hold()?;
        let previous_bank = self.read_selected(Self::BANK_SELECT)?;
        let mut bank = previous_bank;
        let result = registers
            .iter()
            .map(|register| {
                let wanted = (register >> 8) as u8;
                if wanted != bank {
                    self.select_bank(wanted)?;
                    bank = wanted;
                }
                self.read_selected(*register as u8)
            })
            .collect();
        if bank != previous_bank {
            self.select_bank(previous_bank)?;
        }
        result
    }

    fn read_selected(&self, register: u8) -> Result<u8> {
        self.out_byte(self.base + 5, register)?;
        let mut out = [0u64; 1];
        self.executor.execute(c"ioctl_pio_inb", &[u64::from(self.base + 6)], &mut out)?;
        Ok(out[0] as u8)
    }

    fn select_bank(&self, bank: u8) -> Result<()> {
        self.out_byte(self.base + 5, Self::BANK_SELECT)?;
        self.out_byte(self.base + 6, bank)
    }

    fn out_byte(&self, port: u16, value: u8) -> Result<()> {
        self.executor.execute(c"ioctl_pio_outb", &[port.into(), value.into()], &mut [])
    }
}

/// PCI location of a graphics card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PciAddress {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

/// Hot spot and memory temperatures of RTX 50 cards, which NVML does not report.
pub struct NvidiaThermal {
    executor: Executor,
    lock: HardwareLock,
}

impl NvidiaThermal {
    pub fn open() -> Result<Self> {
        Ok(Self {
            executor: Executor::load(include_bytes!("../modules/Nvidia.bin"))?,
            lock: HardwareLock::open(HardwareLock::PCI)?,
        })
    }

    /// Six raw thermal registers. Channel 0 is the hot spot. A sample is valid if bit 30 is
    /// set, the temperature is then `(raw & 0xFFFF) / 256` in degrees Celsius.
    pub fn read_channels(&self, gpu: PciAddress) -> Result<[u32; 6]> {
        let mut out = [0u64; 6];
        self.run(c"ioctl_read_thermal_registers", gpu, &mut out)?;
        Ok(out.map(|raw| raw as u32))
    }

    /// Temperature per memory chip position in degrees Celsius, `None` if not populated.
    pub fn read_memory(&self, gpu: PciAddress) -> Result<Vec<Option<i32>>> {
        let mut out = [0u64; 50];
        self.run(c"ioctl_read_memory_temperatures", gpu, &mut out)?;
        Ok(out[2..]
            .iter()
            .map(|raw| Some(*raw as i32).filter(|celsius| *celsius != i32::MIN))
            .collect())
    }

    fn run(&self, function: &CStr, gpu: PciAddress, out: &mut [u64]) -> Result<()> {
        let _guard = self.lock.hold()?;
        let input = [gpu.bus.into(), gpu.device.into(), gpu.function.into()];
        self.executor.execute(function, &input, out)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use windows::Win32::Foundation::E_ACCESSDENIED;

    use super::*;

    /// A monitor that fails to open stays silent for a while. Shows what gets in its way.
    #[test]
    #[ignore = "needs hardware"]
    fn the_pm_table_answers_every_time() {
        const ROUNDS: u32 = 100;
        let mut failures = 0;
        let mut longest = Duration::ZERO;
        for round in 0..ROUNDS {
            let start = Instant::now();
            // As in the app: the first table right after opening, the next one at once.
            let result = RyzenSmu::open().and_then(|smu| {
                for reading in 0..3 {
                    let table = smu.read_table().inspect_err(|_| print!("reading {reading}, "))?;
                    if table[5] <= 0.0 {
                        println!("round {round}, reading {reading}: {:?}", &table[..12]);
                        failures += 1;
                    }
                }
                Ok(())
            });
            longest = longest.max(start.elapsed());
            match result {
                Err(Error::Driver(code)) if code == E_ACCESSDENIED => {
                    println!("skipped: no administrator rights");
                    return;
                }
                Err(error) => {
                    failures += 1;
                    println!("round {round}: {error} after {:?}", start.elapsed());
                }
                Ok(_) => {}
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        println!("{failures} of {ROUNDS} failed, longest {longest:?}");
        assert_eq!(failures, 0);
    }
}
