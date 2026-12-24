//! Project tiles: a project's picture drawn at the size the screen needs, or the letters and
//! colours that stand in for it.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use lane_core::{Id, Project, icon};
use slint::{Color, Image, Rgba8Pixel, SharedPixelBuffer, SharedString};

use crate::Rgb;
use crate::colour::{accent_for, color, mix, readable, rgb};

/// A tile's side and corner in the interface, before the screen's scale. They match `ProjectTile`.
const SIDE: f32 = 20.0;
const CORNER: f32 = 6.0;
/// How strongly a lettered tile is tinted with its project's colour.
const TINT: f64 = 0.16;

/// What `ProjectTile` draws for one project.
pub struct Tile {
    pub letters: SharedString,
    /// The lettered tile's fill: the project's colour, mostly see-through.
    pub colour: Color,
    /// The letters: the project's colour, strong enough to read on that fill.
    pub ink: Color,
    pub picture: Image,
    pub has_picture: bool,
}

/// The projects' pictures, drawn. They are read from the board only when they may have changed
/// (see `load`), since a reload happens far more often than that.
#[derive(Default)]
pub struct Tiles {
    /// By project: what the stored picture hashed to, the side it was drawn at, and the result.
    drawn: HashMap<Id, (u64, u32, Image)>,
}

impl Tiles {
    /// The tile for a project.
    pub fn tile(&self, project: &Project, dark: bool) -> Tile {
        let (fill, ink) = lettering(rgb(&project.colour), dark);
        let picture = project.icon.and_then(|_| self.drawn.get(&project.id)).map(|(_, _, image)| image.clone());
        Tile {
            letters: icon::letters(&project.name).into(),
            colour: Color::from_argb_u8((TINT * 255.0).round() as u8, fill.0, fill.1, fill.2),
            ink: color(ink),
            has_picture: picture.is_some(),
            picture: picture.unwrap_or_default(),
        }
    }

    /// Takes the stored pictures and draws the ones that are new. `scale` is the window's scale
    /// factor: a picture is drawn at exactly the pixels it covers, so it is never stretched on
    /// screen.
    pub fn load(&mut self, icons: &[(Id, Vec<u8>)], scale: f32) {
        self.drawn.retain(|id, _| icons.iter().any(|(with, _)| with == id));
        for (id, png) in icons {
            if !self.draw(*id, png, scale) {
                self.drawn.remove(id);
            }
        }
    }

    /// Whether there is a picture to show for it afterwards.
    fn draw(&mut self, id: Id, png: &[u8], scale: f32) -> bool {
        let side = (SIDE * scale).round().clamp(1.0, 512.0) as u32;
        let mut hasher = DefaultHasher::new();
        png.hash(&mut hasher);
        let stamp = hasher.finish();
        if self.drawn.get(&id).is_some_and(|(was, at, _)| (*was, *at) == (stamp, side)) {
            return true;
        }
        let Some(mut rgba) = icon::pixels(png, side) else { return false };
        round_corners(&mut rgba, side, CORNER * side as f32 / SIDE);
        let image = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, side, side));
        self.drawn.insert(id, (stamp, side, image));
        true
    }
}

/// The surface a tile reads worst on: the lightest it sits on in the dark theme (a selected row of a
/// menu), the darkest in the light theme.
fn ground(dark: bool) -> Rgb {
    if dark { (0x26, 0x26, 0x26) } else { (0xe8, 0xe8, 0xe8) }
}

/// A lettered tile's colours: the colour its fill is a tint of, and the colour of its letters,
/// which is the same one made strong enough to read on that tint.
fn lettering(base: Rgb, dark: bool) -> (Rgb, Rgb) {
    let fill = accent_for(base, dark);
    (fill, readable(fill, mix(ground(dark), fill, TINT), dark))
}

/// Rounds the corners of a picture that fills its square, such as a photo, so it sits like the
/// lettered tiles. One with see-through corners has its own shape and is left alone.
fn round_corners(rgba: &mut [u8], side: u32, radius: f32) {
    let alpha = |x: u32, y: u32| rgba[((y * side + x) * 4 + 3) as usize];
    let last = side - 1;
    if [(0, 0), (last, 0), (0, last), (last, last)].iter().any(|&(x, y)| alpha(x, y) < 250) {
        return;
    }
    let far = side as f32 - radius;
    for y in 0..side {
        for x in 0..side {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let dx = (radius - px).max(px - far).max(0.0);
            let dy = (radius - py).max(py - far).max(0.0);
            if dx > 0.0 && dy > 0.0 {
                // How much of this pixel the rounded corner covers, to within half a pixel.
                let cover = (radius - dx.hypot(dy) + 0.5).clamp(0.0, 1.0);
                let a = &mut rgba[((y * side + x) * 4 + 3) as usize];
                *a = (*a as f32 * cover).round() as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::colour::contrast;

    #[test]
    fn letters_read_on_their_tile_in_both_themes() {
        for (name, hex) in lane_core::COLOURS {
            for dark in [true, false] {
                let (fill, ink) = lettering(rgb(hex), dark);
                let tile = mix(ground(dark), fill, TINT);
                assert!(contrast(ink, tile) >= 4.5, "{name}, {}", if dark { "dark" } else { "light" });
            }
        }
    }

    #[test]
    fn only_a_full_square_gets_round_corners() {
        let side = 20;
        let mut full = vec![255u8; (side * side * 4) as usize];
        round_corners(&mut full, side, 6.0);
        assert_eq!(full[3], 0, "the very corner is cut away");
        assert_eq!(full[((10 * side + 10) * 4 + 3) as usize], 255, "the middle is untouched");
        assert_eq!(full[((10 * side) * 4 + 3) as usize], 255, "so is the middle of an edge");

        // A mark with nothing in its corners keeps every pixel.
        let mut mark = vec![255u8; (side * side * 4) as usize];
        mark[3] = 0;
        let before = mark.clone();
        round_corners(&mut mark, side, 6.0);
        assert_eq!(mark, before);
    }
}
