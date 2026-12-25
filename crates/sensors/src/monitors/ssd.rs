//! Internal NVMe drives.
//!
//! All handles are opened with access 0. That is enough for every query used here, works
//! without administrator rights and rules out reads and writes of drive contents.

use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    BusTypeNvme, CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    GetDriveTypeW, GetLogicalDrives, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    DISK_EXTENT, DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE, IOCTL_STORAGE_QUERY_PROPERTY,
    NVMeDataTypeLogPage, PropertyStandardQuery, ProtocolTypeNvme, STORAGE_DEVICE_DESCRIPTOR,
    STORAGE_PROPERTY_ID, STORAGE_PROTOCOL_DATA_DESCRIPTOR, STORAGE_PROTOCOL_SPECIFIC_DATA,
    STORAGE_TEMPERATURE_DATA_DESCRIPTOR, StorageDeviceProperty,
    StorageDeviceProtocolSpecificProperty, StorageDeviceTemperatureProperty, VOLUME_DISK_EXTENTS,
};
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows::core::HSTRING;

use crate::model::{Channel, Earlier, Monitor, Unit};

/// Channels of one drive, in the order that [`Reading::values`] returns.
const VALUES: [(&str, &str, Unit); 11] = [
    ("temp", "Temperatur", Unit::Celsius),
    ("temp.limit", "Warngrenze", Unit::Celsius),
    ("read", "Lesen", Unit::MegabytePerSecond),
    ("write", "Schreiben", Unit::MegabytePerSecond),
    ("load", "Aktive Zeit", Unit::Percent),
    ("health", "Zustand", Unit::Percent),
    ("spare", "Reserve", Unit::Percent),
    ("written", "Geschrieben", Unit::Terabyte),
    ("hours", "Betriebsstunden", Unit::Hours),
    ("errors", "Medienfehler", Unit::Count),
    ("unsafe_shutdowns", "Unsaubere Abschaltungen", Unit::Count),
];

const MAX_DISK_NUMBER: u32 = 32;
/// Counters across a longer gap, for example standby, do not describe the current second.
const MAX_INTERVAL: i64 = 5 * TICKS_PER_SECOND;
/// `DISK_PERFORMANCE` counts time in units of 100 ns.
const TICKS_PER_SECOND: i64 = 10_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drive {
    pub model: String,
    /// Upper case and sorted. Empty if no volume of the drive has a letter.
    pub letters: Vec<char>,
}

struct Device {
    handle: OwnedHandle,
    warning_temperature: Option<f32>,
    previous: Option<DISK_PERFORMANCE>,
}

pub struct SsdMonitor {
    channels: Vec<Channel>,
    drives: Vec<Drive>,
    /// Same order as `drives`.
    devices: Vec<Device>,
}

impl Default for SsdMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl SsdMonitor {
    pub fn new() -> Self {
        let volumes = volumes();
        let windows_letter = windows_letter();
        let mut found: Vec<(bool, Drive, Device)> = (0..MAX_DISK_NUMBER)
            .filter_map(|number| {
                let handle = open(&format!(r"\\.\PhysicalDrive{number}"))?;
                let model = nvme_model(&query_property(&handle, StorageDeviceProperty)?)?;
                let letters: Vec<char> = volumes
                    .iter()
                    .filter(|(_, disks)| disks.contains(&number))
                    .map(|(letter, _)| *letter)
                    .collect();
                let warning_temperature = query_property(&handle, StorageDeviceTemperatureProperty)
                    .and_then(|reply| warning_temperature(&reply));
                let has_windows = windows_letter.is_some_and(|letter| letters.contains(&letter));
                let device = Device { handle, warning_temperature, previous: None };
                Some((has_windows, Drive { model, letters }, device))
            })
            .collect();
        // Stable, so the remaining drives stay sorted by disk number.
        found.sort_by_key(|(has_windows, ..)| !has_windows);

        let channels = channels(found.len());
        let (drives, devices) = found.into_iter().map(|(_, drive, device)| (drive, device)).unzip();
        Self { channels, drives, devices }
    }

