// Program icon: scale with a mark and a limit, like in the panels. Also used by the build
// script for the icon of the executable, therefore without any other dependency.

type Colour = [u8; 3];

/// Square icon as RGBA with straight alpha.
pub fn pixels(size: u32, warning: bool) -> Vec<u8> {
    const SAMPLES: u32 = 4;
    let mut image = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let mut sum = [0u32; 3];
            let mut covered = 0;
            for sample in 0..SAMPLES * SAMPLES {
                let at = |pixel: u32, step: u32| {
                    (pixel as f32 + (step as f32 + 0.5) / SAMPLES as f32) / size as f32
                };
                let colour = colour_at(at(x, sample % SAMPLES), at(y, sample / SAMPLES), warning);
                if let Some(colour) = colour {
                    covered += 1;
                    for (sum, part) in sum.iter_mut().zip(colour) {
                        *sum += u32::from(part);
                    }
                }
            }
            image.extend(sum.map(|sum| (sum / covered.max(1)) as u8));
            image.push((covered * 255 / (SAMPLES * SAMPLES)) as u8);
        }
    }
    image
}

/// Coordinates from 0 to 1. `None` is transparent.
fn colour_at(x: f32, y: f32, warning: bool) -> Option<Colour> {
    const DARK: Colour = [0x1b, 0x1b, 0x1b];
    const GREY: Colour = [0x8a, 0x8a, 0x8a];
    const LIGHT: Colour = [0xf3, 0xf3, 0xf3];
    const ACCENT: Colour = [0x60, 0xcd, 0xff];
    const WARN: Colour = [0xff, 0xb4, 0x54];
    const RADIUS: f32 = 0.2;

    let corner = |v: f32| (RADIUS - v).max(v - (1.0 - RADIUS)).max(0.0);
    if corner(x).hypot(corner(y)) > RADIUS {
        return None;
    }
    let (ground, scale, mark, limit) =
        if warning { (WARN, DARK, DARK, DARK) } else { (DARK, GREY, ACCENT, LIGHT) };
    let between = |v: f32, from: f32, to: f32| v >= from && v < to;
    Some(if between(x, 0.5, 0.66) && between(y, 0.19, 0.81) {
        mark
    } else if between(x, 0.76, 0.83) && between(y, 0.25, 0.75) {
        limit
    } else if between(x, 0.13, 0.5) && between(y, 0.42, 0.58) {
        scale
    } else {
        ground
    })
}
