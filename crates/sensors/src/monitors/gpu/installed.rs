//! Graphics cards that Windows knows, also while their driver does not answer.

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GETIDLIST_FILTER_CLASS, CM_GETIDLIST_FILTER_PRESENT, CM_Get_DevNode_Status,
    CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CM_LOCATE_DEVNODE_NORMAL,
    CM_Locate_DevNodeW, CM_PROB_DISABLED, CR_SUCCESS,
};
use windows::core::{HSTRING, w};

pub const NVIDIA: u16 = 0x10DE;
pub const AMD: u16 = 0x1002;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PciId {
    pub vendor: u16,
    pub device: u16,
}

/// Present and enabled PCI devices of the display class. Empty if Windows does not answer.
pub fn installed_cards() -> Vec<PciId> {
    // GUID_DEVCLASS_DISPLAY as text, the only form this function takes.
    let class = w!("{4d36e968-e325-11ce-bfc1-08002be10318}");
    let filter = CM_GETIDLIST_FILTER_CLASS | CM_GETIDLIST_FILTER_PRESENT;
    let mut len = 0;
    if unsafe { CM_Get_Device_ID_List_SizeW(&mut len, class, filter) } != CR_SUCCESS || len == 0 {
        return Vec::new();
    }
    let mut list = vec![0u16; len as usize];
    if unsafe { CM_Get_Device_ID_ListW(class, &mut list, filter) } != CR_SUCCESS {
        return Vec::new();
    }
    list.split(|unit| *unit == 0)
        .map(String::from_utf16_lossy)
        .filter_map(|instance| Some((parse_instance(&instance)?, instance)))
        .filter(|(_, instance)| !is_disabled(instance))
        .map(|(id, _)| id)
        .collect()
}

/// `PCI\VEN_10DE&DEV_2D04&SUBSYS_...`. Virtual display adapters are not on the PCI bus.
fn parse_instance(instance: &str) -> Option<PciId> {
    let hex = |digits: &str| u16::from_str_radix(digits, 16).ok();
    let id = instance.strip_prefix(r"PCI\VEN_")?;
    let device = id.get(4..)?.strip_prefix("&DEV_")?;
    Some(PciId { vendor: hex(id.get(..4)?)?, device: hex(device.get(..4)?)? })
}

/// Switched off by the user in the device manager, so its driver will not come later.
fn is_disabled(instance: &str) -> bool {
    let mut node = 0;
    let mut status = Default::default();
    let mut problem = Default::default();
    unsafe {
        CM_Locate_DevNodeW(&mut node, &HSTRING::from(instance), CM_LOCATE_DEVNODE_NORMAL)
            == CR_SUCCESS
            && CM_Get_DevNode_Status(&mut status, &mut problem, node, 0) == CR_SUCCESS
            && problem == CM_PROB_DISABLED
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_and_device_come_from_the_instance_name() {
        assert_eq!(
            parse_instance(r"PCI\VEN_10DE&DEV_2D04&SUBSYS_F33110B0&REV_A1\4&1D81E16&0&0019"),
            Some(PciId { vendor: NVIDIA, device: 0x2D04 })
        );
        assert_eq!(parse_instance(r"ROOT\DISPLAY\0000"), None);
        assert_eq!(parse_instance(r"PCI\VEN_10DE"), None);
        assert_eq!(parse_instance(""), None);
    }

    #[test]
    fn asking_windows_does_not_fail() {
        assert!(installed_cards().iter().all(|card| card.vendor != 0));
    }
}
