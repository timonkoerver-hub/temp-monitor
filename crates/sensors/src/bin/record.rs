//! Records raw register values as test data. Needs administrator rights.
//!
//! Usage: `record <folder>`

use std::fmt::Write as _;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nvml_wrapper::Nvml;
use temp_sensors::pawnio::{NvidiaThermal, PciAddress, RyzenSmu, SuperIo};

const SAMPLES: usize = 10;

/// Voltages, fans, temperatures and temperature sources of the NCT6798D. Status registers
/// that clear on read are left out on purpose.
fn super_io_registers() -> Vec<u16> {
    let mut registers: Vec<u16> = vec![0x04E, 0x04F, 0x058, 0x150, 0x151, 0x155];
    registers.extend(0x020..=0x02F);
    registers.extend(0x070..=0x07F);
    registers.extend([0x100, 0x200, 0x300, 0x800, 0x900, 0xA00, 0xB00]);
    registers.extend(0x480..=0x4DF);
    registers.extend(0x620..=0x62F);
    registers
}

fn main() {
    let folder = PathBuf::from(std::env::args().nth(1).expect("usage: record <folder>"));
    let mut log = String::new();

    let smu = RyzenSmu::open();
    match &smu {
        Ok(smu) => {
            let _ = writeln!(log, "pm table version {:#x}", smu.table_version());
            let _ = writeln!(log, "smu version {:x?}", smu.smu_version());
        }
        Err(e) => _ = writeln!(log, "ryzen smu: {e}"),
    }
    let super_io = SuperIo::open();
    match &super_io {
        Ok(chip) => _ = writeln!(log, "super io chip {:#x}", chip.chip_id()),
        Err(e) => _ = writeln!(log, "super io: {e}"),
    }
    let thermal = NvidiaThermal::open();
    if let Err(e) = &thermal {
        let _ = writeln!(log, "nvidia thermal: {e}");
    }
    let gpu = Nvml::init()
        .and_then(|nvml| nvml.device_by_index(0)?.pci_info())
        .map(|pci| PciAddress { bus: pci.bus as u8, device: pci.device as u8, function: 0 });
    let _ = writeln!(log, "gpu {gpu:?}");

    let registers = super_io_registers();
    for sample in 0..SAMPLES {
        let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis();
        let _ = writeln!(log, "\nsample {sample} at {time}");
        if let Ok(smu) = &smu {
            match smu.read_table() {
                Ok(table) => {
                    let bytes: Vec<u8> = table.iter().flat_map(|v| v.to_le_bytes()).collect();
                    let file = folder.join(format!("pm_table_{sample}.bin"));
                    if let Err(e) = std::fs::write(&file, bytes) {
                        let _ = writeln!(log, "{}: {e}", file.display());
                    }
                }
                Err(e) => _ = writeln!(log, "pm table: {e}"),
            }
        }
        if let Ok(chip) = &super_io {
            match chip.read(&registers) {
                Ok(values) => {
                    for (register, value) in registers.iter().zip(values) {
                        let _ = write!(log, "sio[{register:03x}]={value:02x} ");
                    }
                    log.push('\n');
                }
                Err(e) => _ = writeln!(log, "super io: {e}"),
            }
        }
        if let (Ok(thermal), Ok(gpu)) = (&thermal, &gpu) {
            let _ = writeln!(log, "gpu channels {:x?}", thermal.read_channels(*gpu));
            let _ = writeln!(log, "gpu memory {:?}", thermal.read_memory(*gpu));
        }
        sleep(Duration::from_secs(1));
    }
    std::fs::write(folder.join("registers.txt"), log).expect("write registers.txt");
}
