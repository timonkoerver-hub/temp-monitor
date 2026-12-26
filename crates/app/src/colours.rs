//! Colours of the designs, and what the two colours chosen by the user make of them.
//!
//! The chosen colours carry only hue and saturation. How bright a surface is comes from the
//! design and from dark or light, so that text stays readable whatever the user picks.

use slint::Color;

use crate::Colours;
use crate::settings::{Design, Tint, Tints};

/// Smallest contrast of text, after WCAG 2.1 level AA.
const TEXT: f32 = 4.5;
/// The same for curves, marks and switches.
const GRAPHICS: f32 = 3.0;

/// Colours of a design as it was drawn.
pub fn original(design: Design, light: bool) -> Colours {
    let c = |rgb: u32| Color::from_argb_encoded(0xff00_0000 | rgb);
    match (design, light) {
        (Design::Calm, false) => Colours {
            window: c(0x1b1b1b),
            panel: c(0x262626),
            head: c(0x262626),
            field: c(0x262626),
            raised: c(0x323232),
            edge: c(0x262626),
            base: c(0x474747),
            grid: c(0x323232),
            text: c(0xf3f3f3),
            text2: c(0xbdbdbd),
            text3: c(0x9d9d9d),
            span: c(0x8a8a8a),
            limit: c(0xe0e0e0),
            badge: c(0x60cdff),
            on_badge: c(0x10242e),
            accent: c(0x60cdff),
            on_accent: c(0x10242e),
            trace: c(0x60cdff),
            fill: c(0x323232),
            warn: c(0xffb454),
            on_warn: c(0x1b1b1b),
            warn_ink: c(0xffb454),
            hatch: c(0x474747),
        },
        (Design::Calm, true) => Colours {
            window: c(0xe9e9e9),
            panel: c(0xffffff),
            head: c(0xffffff),
            field: c(0xffffff),
            raised: c(0xefefef),
            edge: c(0xffffff),
            base: c(0xdcdcdc),
            grid: c(0xefefef),
            text: c(0x1a1a1a),
            text2: c(0x454545),
            text3: c(0x636363),
            span: c(0x8f8f8f),
            limit: c(0x1a1a1a),
            badge: c(0x005fb8),
            on_badge: c(0xffffff),
            accent: c(0x005fb8),
            on_accent: c(0xffffff),
            trace: c(0x005fb8),
            fill: c(0xefefef),
            warn: c(0x9a4a00),
            on_warn: c(0xffffff),
            warn_ink: c(0x9a4a00),
            hatch: c(0xdcdcdc),
        },
        (Design::Bench, false) => Colours {
            window: c(0x202326),
            panel: c(0x2b2f33),
            head: c(0x363b40),
            field: c(0x16181a),
            raised: c(0x3b4146),
            edge: c(0x000000),
            base: c(0x4c545a),
            grid: c(0x2c3236),
            text: c(0xf1f3f3),
            text2: c(0xbcc3c8),
            text3: c(0xa9b1b7),
            span: c(0x86a9bd),
            limit: c(0xffb21e),
            badge: c(0x7fc8ec),
            on_badge: c(0x16181a),
            accent: c(0x7fc8ec),
            on_accent: c(0x16181a),
            trace: c(0xe3e8ea),
            fill: c(0x2c3236),
            warn: c(0xffb21e),
            on_warn: c(0x16181a),
            warn_ink: c(0xffb21e),
            hatch: c(0x4a3a14),
        },
        (Design::Bench, true) => Colours {
            window: c(0xcdd2d5),
            panel: c(0xe4e7e9),
            head: c(0xd5dadd),
            field: c(0xf8f9f9),
            raised: c(0xf0f2f3),
            edge: c(0x6b747a),
            base: c(0xa7afb4),
            grid: c(0xdde1e3),
            text: c(0x14181a),
            text2: c(0x3a4349),
            text3: c(0x474f55),
            span: c(0x4b7c96),
            limit: c(0x9a5b00),
            badge: c(0x00608f),
            on_badge: c(0xffffff),
            accent: c(0x00608f),
            on_accent: c(0xffffff),
            trace: c(0x1f282d),
            fill: c(0xdde1e3),
            warn: c(0xffb21e),
            on_warn: c(0x16181a),
            warn_ink: c(0x7d4600),
            hatch: c(0xf4dfae),
        },
        (Design::Racing, false) => Colours {
            window: c(0x1b2a72),
            panel: c(0x0f1745),
            head: c(0x0f1745),
            field: c(0x0a1033),
            raised: c(0x253178),
            edge: c(0x34459a),
            base: c(0x34459a),
            grid: c(0x222d6b),
            text: c(0xf4f6ff),
            text2: c(0xa9b6ea),
            text3: c(0xa9b6ea),
            span: c(0xc9cee8),
            limit: c(0xf4f6ff),
            badge: c(0xffd21f),
            on_badge: c(0x0a1033),
            accent: c(0xffd21f),
            on_accent: c(0x0a1033),
            trace: c(0xffd21f),
            fill: c(0x24306f),
            warn: c(0xd7141a),
            on_warn: c(0xffffff),
            warn_ink: c(0xff7a6e),
            hatch: c(0xc9cee8),
        },
        (Design::Racing, true) => Colours {
            window: c(0xc6cff6),
            panel: c(0xf7f8ff),
            head: c(0xf7f8ff),
            field: c(0xe6eafd),
            raised: c(0xdde3fb),
            edge: c(0x8c9bdc),
            base: c(0xa9b5e8),
            grid: c(0xd5dbf7),
            text: c(0x0b1238),
            text2: c(0x38447f),
            text3: c(0x38447f),
            span: c(0x5a68a8),
            limit: c(0x0b1238),
            badge: c(0xffd21f),
            on_badge: c(0x0a1033),
            accent: c(0x22359a),
            on_accent: c(0xffffff),
            trace: c(0x22359a),
            fill: c(0xc9d2f7),
            warn: c(0xd7141a),
            on_warn: c(0xffffff),
            warn_ink: c(0xad0d13),
            hatch: c(0x7f8bc4),
        },
    }
}

