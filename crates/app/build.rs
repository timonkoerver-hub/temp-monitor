use std::path::Path;
use std::{env, fs};

#[path = "src/icon.rs"]
mod icon;

fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/main.slint", config).expect("UI does not compile");

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon.rs");
    let path = Path::new(&env::var_os("OUT_DIR").unwrap()).join("app.res");
    // An empty resource marks the 32-bit format.
    let resources = [resource(0, 0, &[]), icon_resources(), version_resource()].concat();
    fs::write(&path, resources).expect("resources cannot be written");
    println!("cargo:rustc-link-arg-bins={}", path.display());
}

/// Icon of the executable as a compiled resource file, which the linker accepts directly.
/// Layout: `RESOURCEHEADER`, `GRPICONDIR` and `BITMAPINFOHEADER` in the Windows documentation.
fn icon_resources() -> Vec<u8> {
    const ICON: u16 = 3;
    const GROUP_ICON: u16 = 14;
    const SIZES: [u32; 6] = [16, 20, 24, 32, 48, 256];

    let mut file = Vec::new();
    let mut group = [0u16, 1, SIZES.len() as u16].map(u16::to_le_bytes).concat();
    for (id, size) in (1..).zip(SIZES) {
        let bitmap = bitmap(size);
        // 256 is written as 0.
        group.extend([size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
        group.extend((bitmap.len() as u32).to_le_bytes());
        group.extend(u16::to_le_bytes(id));
        file.extend(resource(ICON, id, &bitmap));
    }
    file.extend(resource(GROUP_ICON, 1, &group));
    file
}

/// Name and version that Windows shows in the prompt for administrator rights, in the Task
/// Manager and in the properties of the file. The setup reads the version from here.
/// Layout: `VS_VERSIONINFO` in the Windows documentation.
fn version_resource() -> Vec<u8> {
    const VERSION: u16 = 16;
    const SIGNATURE: u32 = 0xFEEF_04BD;
    const WINDOWS_32: u32 = 0x4_0004;
    const APPLICATION: u32 = 1;
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let part = |name: &str| env::var(name).unwrap().parse::<u32>().unwrap();
    let high = part("CARGO_PKG_VERSION_MAJOR") << 16 | part("CARGO_PKG_VERSION_MINOR");
    let low = part("CARGO_PKG_VERSION_PATCH") << 16;
    let fixed =
        [SIGNATURE, 0x1_0000, high, low, high, low, 0x3F, 0, WINDOWS_32, APPLICATION, 0, 0, 0];

    let texts = [
        ("FileDescription", "Temp Monitor"),
        ("ProductName", "Temp Monitor"),
        ("FileVersion", version.as_str()),
        ("ProductVersion", version.as_str()),
        ("LegalCopyright", "MIT License"),
        ("OriginalFilename", "temp-monitor.exe"),
    ];
    let texts: Vec<Vec<u8>> = texts
        .into_iter()
        .map(|(name, text)| {
            let words = wide(text);
            version_block(name, words.len() as u16 / 2, true, &words, &[])
        })
        .collect();
    // US English, Unicode.
    let table = version_block("040904B0", 0, true, &[], &texts);
    let strings = version_block("StringFileInfo", 0, true, &[], &[table]);
    let translation = [0x0409u16, 1200].map(u16::to_le_bytes).concat();
    let translation = version_block("Translation", 4, false, &translation, &[]);
    let languages = version_block("VarFileInfo", 0, true, &[], &[translation]);
    let fixed = fixed.map(u32::to_le_bytes).concat();
    let data = [strings, languages];
    resource(VERSION, 1, &version_block("VS_VERSION_INFO", 52, false, &fixed, &data))
}

/// `length` counts UTF-16 units for texts and bytes for everything else.
fn version_block(
    name: &str,
    length: u16,
    text: bool,
    value: &[u8],
    children: &[Vec<u8>],
) -> Vec<u8> {
    let mut block = [0, length, u16::from(text)].map(u16::to_le_bytes).concat();
    block.extend(wide(name));
    for part in std::iter::once(value).chain(children.iter().map(Vec::as_slice)) {
        block.resize(block.len().next_multiple_of(4), 0);
        block.extend(part);
    }
    let size = block.len() as u16;
    block[..2].copy_from_slice(&size.to_le_bytes());
    block
}

/// UTF-16 with a final zero.
fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

fn resource(kind: u16, id: u16, data: &[u8]) -> Vec<u8> {
    const HEADER_SIZE: u32 = 32;
    let mut entry = [data.len() as u32, HEADER_SIZE].map(u32::to_le_bytes).concat();
    // 0xFFFF: a number follows instead of a name. The rest are version, flags and language.
    entry.extend([0xFFFF, kind, 0xFFFF, id, 0, 0, 0, 0, 0, 0, 0, 0].map(u16::to_le_bytes).concat());
    entry.extend(data);
    entry.resize(entry.len().next_multiple_of(4), 0);
    entry
}

fn bitmap(size: u32) -> Vec<u8> {
    const HEADER_SIZE: u32 = 40;
    // The height counts the colours and the mask.
    let mut data = [HEADER_SIZE, size, size * 2].map(u32::to_le_bytes).concat();
    data.extend([1u16, 32].map(u16::to_le_bytes).concat());
    data.extend([0; 24]);
    let pixels = icon::pixels(size, false);
    for row in pixels.chunks(size as usize * 4).rev() {
        for pixel in row.chunks(4) {
            data.extend([pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
    }
    // Empty mask, one bit per pixel. The transparency is in the colours.
    let mask_row = size.div_ceil(32) * 4;
    data.resize(data.len() + (mask_row * size) as usize, 0);
    data
}