    /// `drives()[0]` belongs to the channels `ssd.1.*`. Fixed after `new`.
    pub fn drives(&self) -> &[Drive] {
        &self.drives
    }
}

impl Monitor for SsdMonitor {
    fn channels(&self) -> &[Channel] {
        &self.channels
    }

    fn read(&mut self, _earlier: Earlier<'_>, out: &mut [Option<f32>]) {
        let (slots, _) = out.as_chunks_mut::<{ VALUES.len() }>();
        for (device, slot) in self.devices.iter_mut().zip(slots) {
            *slot = device.read().values();
        }
    }
}

impl Device {
    fn read(&mut self) -> Reading {
        let counters = disk_performance(&self.handle);
        let activity = self.previous.zip(counters).and_then(|(old, new)| activity(&old, &new));
        self.previous = counters;
        // The temperature property costs several commands to the drive, the health log one. The
        // log also carries the slowly changing values, so these need no cache of their own.
        let health =
            query_health(&self.handle).and_then(|reply| health_log(&reply).and_then(parse_health));
        Reading { warning_temperature: self.warning_temperature, activity, health }
    }
}

struct Reading {
    warning_temperature: Option<f32>,
    activity: Option<Activity>,
    health: Option<Health>,
}

impl Reading {
    fn values(&self) -> [Option<f32>; VALUES.len()] {
        let activity = self.activity.as_ref();
        let health = self.health.as_ref();
        [
            health.and_then(|h| h.temperature),
            self.warning_temperature,
            activity.map(|a| a.read),
            activity.map(|a| a.write),
            activity.map(|a| a.load),
            health.map(|h| h.health),
            health.and_then(|h| h.spare),
            health.map(|h| h.written),
            health.map(|h| h.hours),
            health.map(|h| h.media_errors),
            health.map(|h| h.unsafe_shutdowns),
        ]
    }
}

fn channels(drives: usize) -> Vec<Channel> {
    (1..=drives)
        .flat_map(|slot| {
            VALUES
                .map(|(id, label, unit)| Channel::measured(format!("ssd.{slot}.{id}"), label, unit))
        })
        .collect()
}

#[derive(Debug, PartialEq)]
struct Activity {
    /// Decimal megabytes per second.
    read: f32,
    write: f32,
    load: f32,
}

/// Active time is the share of time without idle, like "% Idle Time" in the performance
/// counters. "% Disk Time" is no substitute, it adds up overlapping requests beyond 100 %.
fn activity(old: &DISK_PERFORMANCE, new: &DISK_PERFORMANCE) -> Option<Activity> {
    let elapsed = new.QueryTime.checked_sub(old.QueryTime)?;
    if !(1..=MAX_INTERVAL).contains(&elapsed) {
        return None;
    }
    let delta = |old: i64, new: i64| new.checked_sub(old).filter(|d| *d >= 0).map(|d| d as f64);
    let seconds = elapsed as f64 / TICKS_PER_SECOND as f64;
    let rate = |bytes: f64| (bytes / 1e6 / seconds) as f32;

    let idle = delta(old.IdleTime, new.IdleTime)? / elapsed as f64;
    // Slightly above 1 is rounding. More means that the system clock was changed in between.
    if idle > 1.05 {
        return None;
    }
    Some(Activity {
        read: rate(delta(old.BytesRead, new.BytesRead)?),
        write: rate(delta(old.BytesWritten, new.BytesWritten)?),
        load: ((1.0 - idle).max(0.0) * 100.0) as f32,
    })
}

const HEALTH_LOG_ID: u32 = 0x02;
const HEALTH_LOG_SIZE: usize = 512;

#[derive(Debug, PartialEq)]
struct Health {
    temperature: Option<f32>,
    health: f32,
    spare: Option<f32>,
    /// Decimal terabytes.
    written: f32,
    hours: f32,
    media_errors: f32,
    unsafe_shutdowns: f32,
}

