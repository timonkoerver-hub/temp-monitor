//! Frame rates from RivaTuner Statistics Server and text output to its in-game overlay.
//!
//! Layout: `RTSSSharedMemory.h` from the RTSS SDK, version 2.x. RTSS can start and stop at any
//! time, so the shared memory is opened for each access instead of being kept open.

use std::collections::VecDeque;
use std::mem::offset_of;
use std::sync::atomic::{AtomicI32, Ordering};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Memory::{
    FILE_MAP_ALL_ACCESS, FILE_MAP_READ, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS,
    MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, VirtualQuery,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::core::w;

const SIGNATURE: u32 = u32::from_be_bytes(*b"RTSS");
const FRAME_TIMES: usize = 1024;
/// Frames older than this many milliseconds no longer belong to a running game.
const STALE_AFTER: u32 = 2000;
/// Period for average and low values.
const WINDOW_MICROSECONDS: u64 = 60_000_000;

#[repr(C)]
struct Header {
    signature: u32,
    version: u32,
    app_entry_size: u32,
    app_array_offset: u32,
    app_array_len: u32,
    osd_entry_size: u32,
    osd_array_offset: u32,
    osd_array_len: u32,
    osd_frame: u32,
    busy: i32,
    desktop_capture: [u32; 6],
    last_foreground_app: u32,
    last_foreground_process: u32,
}

/// Leading part of an application entry, up to the frame time buffer.
#[repr(C)]
struct AppEntry {
    process_id: u32,
    name: [u8; 260],
    flags: u32,
    time0: u32,
    time1: u32,
    frames: u32,
    frame_time: u32,
    statistics: [u32; 8],
    osd: [u32; 5],
    screen_capture_flags: u32,
    screen_capture_path: [u8; 260],
    osd_background: u32,
    video_capture_flags: u32,
    video_capture_path: [u8; 260],
    video_capture: [u32; 10],
    frame_time_statistics: [u32; 4],
    frame_times: [u32; FRAME_TIMES],
    frame_time_position: u32,
}

const OSD_OWNER: usize = 256;
const OSD_TEXT: usize = 512;
const OSD_TEXT_LEN: usize = 4096;
const OWNER: &[u8] = b"TempMonitor\0";

/// Bounds-checked access. RTSS changes the memory while we read, therefore no references
/// into it are created.
#[derive(Clone, Copy)]
struct View {
    start: *mut u8,
    len: usize,
}

impl View {
    fn address(&self, offset: usize, size: usize) -> Option<*mut u8> {
        (offset.checked_add(size)? <= self.len).then(|| unsafe { self.start.add(offset) })
    }

    fn u32(&self, offset: usize) -> Option<u32> {
        self.address(offset, 4).map(|p| unsafe { p.cast::<u32>().read_unaligned() })
    }

    fn bytes(&self, offset: usize, len: usize) -> Option<Vec<u8>> {
        let source = self.address(offset, len)?;
        let mut copy = vec![0u8; len];
        unsafe { std::ptr::copy_nonoverlapping(source, copy.as_mut_ptr(), len) };
        Some(copy)
    }

    fn write(&self, offset: usize, data: &[u8]) -> Option<()> {
        let target = self.address(offset, data.len())?;
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), target, data.len()) };
        Some(())
    }

    fn entry(&self, array: usize, count: usize, size: usize, index: usize) -> Option<usize> {
        let array = self.u32(array)? as usize;
        let count = self.u32(count)? as usize;
        let size = self.u32(size)? as usize;
        (index < count).then(|| array.checked_add(index.checked_mul(size)?)).flatten()
    }

    fn app(&self, index: usize) -> Option<usize> {
        self.entry(
            offset_of!(Header, app_array_offset),
            offset_of!(Header, app_array_len),
            offset_of!(Header, app_entry_size),
            index,
        )
    }

    fn osd(&self, index: usize) -> Option<usize> {
        self.entry(
            offset_of!(Header, osd_array_offset),
            offset_of!(Header, osd_array_len),
            offset_of!(Header, osd_entry_size),
            index,
        )
    }
}

struct Mapping {
    handle: HANDLE,
    address: MEMORY_MAPPED_VIEW_ADDRESS,
    view: View,
}