/// Places of the original colours on the wheel: primary, secondary.
pub fn original_tints(design: Design) -> (Tint, Tint) {
    let colours = original(design, false);
    (tint(colours.badge), tint(colours.window))
}

/// Colours of a design with the choice of the user.
pub fn colours(design: Design, light: bool, tints: Tints) -> Colours {
    let mut c = original(design, light);
    if tints == Tints::default() {
        return c;
    }
    if let Some(tint) = tints.secondary {
        for surface in [
            &mut c.window,
            &mut c.panel,
            &mut c.head,
            &mut c.field,
            &mut c.raised,
            &mut c.edge,
            &mut c.base,
            &mut c.grid,
            &mut c.fill,
        ] {
            *surface = surface_in(*surface, tint, light);
        }
        for (ink, strength) in
            [(&mut c.text, 0.01), (&mut c.text2, 0.05), (&mut c.text3, 0.05), (&mut c.span, 0.05)]
        {
            *ink = Lch { chroma: strength * tint.saturation, hue: hue(tint), ..lch(*ink) }.colour();
        }
    }
    if let Some(tint) = tints.primary {
        c.badge = pure(tint);
        c.accent = c.badge;
        c.trace = c.badge;
    }

    let surfaces = [c.window, c.panel, c.head, c.field, c.raised];
    for ink in [&mut c.text, &mut c.text2, &mut c.text3, &mut c.warn_ink] {
        *ink = visible(*ink, &surfaces, TEXT, light);
    }
    for mark in [&mut c.accent, &mut c.trace] {
        *mark = visible(*mark, &surfaces, GRAPHICS, light);
    }
    c.on_accent = text_on(c.accent, c.on_accent);
    c.on_badge = text_on(c.badge, c.on_badge);
    c
}

/// A surface as bright as before, in the hue of the user.
fn surface_in(surface: Color, tint: Tint, light: bool) -> Color {
    let old = lch(surface);
    // White has no room for a hue, and dark surfaces look the more colourful the darker they are.
    let (lightness, strength) = match light {
        true => (old.lightness - 0.05 * tint.saturation, 0.1),
        false => (old.lightness, (0.5 * old.lightness).min(0.16)),
    };
    Lch { lightness, chroma: strength * tint.saturation, hue: hue(tint) }.colour()
}

/// Brighter or darker until the contrast to every surface is high enough.
fn visible(ink: Color, surfaces: &[Color], wanted: f32, light: bool) -> Color {
    let enough = |ink| surfaces.iter().all(|surface| contrast(ink, *surface) >= wanted);
    let mut lch = lch(ink);
    let mut ink = ink;
    while !enough(ink) && (0.0..=1.0).contains(&lch.lightness) {
        lch.lightness += if light { -0.01 } else { 0.01 };
        ink = lch.colour();
    }
    ink
}

/// The colour itself if it can be read, otherwise black or white.
fn text_on(surface: Color, ink: Color) -> Color {
    let (black, white) = (Color::from_rgb_u8(0, 0, 0), Color::from_rgb_u8(255, 255, 255));
    if contrast(ink, surface) >= TEXT {
        ink
    } else if contrast(black, surface) > contrast(white, surface) {
        black
    } else {
        white
    }
}

// ---- Colour spaces ----

/// Colour on the wheel: full brightness, white in the centre.
fn pure(tint: Tint) -> Color {
    Color::from_hsva(tint.hue, tint.saturation, 1.0, 1.0)
}

fn tint(colour: Color) -> Tint {
    let hsv = colour.to_hsva();
    Tint { hue: hsv.hue, saturation: hsv.saturation }
}

/// Hue of the wheel as OKLCH hue. Even close to the centre it is that of the edge.
fn hue(tint: Tint) -> f32 {
    lch(pure(Tint { saturation: 1.0, ..tint })).hue
}

