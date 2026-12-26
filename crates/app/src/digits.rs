//! Numbers in fonts without digits of equal width, and the drawn digits of the racing design.

use std::fmt::Write;
use std::sync::LazyLock;

use slint::SharedString;

/// Width of a number in Bahnschrift with the widest digit in every place, in parts of the font
/// size.
pub fn room(number: &str) -> f32 {
    number.chars().map(|c| if c.is_ascii_digit() { 0.57 } else { 0.23 }).sum()
}

/// From the top of a digit to the baseline.
const HEIGHT: f32 = 16.0;
/// How far a point moves to the right for each unit above the baseline.
const LEAN: f32 = 0.16;
/// Space behind each character, part of its advance.
const GAP: f32 = 1.6;

/// Horizontal and vertical places of the points in turn.
type Polygon = &'static [f32];

/// Polygons of an upright character and its advance. With the rule `evenodd` every polygon
/// inside of another one is a hole.
fn glyph(character: char) -> Option<(&'static [Polygon], f32)> {
    const WIDE: f32 = 11.6;
    const NARROW: f32 = 5.6;
    Some(match character {
        '0' => (
            &[
                &[
                    2.0, 0.0, 8.0, 0.0, 10.0, 2.0, 10.0, 14.0, 8.0, 16.0, 2.0, 16.0, 0.0, 14.0,
                    0.0, 2.0,
                ],
                &[3.0, 3.0, 3.0, 13.0, 7.0, 13.0, 7.0, 3.0],
            ],
            WIDE,
        ),
        '1' => (&[&[2.0, 2.0, 4.0, 0.0, 8.0, 0.0, 8.0, 16.0, 4.5, 16.0, 4.5, 4.0, 2.0, 4.0]], WIDE),
        '2' => (
            &[&[
                0.0, 2.0, 2.0, 0.0, 8.0, 0.0, 10.0, 2.0, 10.0, 7.5, 8.0, 9.5, 3.0, 9.5, 3.0, 13.0,
                10.0, 13.0, 10.0, 16.0, 0.0, 16.0, 0.0, 8.5, 2.0, 6.5, 7.0, 6.5, 7.0, 3.0, 3.0,
                3.0, 3.0, 5.0, 0.0, 5.0,
            ]],
            WIDE,
        ),
        '3' => (
            &[&[
                0.0, 0.0, 8.0, 0.0, 10.0, 2.0, 10.0, 6.5, 8.5, 8.0, 10.0, 9.5, 10.0, 14.0, 8.0,
                16.0, 0.0, 16.0, 0.0, 13.0, 7.0, 13.0, 7.0, 9.5, 3.0, 9.5, 3.0, 6.5, 7.0, 6.5, 7.0,
                3.0, 0.0, 3.0,
            ]],
            WIDE,
        ),
        '4' => (
            &[
                &[5.0, 0.0, 10.0, 0.0, 10.0, 16.0, 7.0, 16.0, 7.0, 13.0, 0.0, 13.0, 0.0, 10.0],
                &[7.0, 4.0, 7.0, 10.0, 3.5, 10.0],
            ],
            WIDE,
        ),
        '5' => (
            &[&[
                0.0, 0.0, 10.0, 0.0, 10.0, 3.0, 3.0, 3.0, 3.0, 6.5, 8.0, 6.5, 10.0, 8.5, 10.0,
                14.0, 8.0, 16.0, 2.0, 16.0, 0.0, 14.0, 0.0, 11.0, 3.0, 11.0, 3.0, 13.0, 7.0, 13.0,
                7.0, 9.5, 0.0, 9.5,
            ]],
            WIDE,
        ),
        '6' => (
            &[
                &[
                    2.0, 0.0, 9.0, 0.0, 9.0, 3.0, 3.0, 3.0, 3.0, 6.5, 8.0, 6.5, 10.0, 8.5, 10.0,
                    14.0, 8.0, 16.0, 2.0, 16.0, 0.0, 14.0, 0.0, 2.0,
                ],
                &[3.0, 9.5, 3.0, 13.0, 7.0, 13.0, 7.0, 9.5],
            ],
            WIDE,
        ),
        '7' => {
            (&[&[0.0, 0.0, 10.0, 0.0, 10.0, 3.5, 5.5, 16.0, 2.0, 16.0, 6.7, 3.0, 0.0, 3.0]], WIDE)
        }
        '8' => (
            &[
                &[
                    2.0, 0.0, 8.0, 0.0, 10.0, 2.0, 10.0, 6.5, 8.8, 8.0, 10.0, 9.5, 10.0, 14.0, 8.0,
                    16.0, 2.0, 16.0, 0.0, 14.0, 0.0, 9.5, 1.2, 8.0, 0.0, 6.5, 0.0, 2.0,
                ],
                &[3.0, 3.0, 3.0, 6.5, 7.0, 6.5, 7.0, 3.0],
                &[3.0, 9.5, 3.0, 13.0, 7.0, 13.0, 7.0, 9.5],
            ],
            WIDE,
        ),
        '9' => (
            &[
                &[
                    2.0, 0.0, 8.0, 0.0, 10.0, 2.0, 10.0, 14.0, 8.0, 16.0, 1.0, 16.0, 1.0, 13.0,
                    7.0, 13.0, 7.0, 9.5, 2.0, 9.5, 0.0, 7.5, 0.0, 2.0,
                ],
                &[3.0, 3.0, 3.0, 6.5, 7.0, 6.5, 7.0, 3.0],
            ],
            WIDE,
        ),
        ',' => (
            &[&[0.5, 12.5, 3.8, 12.5, 3.8, 15.5, 2.0, 18.0, 0.0, 18.0, 1.2, 15.5, 0.5, 15.5]],
            NARROW,
        ),
        '.' => (&[&[0.5, 12.7, 3.8, 12.7, 3.8, 16.0, 0.5, 16.0]], NARROW),
        '-' | '–' => (&[&[1.0, 6.5, 9.0, 6.5, 9.0, 9.5, 1.0, 9.5]], WIDE),
        _ => return None,
    })
}

