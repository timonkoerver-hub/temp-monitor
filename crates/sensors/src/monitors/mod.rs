//! One file per hardware area. Each implements [`crate::model::Monitor`].

pub mod board;
pub mod cpu;
pub mod gpu;
pub mod psu;
pub mod ssd;

/// Values of MSI Afterburner by source id, layout from `MAHMSharedMemory.h`.
#[cfg(test)]
fn afterburner() -> Option<(u32, std::collections::HashMap<u32, f32>)> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Memory::{
        FILE_MAP_READ, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile,
    };
    unsafe {
        let handle =
            OpenFileMappingW(FILE_MAP_READ.0, false, windows::core::w!("MAHMSharedMemory")).ok()?;
        let view = MapViewOfFile(handle, FILE_MAP_READ, 0, 0, 0);
        if view.Value.is_null() {
            let _ = CloseHandle(handle);
            return None;
        }
        let word =
            |offset: usize| view.Value.cast::<u8>().add(offset).cast::<u32>().read_unaligned();
        let (header, count, size) = (word(8) as usize, word(12) as usize, word(16) as usize);
        let values = (0..count)
            .map(|index| header + index * size)
            .map(|entry| (word(entry + 1320), f32::from_bits(word(entry + 1300))))
            .collect();
        let time = word(20);
        let _ = UnmapViewOfFile(view);
        let _ = CloseHandle(handle);
        Some((time, values))
    }
}