/// OKLCH after Björn Ottosson: equal lightness looks equally bright in every hue.
#[derive(Clone, Copy)]
struct Lch {
    lightness: f32,
    chroma: f32,
    /// Radians.
    hue: f32,
}

fn linear(colour: Color) -> [f32; 3] {
    [colour.red(), colour.green(), colour.blue()].map(|part| {
        let part = f32::from(part) / 255.0;
        if part <= 0.04045 { part / 12.92 } else { ((part + 0.055) / 1.055).powf(2.4) }
    })
}

fn lch(colour: Color) -> Lch {
    let [r, g, b] = linear(colour);
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    let a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
    let b = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
    Lch {
        lightness: 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        chroma: a.hypot(b),
        hue: b.atan2(a),
    }
}

impl Lch {
    /// The nearest colour the screen can show: same lightness and hue, less chroma.
    fn colour(self) -> Color {
        let lightness = self.lightness.clamp(0.0, 1.0);
        let shown = |chroma: f32| {
            let rgb = Self { lightness, chroma, ..self }.linear();
            rgb.iter().all(|part| (-0.0005..=1.0005).contains(part)).then_some(rgb)
        };
        let rgb = shown(self.chroma).unwrap_or_else(|| {
            let (mut low, mut high) = (0.0, self.chroma);
            for _ in 0..12 {
                let middle = (low + high) / 2.0;
                if shown(middle).is_some() { low = middle } else { high = middle }
            }
            Self { lightness, chroma: low, ..self }.linear()
        });
        let [r, g, b] = rgb.map(|part| {
            let part = part.clamp(0.0, 1.0);
            let part = if part <= 0.003_130_8 {
                part * 12.92
            } else {
                1.055 * part.powf(1.0 / 2.4) - 0.055
            };
            (part * 255.0).round() as u8
        });
        Color::from_rgb_u8(r, g, b)
    }

    fn linear(self) -> [f32; 3] {
        let (a, b) = (self.chroma * self.hue.cos(), self.chroma * self.hue.sin());
        let l = (self.lightness + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
        let m = (self.lightness - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
        let s = (self.lightness - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
        [
            4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
            -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
            -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
        ]
    }
}

/// Contrast after WCAG 2.1, from 1 to 21.
fn contrast(one: Color, other: Color) -> f32 {
    let brightness = |colour| {
        let [r, g, b] = linear(colour);
        0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
    };
    let (one, other) = (brightness(one), brightness(other));
    one.max(other) / one.min(other)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No tint, and hues and saturations all over the wheel.
    fn choices() -> Vec<Option<Tint>> {
        let tints = (0..24).flat_map(|hue| {
            [0.0, 0.15, 0.4, 0.7, 1.0]
                .map(|saturation| Some(Tint { hue: hue as f32 * 15.0, saturation }))
        });
        std::iter::once(None).chain(tints).collect()
    }

    #[test]
    fn everything_stays_readable_in_every_colour() {
        for design in Design::ALL {
            for light in [false, true] {
                for secondary in choices() {
                    for primary in choices() {
                        let c = colours(design, light, Tints { primary, secondary });
                        let case = format!("{design:?} light {light} {primary:?} {secondary:?}");
                        for surface in [c.window, c.panel, c.head, c.field, c.raised] {
                            for ink in [c.text, c.text2, c.text3, c.warn_ink] {
                                assert!(contrast(ink, surface) >= TEXT, "{case}: {ink} {surface}");
                            }
                            for mark in [c.accent, c.trace] {
                                let found = contrast(mark, surface);
                                assert!(found >= GRAPHICS, "{case}: {mark} {surface}");
                            }
                        }
                        for (ink, surface) in
                            [(c.on_accent, c.accent), (c.on_badge, c.badge), (c.on_warn, c.warn)]
                        {
                            assert!(contrast(ink, surface) >= TEXT, "{case}: {ink} {surface}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn colour_spaces_agree() {
        for rgb in [0x000000, 0xffffff, 0x60cdff, 0x1b2a72, 0xffd21f, 0xff0000, 0x808080] {
            let colour = Color::from_argb_encoded(0xff00_0000 | rgb);
            let back = lch(colour).colour();
            let parts = |c: Color| [c.red(), c.green(), c.blue()];
            for (one, other) in parts(colour).into_iter().zip(parts(back)) {
                assert!(one.abs_diff(other) <= 1, "{colour} became {back}");
            }
        }
    }

    #[test]
    fn choice_keeps_hue_and_the_warning() {
        let red = Tint { hue: 0.0, saturation: 1.0 };
        let green = Tint { hue: 120.0, saturation: 0.8 };
        let tints = Tints { primary: Some(red), secondary: Some(green) };
        for design in Design::ALL {
            for light in [false, true] {
                let c = colours(design, light, tints);
                assert!(c.accent.red() > c.accent.green().max(c.accent.blue()));
                assert!(c.window.green() > c.window.red().max(c.window.blue()));
                assert_eq!(c.warn, original(design, light).warn);
            }
        }
    }
}