/// Byte offsets from the NVM Express Base Specification, SMART / Health Information log page.
fn parse_health(log: &[u8; HEALTH_LOG_SIZE]) -> Option<Health> {
    // A real log is never uniform. All zero or all ones means that nothing was filled in.
    if log.iter().all(|byte| *byte == log[0]) {
        return None;
    }
    let counter = |offset: usize| -> f64 {
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&log[offset..offset + 16]);
        u128::from_le_bytes(bytes) as f64
    };
    let kelvin = u16::from_le_bytes([log[1], log[2]]);
    let spare = log[3];
    let used = log[5];
    Some(Health {
        // Whole Kelvin. Windows and the drive vendors convert with 273, not 273.15.
        temperature: (200..=450).contains(&kelvin).then(|| f32::from(kelvin) - 273.0),
        // Wear may exceed 100 % of the rated endurance.
        health: f32::from(100u8.saturating_sub(used)),
        spare: (spare <= 100).then_some(f32::from(spare)),
        // One data unit is 1000 blocks of 512 bytes.
        written: (counter(48) * 512_000.0 / 1e12) as f32,
        hours: counter(128) as f32,
        unsafe_shutdowns: counter(144) as f32,
        media_errors: counter(160) as f32,
    })
}

/// Request and reply share one layout: two `u32`, the protocol block, then the log page.
const PROTOCOL_OFFSET: usize = offset_of!(STORAGE_PROTOCOL_DATA_DESCRIPTOR, ProtocolSpecificData);
const PROTOCOL_SIZE: usize = size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>();
const LOG_OFFSET: usize = PROTOCOL_OFFSET + PROTOCOL_SIZE;