impl Mapping {
    /// `None` if RTSS is not running or has an incompatible version.
    fn open(write: bool) -> Option<Self> {
        unsafe {
            let access = if write { FILE_MAP_ALL_ACCESS } else { FILE_MAP_READ };
            let handle = OpenFileMappingW(access.0, false, w!("RTSSSharedMemoryV2")).ok()?;
            let address = MapViewOfFile(handle, access, 0, 0, 0);
            let mut info = MEMORY_BASIC_INFORMATION::default();
            if !address.Value.is_null() {
                VirtualQuery(Some(address.Value), &mut info, size_of_val(&info));
            }
            let view = View { start: address.Value.cast(), len: info.RegionSize };
            let mapping = Self { handle, address, view };
            let version = view.u32(offset_of!(Header, version))?;
            // The foreground application is known since version 2.16.
            (view.u32(0)? == SIGNATURE && version >> 16 == 2 && version & 0xFFFF >= 16)
                .then_some(mapping)
        }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe {
            if !self.address.Value.is_null() {
                let _ = UnmapViewOfFile(self.address);
            }
            let _ = CloseHandle(self.handle);
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrameStats {
    pub application: String,
    pub frames_per_second: f32,
    pub frame_time_ms: f32,
    pub average: Option<f32>,
    /// Frame rate of the slowest 1 % of all frames in the last 60 seconds.
    pub low_1_percent: Option<f32>,
    /// Frame rate of the slowest 0.1 %. Needs at least 1000 frames.
    pub low_01_percent: Option<f32>,
}

/// Frame rate of the game in the foreground.
#[derive(Default)]
pub struct FrameCounter {
    process_id: u32,
    position: usize,
    window: VecDeque<u32>,
    window_time: u64,
}

impl FrameCounter {
    /// Call once per second. `None` if no game is running or RTSS is not active.
    pub fn read(&mut self) -> Option<FrameStats> {
        let stats = Mapping::open(false)
            .and_then(|mapping| self.read_view(mapping.view, unsafe { GetTickCount() }));
        if stats.is_none() {
            *self = Self::default();
        }
        stats
    }

    fn read_view(&mut self, view: View, now: u32) -> Option<FrameStats> {
        let index = view.u32(offset_of!(Header, last_foreground_app))? as usize;
        let process_id = view.u32(offset_of!(Header, last_foreground_process))?;
        let entry = view.app(index)?;
        let field = |offset: usize| view.u32(entry + offset);
        if process_id == 0 || field(offset_of!(AppEntry, process_id))? != process_id {
            return None;
        }
        let time0 = field(offset_of!(AppEntry, time0))?;
        let time1 = field(offset_of!(AppEntry, time1))?;
        let period = time1.wrapping_sub(time0);
        if time0 == 0 || period == 0 || now.wrapping_sub(time1) > STALE_AFTER {
            return None;
        }

        let position = field(offset_of!(AppEntry, frame_time_position))? as usize % FRAME_TIMES;
        if self.process_id != process_id {
            *self = Self { process_id, position, ..Self::default() };
        }
        while self.position != position {
            let offset = offset_of!(AppEntry, frame_times) + self.position * 4;
            self.push(field(offset)?);
            self.position = (self.position + 1) % FRAME_TIMES;
        }

        let name = view.bytes(entry + offset_of!(AppEntry, name), 260)?;
        let name = name.split(|b| *b == 0).next().unwrap_or_default();
        let name = String::from_utf8_lossy(name);
        Some(FrameStats {
            application: name.rsplit('\\').next().unwrap_or_default().to_owned(),
            frames_per_second: 1000.0 * field(offset_of!(AppEntry, frames))? as f32 / period as f32,
            frame_time_ms: field(offset_of!(AppEntry, frame_time))? as f32 / 1000.0,
            average: (self.window_time > 0)
                .then(|| (self.window.len() as f64 * 1e6 / self.window_time as f64) as f32),
            low_1_percent: self.low(100),
            low_01_percent: self.low(1000),
        })
    }

    fn push(&mut self, frame_time: u32) {
        if frame_time == 0 {
            return;
        }
        self.window.push_back(frame_time);
        self.window_time += u64::from(frame_time);
        while self.window_time > WINDOW_MICROSECONDS && self.window.len() > 1 {
            self.window_time -= u64::from(self.window.pop_front().unwrap_or_default());
        }
    }

    /// Frame rate over the slowest `1 / divisor` of all frames.
    fn low(&self, divisor: usize) -> Option<f32> {
        let count = self.window.len() / divisor;
        if count == 0 {
            return None;
        }
        let mut times: Vec<u32> = self.window.iter().copied().collect();
        let (_, _, _) = times.select_nth_unstable_by(count - 1, |a, b| b.cmp(a));
        let total: u64 = times[..count].iter().map(|t| u64::from(*t)).sum();
        Some((count as f64 * 1e6 / total as f64) as f32)
    }
}

/// Shows text in the overlay. Returns `false` if RTSS is not running or currently draws.
pub fn show_overlay(text: &str) -> bool {
    Mapping::open(true).and_then(|mapping| write_overlay(mapping.view, text)).is_some()
}

/// Clears the text and gives the slot back to other programs.
pub fn hide_overlay() {
    if let Some(mapping) = Mapping::open(true) {
        let view = mapping.view;
        if let Some(slot) = own_slot(view) {
            view.write(slot + OSD_TEXT, &[0; OSD_TEXT_LEN]);
            view.write(slot + OSD_OWNER, &[0; OWNER.len()]);
            force_redraw(view);
        }
    }
}

/// Slot 0 is reserved for Afterburner.
fn slots(view: View) -> impl Iterator<Item = usize> {
    (1..8).map_while(move |index| view.osd(index))
}

fn own_slot(view: View) -> Option<usize> {
    slots(view)
        .find(|slot| view.bytes(slot + OSD_OWNER, OWNER.len()).is_some_and(|name| name == OWNER))
}

fn write_overlay(view: View, text: &str) -> Option<()> {
    let slot = own_slot(view).or_else(|| {
        let free = slots(view)
            .find(|slot| view.bytes(slot + OSD_OWNER, 1).is_some_and(|name| name == [0]))?;
        view.write(free + OSD_OWNER, OWNER)?;
        Some(free)
    })?;

    // RTSS expects single byte characters. The first 256 code points match Windows-1252 for
    // everything the overlay uses, including the degree sign.
    let mut bytes: Vec<u8> = text
        .chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .take(OSD_TEXT_LEN - 1)
        .collect();
    bytes.push(0);

    let busy = view.address(offset_of!(Header, busy), 4)?;
    let busy = unsafe { AtomicI32::from_ptr(busy.cast()) };
    if busy.fetch_or(1, Ordering::AcqRel) & 1 != 0 {
        return None;
    }
    let written = view.write(slot + OSD_TEXT, &bytes);
    // Must always be released, otherwise the overlay of every program stands still.
    busy.fetch_and(!1, Ordering::AcqRel);
    written?;
    force_redraw(view);
    Some(())
}

fn force_redraw(view: View) {
    let offset = offset_of!(Header, osd_frame);
    if let Some(frame) = view.u32(offset) {
        view.write(offset, &frame.wrapping_add(1).to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APPS: usize = 4096;
    const OSDS: usize = 65536;
    const OSD_SIZE: usize = 5000;

    /// u32 storage keeps the busy flag aligned like in the real mapping.
    struct Memory(Vec<u32>);

    impl Memory {
        fn new() -> Self {
            let memory = Self(vec![0; 40_000]);
            let view = memory.view();
            for (offset, value) in [
                (offset_of!(Header, signature), SIGNATURE),
                (offset_of!(Header, version), 0x0002_0015),
                (offset_of!(Header, app_entry_size), 12_000),
                (offset_of!(Header, app_array_offset), APPS as u32),
                (offset_of!(Header, app_array_len), 2),
                (offset_of!(Header, osd_entry_size), OSD_SIZE as u32),
                (offset_of!(Header, osd_array_offset), OSDS as u32),
                (offset_of!(Header, osd_array_len), 3),
            ] {
                view.write(offset, &value.to_le_bytes()).unwrap();
            }
            memory
        }

        fn view(&self) -> View {
            View { start: self.0.as_ptr().cast_mut().cast(), len: self.0.len() * 4 }
        }

        fn set_app(&self, offset: usize, value: u32) {
            self.view().write(APPS + offset, &value.to_le_bytes()).unwrap();
        }

        fn run_game(&self, frame_times: &[u32]) {
            self.view()
                .write(offset_of!(Header, last_foreground_process), &7u32.to_le_bytes())
                .unwrap();
            self.view()
                .write(APPS + offset_of!(AppEntry, name), b"C:\\Spiele\\test.exe\0")
                .unwrap();
            self.set_app(offset_of!(AppEntry, process_id), 7);
            self.set_app(offset_of!(AppEntry, time0), 10_000);
            self.set_app(offset_of!(AppEntry, time1), 11_000);
            self.set_app(offset_of!(AppEntry, frames), 142);
            self.set_app(offset_of!(AppEntry, frame_time), 7_042);
            for (i, time) in frame_times.iter().enumerate() {
                self.set_app(offset_of!(AppEntry, frame_times) + i * 4, *time);
            }
        }
    }

    #[test]
    fn layout_matches_the_sdk_header() {
        assert_eq!(offset_of!(Header, last_foreground_app), 64);
        assert_eq!(offset_of!(AppEntry, frame_time), 280);
        assert_eq!(offset_of!(AppEntry, frame_times), 924);
        assert_eq!(offset_of!(AppEntry, frame_time_position), 5020);
    }

    #[test]
    fn reads_rate_and_lows() {
        let memory = Memory::new();
        let mut times = [10_000u32; 1000];
        times[500] = 50_000;
        memory.run_game(&times);
        let mut counter = FrameCounter::default();
        let first = counter.read_view(memory.view(), 11_500).unwrap();
        assert_eq!(first.application, "test.exe");
        assert_eq!(first.frames_per_second, 142.0);
        assert_eq!(first.frame_time_ms, 7.042);
        assert_eq!(first.low_1_percent, None);

        memory.set_app(offset_of!(AppEntry, frame_time_position), 1000);
        let second = counter.read_view(memory.view(), 11_500).unwrap();
        // Slowest ten frames: one with 50 ms and nine with 10 ms, together 140 ms.
        assert!((second.low_1_percent.unwrap() - 71.43).abs() < 0.01);
        assert!((second.low_01_percent.unwrap() - 20.0).abs() < 0.01);
    }

    #[test]
    fn ended_game_gives_no_value() {
        let memory = Memory::new();
        memory.run_game(&[]);
        assert!(FrameCounter::default().read_view(memory.view(), 13_001).is_none());
    }

    #[test]
    fn invalid_offsets_stay_inside_the_memory() {
        let memory = Memory::new();
        memory.run_game(&[]);
        let view = memory.view();
        view.write(offset_of!(Header, app_array_offset), &u32::MAX.to_le_bytes()).unwrap();
        assert!(FrameCounter::default().read_view(view, 11_500).is_none());
    }

    #[test]
    fn overlay_uses_a_free_slot_and_releases_the_lock() {
        let memory = Memory::new();
        let view = memory.view();
        view.write(OSDS + OSD_SIZE + OSD_OWNER, b"Other\0").unwrap();
        write_overlay(view, "CPU 83 °C").unwrap();
        let slot = OSDS + 2 * OSD_SIZE;
        assert_eq!(view.bytes(slot + OSD_TEXT, 10).unwrap(), b"CPU 83 \xB0C\0");
        assert_eq!(view.u32(offset_of!(Header, busy)), Some(0));
        assert_eq!(view.u32(offset_of!(Header, osd_frame)), Some(1));
        write_overlay(view, "x").unwrap();
        assert_eq!(view.bytes(slot + OSD_TEXT, 2).unwrap(), b"x\0");
    }

    #[test]
    fn overlay_waits_while_rtss_draws() {
        let memory = Memory::new();
        memory.view().write(offset_of!(Header, busy), &1u32.to_le_bytes()).unwrap();
        assert!(write_overlay(memory.view(), "x").is_none());
        assert_eq!(memory.view().u32(offset_of!(Header, busy)), Some(1));
    }
}