/// Start of a polygon, and the way around it as path commands.
type Outline = (f32, f32, String);

/// Leaning outlines of all characters. Nearly a hundred numbers are converted per second, and
/// writing each coordinate every time would take longer than the rest of the preparation.
static OUTLINES: LazyLock<Vec<(char, Vec<Outline>, f32)>> = LazyLock::new(|| {
    "0123456789,.-–"
        .chars()
        .filter_map(|character| {
            let (polygons, advance) = glyph(character)?;
            Some((character, polygons.iter().map(|polygon| outline(polygon)).collect(), advance))
        })
        .collect()
});

fn outline(polygon: &[f32]) -> Outline {
    let point = |index: usize| {
        let (x, y) = (polygon[2 * index], polygon[2 * index + 1]);
        (x + (HEIGHT - y) * LEAN, y)
    };
    let mut way = String::new();
    for index in 1..polygon.len() / 2 {
        let ((x, y), (last_x, last_y)) = (point(index), point(index - 1));
        // Writing to a string cannot fail.
        let _ = write!(way, "l{:.2} {}", x - last_x, y - last_y);
    }
    let (x, y) = point(0);
    (x, y, way + "z")
}

/// A number as outline of a path, and its width. The height is 16, a comma reaches 2 units
/// below. Empty if the text contains anything that has no drawing.
pub fn shape(number: &str) -> (SharedString, f32) {
    let mut commands = String::with_capacity(number.len() * 200);
    let mut left = 0.0;
    for character in number.chars() {
        let Some((_, outlines, advance)) = OUTLINES.iter().find(|(c, ..)| *c == character) else {
            return (SharedString::default(), 0.0);
        };
        for (x, y, way) in outlines {
            let _ = write!(commands, "M{:.2} {y}{way}", left + x);
        }
        left += advance;
    }
    if commands.is_empty() {
        return (SharedString::default(), 0.0);
    }
    (commands.into(), left - GAP + HEIGHT * LEAN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_become_outlines() {
        let (commands, width) = shape("-1");
        assert_eq!(
            commands,
            "M2.52 6.5l8.00 0l-0.48 3l-8.00 0z\
             M15.84 2l2.32 -2l4.00 0l-2.56 16l-3.50 0l1.92 -12l-2.50 0z"
        );
        assert!((width - 24.16).abs() < 0.001, "{width}");
        // Holes are polygons of their own.
        assert_eq!(shape("80,4").0.matches('z').count(), 3 + 2 + 1 + 2);
    }

    #[test]
    fn words_have_no_outline() {
        for text in ["steht", "12 V", ""] {
            assert_eq!(shape(text), (SharedString::default(), 0.0), "{text}");
        }
    }

    #[test]
    fn all_digits_are_equally_wide() {
        assert_eq!(shape("111,1").1, shape("208,7").1);
        assert_eq!(shape("1.184").1, shape("1,184").1);
    }
}