fn health_request() -> [u8; LOG_OFFSET + HEALTH_LOG_SIZE] {
    let mut request = [0; LOG_OFFSET + HEALTH_LOG_SIZE];
    let mut put = |offset: usize, value: u32| {
        request[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    };
    put(0, StorageDeviceProtocolSpecificProperty.0 as u32);
    put(4, PropertyStandardQuery.0 as u32);
    let field = |offset: usize| PROTOCOL_OFFSET + offset;
    type Protocol = STORAGE_PROTOCOL_SPECIFIC_DATA;
    put(field(offset_of!(Protocol, ProtocolType)), ProtocolTypeNvme.0 as u32);
    put(field(offset_of!(Protocol, DataType)), NVMeDataTypeLogPage.0 as u32);
    put(field(offset_of!(Protocol, ProtocolDataRequestValue)), HEALTH_LOG_ID);
    // The sub values stay 0. The first one is the offset into the log page, not a namespace.
    put(field(offset_of!(Protocol, ProtocolDataOffset)), PROTOCOL_SIZE as u32);
    put(field(offset_of!(Protocol, ProtocolDataLength)), HEALTH_LOG_SIZE as u32);
    request
}

fn query_health(handle: &OwnedHandle) -> Option<Vec<u8>> {
    let request = health_request();
    let mut reply = vec![0; request.len()];
    let returned = control(handle, IOCTL_STORAGE_QUERY_PROPERTY, &request, &mut reply)?;
    reply.truncate(returned);
    Some(reply)
}

fn health_log(reply: &[u8]) -> Option<&[u8; HEALTH_LOG_SIZE]> {
    type Protocol = STORAGE_PROTOCOL_SPECIFIC_DATA;
    let offset = u32_at(reply, PROTOCOL_OFFSET + offset_of!(Protocol, ProtocolDataOffset))?;
    let length = u32_at(reply, PROTOCOL_OFFSET + offset_of!(Protocol, ProtocolDataLength))?;
    if (length as usize) < HEALTH_LOG_SIZE {
        return None;
    }
    reply.get(PROTOCOL_OFFSET.checked_add(offset as usize)?..)?.first_chunk()
}

/// Model name if the drive is a fixed NVMe drive. USB enclosures report the USB bus.
fn nvme_model(descriptor: &[u8]) -> Option<String> {
    type Descriptor = STORAGE_DEVICE_DESCRIPTOR;
    let bus = u32_at(descriptor, offset_of!(Descriptor, BusType))?;
    let removable = *descriptor.get(offset_of!(Descriptor, RemovableMedia))?;
    if bus != BusTypeNvme.0 as u32 || removable != 0 {
        return None;
    }
    let text = |field: usize| {
        let start = u32_at(descriptor, field).filter(|offset| *offset != 0)? as usize;
        let bytes = descriptor.get(start..)?.split(|byte| *byte == 0).next()?;
        let text = String::from_utf8_lossy(bytes).trim().to_owned();
        (!text.is_empty()).then_some(text)
    };
    // NVMe drives carry the vendor in the product text and leave the vendor field empty.
    Some(text(offset_of!(Descriptor, ProductIdOffset)).unwrap_or_else(|| "NVMe".to_owned()))
}

/// Warning composite temperature (WCTEMP) of the drive, already in Celsius.
fn warning_temperature(descriptor: &[u8]) -> Option<f32> {
    let offset = offset_of!(STORAGE_TEMPERATURE_DATA_DESCRIPTOR, WarningTemperature);
    let bytes = descriptor.get(offset..offset + 2)?;
    let celsius = i16::from_le_bytes([bytes[0], bytes[1]]);
    // "Not reported" arrives as 0 or as a large negative number.
    (1..=150).contains(&celsius).then_some(f32::from(celsius))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    bytes.get(offset..)?.first_chunk().map(|chunk| u32::from_le_bytes(*chunk))
}

fn open(path: &str) -> Option<OwnedHandle> {
    let handle = unsafe {
        CreateFileW(
            &HSTRING::from(path),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .ok()?;
    Some(unsafe { OwnedHandle::from_raw_handle(handle.0) })
}

/// Returns the number of bytes written to `output`.
fn control(handle: &OwnedHandle, code: u32, input: &[u8], output: &mut [u8]) -> Option<usize> {
    let mut returned = 0;
    unsafe {
        DeviceIoControl(
            HANDLE(handle.as_raw_handle()),
            code,
            (!input.is_empty()).then_some(input.as_ptr().cast::<c_void>()),
            input.len() as u32,
            Some(output.as_mut_ptr().cast()),
            output.len() as u32,
            Some(&mut returned),
            None,
        )
    }
    .ok()?;
    Some(returned as usize)
}

fn query_property(handle: &OwnedHandle, property: STORAGE_PROPERTY_ID) -> Option<Vec<u8>> {
    // STORAGE_PROPERTY_QUERY: property, query type, one padded byte of parameters.
    let mut query = [0; 12];
    query[..4].copy_from_slice(&property.0.to_le_bytes());
    query[4..8].copy_from_slice(&PropertyStandardQuery.0.to_le_bytes());
    let mut reply = vec![0; 1024];
    let returned = control(handle, IOCTL_STORAGE_QUERY_PROPERTY, &query, &mut reply)?;
    reply.truncate(returned);
    Some(reply)
}

/// Kernel counters of the partition manager. Does not reach the drive.
fn disk_performance(handle: &OwnedHandle) -> Option<DISK_PERFORMANCE> {
    let mut reply = [0; size_of::<DISK_PERFORMANCE>()];
    let returned = control(handle, IOCTL_DISK_PERFORMANCE, &[], &mut reply)?;
    // Plain integers, every bit pattern is valid.
    (returned == reply.len())
        .then(|| unsafe { reply.as_ptr().cast::<DISK_PERFORMANCE>().read_unaligned() })
}

/// Letters of all fixed volumes with the numbers of the disks they are on.
fn volumes() -> Vec<(char, Vec<u32>)> {
    const DRIVE_FIXED: u32 = 3;
    let mask = unsafe { GetLogicalDrives() };
    ('A'..='Z')
        .enumerate()
        .filter(|(bit, _)| mask & (1 << bit) != 0)
        .filter_map(|(_, letter)| {
            let root = HSTRING::from(format!(r"{letter}:\"));
            if unsafe { GetDriveTypeW(&root) } != DRIVE_FIXED {
                return None;
            }
            let handle = open(&format!(r"\\.\{letter}:"))?;
            let mut reply = [0; 1024];
            let returned = control(&handle, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut reply)?;
            Some((letter, disk_numbers(&reply[..returned])))
        })
        .collect()
}

fn disk_numbers(extents: &[u8]) -> Vec<u32> {
    let count = u32_at(extents, 0).unwrap_or(0) as usize;
    let list = extents.get(offset_of!(VOLUME_DISK_EXTENTS, Extents)..).unwrap_or_default();
    let (entries, _) = list.as_chunks::<{ size_of::<DISK_EXTENT>() }>();
    entries
        .iter()
        .take(count)
        .filter_map(|extent| u32_at(extent, offset_of!(DISK_EXTENT, DiskNumber)))
        .collect()
}

fn windows_letter() -> Option<char> {
    let mut path = [0; 260];
    let length = unsafe { GetSystemWindowsDirectoryW(Some(&mut path)) } as usize;
    let letter = char::from_u32(u32::from(*path.get(..length)?.first()?))?;
    letter.is_ascii_alphabetic().then(|| letter.to_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() <= b.abs() * 1e-5
    }

    /// Health log as the specification lays it out.
    fn sample_log() -> [u8; 512] {
        let mut log = [0; 512];
        log[1..3].copy_from_slice(&318u16.to_le_bytes()); // composite temperature
        log[3] = 100; // available spare
        log[4] = 10; // spare threshold
        log[5] = 6; // percentage used
        let mut counter = |offset: usize, value: u128| {
            log[offset..offset + 16].copy_from_slice(&value.to_le_bytes())
        };
        counter(32, 75_218_895); // data units read
        counter(48, 70_978_206); // data units written
        counter(128, 5_300); // power on hours
        counter(144, 21); // unsafe shutdowns
        counter(160, 3); // media errors
        log
    }

    #[test]
    fn converts_the_health_log() {
        let health = parse_health(&sample_log()).unwrap();
        assert_eq!(health.temperature, Some(45.0));
        assert_eq!(health.health, 94.0);
        assert_eq!(health.spare, Some(100.0));
        assert!(close(health.written, 36.340_84), "{}", health.written);
        assert_eq!(health.hours, 5300.0);
        assert_eq!(health.unsafe_shutdowns, 21.0);
        assert_eq!(health.media_errors, 3.0);
    }

    #[test]
    fn uses_all_128_bits_of_a_counter() {
        let mut log = sample_log();
        log[128..144].copy_from_slice(&(1u128 << 64).to_le_bytes());
        log[160..176].copy_from_slice(&(1u128 << 127).to_le_bytes());
        let health = parse_health(&log).unwrap();
        assert_eq!(health.hours, 2f32.powi(64));
        assert_eq!(health.media_errors, 2f32.powi(127));
    }

    #[test]
    fn rejects_values_outside_the_specification() {
        assert_eq!(parse_health(&[0; 512]), None);
        assert_eq!(parse_health(&[0xFF; 512]), None);

        let mut log = sample_log();
        log[1..3].fill(0);
        log[3] = 0xFF;
        log[5] = 130;
        let health = parse_health(&log).unwrap();
        assert_eq!(health.temperature, None);
        assert_eq!(health.spare, None);
        assert_eq!(health.health, 0.0);
    }

    #[test]
    fn health_request_matches_the_documented_layout() {
        let request = health_request();
        assert_eq!(request.len(), 560);
        let words: Vec<u32> = (0..12).map(|i| u32_at(&request, i * 4).unwrap()).collect();
        assert_eq!(words, [50, 0, 3, 2, 2, 0, 40, 512, 0, 0, 0, 0]);
        assert!(request[48..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn finds_the_log_only_in_a_complete_reply() {
        let mut reply = health_request().to_vec();
        reply[48..].copy_from_slice(&sample_log());
        assert_eq!(health_log(&reply), Some(&sample_log()));
        assert_eq!(health_log(&reply[..559]), None);
        assert_eq!(health_log(&[]), None);

        let mut short = reply.clone();
        short[28..32].copy_from_slice(&16u32.to_le_bytes());
        assert_eq!(health_log(&short), None);
        reply[24..28].fill(0xFF);
        assert_eq!(health_log(&reply), None);
    }

    fn counters(time: i64, idle: i64, read: i64, written: i64) -> DISK_PERFORMANCE {
        DISK_PERFORMANCE {
            BytesRead: read,
            BytesWritten: written,
            ReadTime: 0,
            WriteTime: 0,
            IdleTime: idle,
            ReadCount: 0,
            WriteCount: 0,
            QueueDepth: 0,
            SplitCount: 0,
            QueryTime: time,
            StorageDeviceNumber: 0,
            StorageManagerName: [0; 8],
        }
    }

    #[test]
    fn rates_use_the_elapsed_time() {
        let old = counters(1_000, 500, 0, 7);
        let new = counters(20_001_000, 15_000_500, 300_000_000, 50_000_007);
        let activity = activity(&old, &new).unwrap();
        assert_eq!(activity, Activity { read: 150.0, write: 25.0, load: 25.0 });
    }

    #[test]
    fn idle_drive_has_zero_load() {
        let new = counters(10_000_000, 10_000_900, 0, 0);
        let expected = Activity { read: 0.0, write: 0.0, load: 0.0 };
        assert_eq!(activity(&counters(0, 0, 0, 0), &new), Some(expected));
    }

    #[test]
    fn implausible_counters_give_no_activity() {
        let old = counters(100_000_000, 1_000, 1_000, 1_000);
        // Same time, clock set back, standby, reset counters, clock changed.
        for new in [
            counters(100_000_000, 1_000, 1_000, 1_000),
            counters(90_000_000, 1_000, 1_000, 1_000),
            counters(100_000_000 + MAX_INTERVAL + 1, 2_000, 1_000, 1_000),
            counters(110_000_000, 1_000, 0, 1_000),
            counters(110_000_000, 0, 1_000, 1_000),
            counters(110_000_000, 30_000_000, 1_000, 1_000),
        ] {
            assert_eq!(activity(&old, &new), None, "{new:?}");
        }
    }

    fn descriptor(bus: u32, removable: u8, product: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0; 40];
        bytes[10] = removable;
        bytes[16..20].copy_from_slice(&40u32.to_le_bytes());
        bytes[28..32].copy_from_slice(&bus.to_le_bytes());
        bytes.extend_from_slice(product);
        bytes
    }

    #[test]
    fn accepts_only_fixed_nvme_drives() {
        let model = nvme_model(&descriptor(17, 0, b"Samsung SSD 990 PRO 1TB  \0rest"));
        assert_eq!(model.as_deref(), Some("Samsung SSD 990 PRO 1TB"));
        assert_eq!(nvme_model(&descriptor(7, 0, b"USB\0")), None);
        assert_eq!(nvme_model(&descriptor(17, 1, b"Card\0")), None);
        assert_eq!(nvme_model(&descriptor(17, 0, b"")).as_deref(), Some("NVMe"));
        assert_eq!(nvme_model(&[]), None);
    }

    /// Start of the reply of a Samsung 990 PRO.
    #[test]
    fn reads_the_warning_temperature() {
        let mut reply = [0x28, 0, 0, 0, 0x48, 0, 0, 0, 0x55, 0, 0x52, 0, 3, 0];
        assert_eq!(warning_temperature(&reply), Some(82.0));
        reply[10..12].copy_from_slice(&i16::MIN.to_le_bytes());
        assert_eq!(warning_temperature(&reply), None);
        reply[10..12].fill(0);
        assert_eq!(warning_temperature(&reply), None);
        assert_eq!(warning_temperature(&reply[..11]), None);
    }

    #[test]
    fn lists_every_disk_of_a_volume() {
        let mut reply = vec![0; 8 + 2 * 24];
        reply[0] = 2;
        reply[8] = 4;
        reply[8 + 24] = 1;
        assert_eq!(disk_numbers(&reply), [4, 1]);
        assert_eq!(disk_numbers(&reply[..32]), [4]);
        assert_eq!(disk_numbers(&[]), [] as [u32; 0]);
    }

    #[test]
    fn values_are_in_channel_order() {
        let reading = Reading {
            warning_temperature: Some(82.0),
            activity: Some(Activity { read: 1.0, write: 2.0, load: 3.0 }),
            health: parse_health(&sample_log()),
        };
        let values = reading.values();
        let value = |id: &str| values[VALUES.iter().position(|v| v.0 == id).unwrap()].unwrap();
        assert_eq!((value("temp"), value("temp.limit")), (45.0, 82.0));
        assert_eq!((value("read"), value("write"), value("load")), (1.0, 2.0, 3.0));
        assert_eq!((value("health"), value("spare")), (94.0, 100.0));
        assert!(close(value("written"), 36.340_84));
        assert_eq!((value("hours"), value("errors")), (5300.0, 3.0));
        assert_eq!(value("unsafe_shutdowns"), 21.0);
    }

    #[test]
    fn every_drive_has_its_own_channels() {
        let ids: Vec<String> = channels(2).into_iter().map(|channel| channel.id).collect();
        assert_eq!(ids.len(), 2 * VALUES.len());
        assert_eq!(ids[0], "ssd.1.temp");
        assert_eq!(ids[VALUES.len() + 1], "ssd.2.temp.limit");
        assert!(channels(0).is_empty());
    }

    /// Prints values, averages and timings for a comparison with `Get-Counter`.
    #[test]
    #[ignore = "needs hardware"]
    fn reads_real_drives() {
        use std::time::{Duration, Instant};
        const SAMPLES: usize = 20;

        let start = Instant::now();
        let mut monitor = SsdMonitor::new();
        println!("new {:?}, drives {:?}", start.elapsed(), monitor.drives());
        assert!(!monitor.drives().is_empty());

        let mut out = vec![None; monitor.channels().len()];
        let mut sums = vec![0.0; out.len()];
        let mut times = Vec::new();
        for sample in 0..=SAMPLES {
            out.fill(None);
            let start = Instant::now();
            monitor.read(Earlier { channels: &[], values: &[] }, &mut out);
            times.push(start.elapsed());
            for (index, value) in out.iter().enumerate() {
                let (id, ..) = VALUES[index % VALUES.len()];
                let first_rate = sample == 0 && matches!(id, "read" | "write" | "load");
                let present = index / VALUES.len() < monitor.drives().len();
                assert_eq!(value.is_some(), present && !first_rate, "{id} in sample {sample}");
                if sample > 0 {
                    sums[index] += value.unwrap_or(0.0) / SAMPLES as f32;
                }
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        for ((channel, value), average) in monitor.channels().iter().zip(&out).zip(&sums) {
            println!("{} {value:?} average {average}", channel.id);
        }
        times.sort();
        println!(
            "read min {:?} median {:?} max {:?}",
            times[0],
            times[SAMPLES / 2],
            times[SAMPLES]
        );

        for (device, drive) in monitor.devices.iter().zip(&monitor.drives) {
            let median = |query: &dyn Fn()| {
                let mut times: Vec<Duration> = (0..5)
                    .map(|_| {
                        std::thread::sleep(Duration::from_secs(1));
                        let start = Instant::now();
                        query();
                        start.elapsed()
                    })
                    .collect();
                times.sort();
                times[2]
            };
            let counters = median(&|| assert!(disk_performance(&device.handle).is_some()));
            let health = median(&|| assert!(query_health(&device.handle).is_some()));
            println!("{}: counters {counters:?}, health log {health:?}", drive.model);
        }
    }
}
