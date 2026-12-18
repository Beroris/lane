//! Turning a project's colour into an accent that reads on the current theme.

use crate::Rgb;

/// "#rrggbb" as numbers. Grey when it isn't one.
pub fn rgb(hex: &str) -> Rgb {
    let h = hex.trim_start_matches('#');
    let part = |i: usize| h.get(i..i + 2).and_then(|p| u8::from_str_radix(p, 16).ok());
    match (part(0), part(2), part(4)) {
        (Some(r), Some(g), Some(b)) if h.len() == 6 => (r, g, b),
        _ => (0xa3, 0xa3, 0xa3),
    }
}

pub fn color(c: Rgb) -> slint::Color {
    slint::Color::from_rgb_u8(c.0, c.1, c.2)
}

pub fn hex_color(hex: &str) -> slint::Color {
    color(rgb(hex))
}

/// Relative luminance, as WCAG defines it.
fn luminance(c: Rgb) -> f64 {
    let lin = |v: u8| {
        let s = v as f64 / 255.0;
        if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(c.0) + 0.7152 * lin(c.1) + 0.0722 * lin(c.2)
}

/// WCAG contrast ratio between two colours: 1 (none) to 21.
pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn scale(c: Rgb, by: f64) -> Rgb {
    let f = |v: u8| (v as f64 * by).round().clamp(0.0, 255.0) as u8;
    (f(c.0), f(c.1), f(c.2))
}

fn lighten(c: Rgb, by: f64) -> Rgb {
    let f = |v: u8| (v as f64 + (255.0 - v as f64) * by).round().clamp(0.0, 255.0) as u8;
    (f(c.0), f(c.1), f(c.2))
}

/// The accent for a project colour: as it is where it reads, otherwise deepened (light theme) or
/// lifted (dark theme) until text and icons in it reach 4.5:1 against the page.
pub fn accent_for(base: Rgb, dark: bool) -> Rgb {
    readable(base, if dark { (0x1d, 0x1d, 0x1d) } else { (0xfb, 0xfb, 0xfb) }, dark)
}

/// A colour as it is where it reads on `ground`, otherwise deepened (light theme) or lifted (dark
/// theme) until it reaches 4.5:1 against it.
pub fn readable(colour: Rgb, ground: Rgb, dark: bool) -> Rgb {
    let mut c = colour;
    for _ in 0..40 {
        if contrast(c, ground) >= 4.5 {
            break;
        }
        c = if dark { lighten(c, 0.06) } else { scale(c, 0.94) };
    }
    c
}

/// `over` laid on `ground` at `amount` (0 to 1) of its strength.
pub fn mix(ground: Rgb, over: Rgb, amount: f64) -> Rgb {
    let f = |g: u8, o: u8| (g as f64 + (o as f64 - g as f64) * amount).round().clamp(0.0, 255.0) as u8;
    (f(ground.0, over.0), f(ground.1, over.1), f(ground.2, over.2))
}

/// What to write in on top of the accent: near-black or white, whichever reads better.
pub fn on_accent(accent: Rgb) -> Rgb {
    let (ink, white) = ((0x1a, 0x1a, 0x1a), (0xff, 0xff, 0xff));
    if contrast(accent, ink) >= contrast(accent, white) { ink } else { white }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex() {
        assert_eq!(rgb("#e879f9"), (0xe8, 0x79, 0xf9));
        assert_eq!(rgb("nope"), (0xa3, 0xa3, 0xa3));
    }

    #[test]
    fn every_palette_colour_reads_on_both_themes() {
        for (name, hex) in lane_core::COLOURS {
            for dark in [true, false] {
                let page = if dark { (0x1d, 0x1d, 0x1d) } else { (0xfb, 0xfb, 0xfb) };
                let a = accent_for(rgb(hex), dark);
                assert!(contrast(a, page) >= 4.5, "{name} on {}", if dark { "dark" } else { "light" });
                assert!(contrast(a, on_accent(a)) >= 4.5, "text on {name}, {}", if dark { "dark" } else { "light" });
            }
        }
    }
}
