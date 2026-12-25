//! Which processor and mainboard this PC has. Register layouts differ between models, so the
//! monitors ask here before they interpret anything.

use std::arch::x86_64::__cpuid;
use std::sync::LazyLock;

use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::core::{PCWSTR, w};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    Amd,
    Intel,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Processor {
    pub vendor: Vendor,
    /// Family and model with the extended parts added, as in the data sheets of the makers.
    pub family: u32,
    pub model: u32,
    /// Name that the processor reports, for example `AMD Ryzen 7 5800X3D 8-Core Processor`.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mainboard {
    pub manufacturer: String,
    pub product: String,
}

impl Mainboard {
    /// The scaling of the voltages and the assignment of the fan headers were checked on this
    /// board only. Other boards wire the same sensor chip differently.
    pub fn is_rog_strix_x570_f(&self) -> bool {
        self.manufacturer.starts_with("ASUS") && self.product == "ROG STRIX X570-F GAMING"
    }
}

pub fn processor() -> &'static Processor {
    static PROCESSOR: LazyLock<Processor> = LazyLock::new(|| {
        let id = __cpuid(0);
        let vendor = [id.ebx, id.edx, id.ecx].map(u32::to_le_bytes).concat();
        let (family, model) = family_and_model(__cpuid(1).eax);
        Processor {
            vendor: match vendor.as_slice() {
                b"AuthenticAMD" => Vendor::Amd,
                b"GenuineIntel" => Vendor::Intel,
                _ => Vendor::Other,
            },
            family,
            model,
            name: processor_name(),
        }
    });
    &PROCESSOR
}

pub fn has_checked_mainboard() -> bool {
    mainboard().is_some_and(Mainboard::is_rog_strix_x570_f)
}

/// `None` if the firmware does not name the board.
pub fn mainboard() -> Option<&'static Mainboard> {
    static MAINBOARD: LazyLock<Option<Mainboard>> = LazyLock::new(|| {
        Some(Mainboard {
            manufacturer: machine_text(FIRMWARE, w!("BaseBoardManufacturer"))?,
            product: machine_text(FIRMWARE, w!("BaseBoardProduct"))?,
        })
    });
    MAINBOARD.as_ref()
}

/// Bits of `cpuid(1).eax`: stepping 0 to 3, model 4 to 7, family 8 to 11, extended model 16 to
/// 19, extended family 20 to 27.
fn family_and_model(signature: u32) -> (u32, u32) {
    let base_family = signature >> 8 & 0xF;
    let base_model = signature >> 4 & 0xF;
    let family = if base_family == 0xF { 0xF + (signature >> 20 & 0xFF) } else { base_family };
    let model = if matches!(base_family, 0x6 | 0xF) {
        (signature >> 16 & 0xF) << 4 | base_model
    } else {
        base_model
    };
    (family, model)
}

fn processor_name() -> String {
    const NAME: std::ops::RangeInclusive<u32> = 0x8000_0002..=0x8000_0004;
    if __cpuid(0x8000_0000).eax < *NAME.end() {
        return "CPU".into();
    }
    let bytes: Vec<u8> = NAME
        .map(__cpuid)
        .flat_map(|r| [r.eax, r.ebx, r.ecx, r.edx])
        .flat_map(u32::to_le_bytes)
        .take_while(|byte| *byte != 0)
        .collect();
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

/// Build number of Windows, for example `26200`.
pub fn windows_build() -> Option<String> {
    machine_text(w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"), w!("CurrentBuild"))
}

/// Windows copies these texts from the firmware at every start. Reading them needs no rights
/// and, unlike WMI, no service that could hang.
const FIRMWARE: PCWSTR = w!(r"HARDWARE\DESCRIPTION\System\BIOS");

fn machine_text(key: PCWSTR, name: PCWSTR) -> Option<String> {
    let mut text = [0u16; 128];
    let mut bytes = size_of_val(&text) as u32;
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key,
            name,
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    }
    .ok()
    .ok()?;
    let end = text.iter().position(|unit| *unit == 0)?;
    let text = String::from_utf16_lossy(&text[..end]).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn family_and_model_include_the_extended_parts() {
        // Ryzen 7 5800X3D, Ryzen 9 9950X, Core i9-13900K, Core Ultra 9 285K.
        assert_eq!(family_and_model(0x00A2_0F12), (0x19, 0x21));
        assert_eq!(family_and_model(0x00B4_0F40), (0x1A, 0x44));
        assert_eq!(family_and_model(0x000B_0671), (0x6, 0xB7));
        assert_eq!(family_and_model(0x000C_0662), (0x6, 0xC6));
    }

    #[test]
    fn this_pc_has_a_processor() {
        assert!(!processor().name.is_empty());
        assert!(processor().family > 0);
    }

    #[test]
    fn only_the_checked_board_counts() {
        let board = |manufacturer: &str, product: &str| Mainboard {
            manufacturer: manufacturer.into(),
            product: product.into(),
        };
        let asus = "ASUSTeK COMPUTER INC.";
        assert!(board(asus, "ROG STRIX X570-F GAMING").is_rog_strix_x570_f());
        assert!(!board(asus, "ROG STRIX X570-E GAMING").is_rog_strix_x570_f());
        assert!(!board(asus, "ROG STRIX X570-F GAMING WIFI II").is_rog_strix_x570_f());
    }
}
