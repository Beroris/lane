//! Project icons. Whatever picture is picked (PNG, JPEG, ICO, BMP or SVG) is kept as one small
//! square PNG, so the board file stays self-contained and every reader draws the same thing.

use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageBuffer, Rgba, RgbaImage};

/// The side of the stored picture, in pixels. Tiles are drawn at 20 to 50, so this leaves room.
pub const SIDE: u32 = 128;
/// The side an SVG is first drawn at: larger than stored, so trimming its margin costs no detail.
const DRAFT: u32 = 512;
/// The longest side a picture file may have, and the most memory one may take once opened. They
/// let a phone's largest photo through and refuse what only a mistake or mischief would pick.
const LONGEST: u32 = 8192;
const OPENED: u64 = 256 * 1024 * 1024;
/// The largest file worth reading as an icon.
pub const MAX_FILE: u64 = 20 * 1024 * 1024;

type Premultiplied = ImageBuffer<Rgba<f32>, Vec<f32>>;

/// Turns a picture file's bytes into the PNG that is stored: the picture without any empty
/// margin it came with, fitted inside a [`SIDE`] square and centred.
pub fn normalise(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let picture = match decode(bytes) {
        // A picture with nothing see-through has no margin to look for, and is used as it was
        // read: a photo is not copied again just to give it an opacity it doesn't need.
        Ok(picture) if !picture.color().has_alpha() => shape(&picture, false),
        Ok(picture) => shape(&picture.into_rgba8(), true),
        Err(Unreadable::NotAPicture) if looks_like_svg(bytes) => shape(&svg(bytes)?, true),
        Err(Unreadable::TooLarge) => {
            return Err(format!("that picture is too large for an icon: {LONGEST} pixels a side at most, and less for one with more colour depth"));
        }
        Err(Unreadable::NotAPicture) => return Err("that file isn't a picture Lane can read: use a PNG, JPEG, ICO, BMP or SVG".into()),
    };
    let mut out = Vec::new();
    picture.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(out)
}

enum Unreadable {
    NotAPicture,
    TooLarge,
}

/// Opens a PNG, JPEG, ICO or BMP, refusing one so large that opening it would take the memory of
/// a far bigger program than this.
fn decode(bytes: &[u8]) -> Result<DynamicImage, Unreadable> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().map_err(|_| Unreadable::NotAPicture)?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(LONGEST);
    limits.max_image_height = Some(LONGEST);
    limits.max_alloc = Some(OPENED);
    reader.limits(limits);
    match reader.decode() {
        Ok(picture) => Ok(picture),
        Err(image::ImageError::Limits(_)) => Err(Unreadable::TooLarge),
        Err(_) => Err(Unreadable::NotAPicture),
    }
}

/// A stored icon as straight RGBA, `side` pixels square. `None` when the bytes aren't a picture.
pub fn pixels(png: &[u8], side: u32) -> Option<Vec<u8>> {
    let picture = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?.to_rgba8();
    let side = side.clamp(1, 512);
    Some(if picture.dimensions() == (side, side) { picture } else { resize(&picture, side, side) }.into_raw())
}

/// The letters a project's tile shows when it has no picture: the first letters of its first two
/// words ("Bero Suite" gives BS), or of a word's two parts ("ZenTune" gives ZT), or one letter.
pub fn letters(name: &str) -> String {
    let upper = |c: char| c.to_uppercase().next().unwrap_or(c);
    let mut words = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
    let Some(first) = words.next() else { return "?".into() };
    let mut chars = first.chars();
    let a = chars.next().unwrap_or('?');
    let b = match words.next() {
        Some(second) => second.chars().next(),
        // A capital inside the word starts its second part.
        None => chars.skip_while(|c| !c.is_lowercase()).find(|c| c.is_uppercase()),
    };
    std::iter::once(upper(a)).chain(b.map(upper)).collect()
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    // Gzipped SVG starts with the gzip magic number.
    bytes.starts_with(&[0x1f, 0x8b]) || String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).contains("<svg")
}

/// Scales with colour weighted by opacity, so see-through edges don't pick up a dark fringe.
fn resize(picture: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    let mut pre = Premultiplied::new(picture.width(), picture.height());
    for (from, to) in picture.pixels().zip(pre.pixels_mut()) {
        // Everything from 0 to 1: the resampler clips floats to that range.
        let a = from[3] as f32 / 255.0;
        let part = |v: u8| v as f32 / 255.0 * a;
        *to = Rgba([part(from[0]), part(from[1]), part(from[2]), a]);
    }
    let small = image::imageops::resize(&pre, width, height, FilterType::Lanczos3);
    let mut out = RgbaImage::new(width, height);
    for (from, to) in small.pixels().zip(out.pixels_mut()) {
        let a = from[3].clamp(0.0, 1.0);
        let part = |v: f32| if a > 0.0 { (v / a * 255.0).round().clamp(0.0, 255.0) as u8 } else { 0 };
        *to = Rgba([part(from[0]), part(from[1]), part(from[2]), (a * 255.0).round() as u8]);
    }
    out
}

/// The picture as it is stored: without the see-through margin around it, so every icon fills its
/// tile alike whatever padding its file has, then as large as fits in the square, in its middle.
/// `see_through` says whether it can have such a margin at all.
fn shape<I: GenericImageView<Pixel = Rgba<u8>>>(picture: &I, see_through: bool) -> RgbaImage {
    let mut canvas = RgbaImage::new(SIDE, SIDE);
    if picture.width() == 0 || picture.height() == 0 {
        return canvas;
    }
    let (left, top, width, height) = if see_through { filled(picture) } else { (0, 0, picture.width(), picture.height()) };
    // The stored size comes from the part that is kept, at its own proportions.
    let scale = SIDE as f32 / width.max(height) as f32;
    let (to_width, to_height) = (((width as f32 * scale).round() as u32).clamp(1, SIDE), ((height as f32 * scale).round() as u32).clamp(1, SIDE));
    let part = if width.max(height) > DRAFT * 2 {
        // A large picture is brought down by plain averaging first, straight from the pixels it
        // was read into: scaling it finely in one step would need a copy several times its size.
        let draft = DRAFT as f32 / width.max(height) as f32;
        average(
            picture,
            (left, top, width, height),
            ((width as f32 * draft).round() as u32).max(to_width),
            ((height as f32 * draft).round() as u32).max(to_height),
        )
    } else {
        RgbaImage::from_fn(width, height, |x, y| picture.get_pixel(left + x, top + y))
    };
    let scaled = if part.dimensions() == (to_width, to_height) { part } else { resize(&part, to_width, to_height) };
    image::imageops::replace(&mut canvas, &scaled, ((SIDE - to_width) / 2) as i64, ((SIDE - to_height) / 2) as i64);
    canvas
}

/// The part of a picture that isn't see-through, as `(left, top, width, height)`. All of it when
/// nothing in it can be seen.
fn filled<I: GenericImageView<Pixel = Rgba<u8>>>(picture: &I) -> (u32, u32, u32, u32) {
    let (mut left, mut top, mut right, mut bottom) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, pixel) in picture.pixels() {
        // Fainter than this is a shadow's fringe, not the picture.
        if pixel[3] >= 16 {
            (left, top, right, bottom) = (left.min(x), top.min(y), right.max(x), bottom.max(y));
        }
    }
    if left > right { (0, 0, picture.width(), picture.height()) } else { (left, top, right - left + 1, bottom - top + 1) }
}

/// The part `(left, top, width, height)` of a picture, shrunk to `to_width` by `to_height`: each
/// new pixel is the average of the ones it covers, with colour weighted by opacity.
fn average<I: GenericImageView<Pixel = Rgba<u8>>>(picture: &I, (left, top, width, height): (u32, u32, u32, u32), to_width: u32, to_height: u32) -> RgbaImage {
    let edge = |i: u32, of: u32, to: u32| (i as u64 * of as u64 / to as u64) as u32;
    RgbaImage::from_fn(to_width, to_height, |x, y| {
        let (x0, y0) = (edge(x, width, to_width), edge(y, height, to_height));
        let (x1, y1) = (edge(x + 1, width, to_width).max(x0 + 1).min(width), edge(y + 1, height, to_height).max(y0 + 1).min(height));
        let (mut colour, mut opacity) = ([0u64; 3], 0u64);
        for sy in y0..y1 {
            for sx in x0..x1 {
                let p = picture.get_pixel(left + sx, top + sy);
                let a = p[3] as u64;
                opacity += a;
                for (sum, part) in colour.iter_mut().zip(&p.0[..3]) {
                    *sum += *part as u64 * a;
                }
            }
        }
        let count = ((x1 - x0) as u64 * (y1 - y0) as u64).max(1);
        let part = |sum: u64| (sum + opacity / 2).checked_div(opacity).unwrap_or(0) as u8;
        Rgba([part(colour[0]), part(colour[1]), part(colour[2]), ((opacity + count / 2) / count) as u8])
    })
}

/// A gzipped SVG, unpacked. Stopped at the size a plain file may have: a few kilobytes of gzip
/// can unpack into more than the computer's memory.
fn unpack(bytes: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut plain = Vec::new();
    flate2::read::GzDecoder::new(bytes).take(MAX_FILE + 1).read_to_end(&mut plain).map_err(|e| format!("that SVG couldn't be read: {e}"))?;
    if plain.len() as u64 > MAX_FILE {
        return Err("that SVG is too large for an icon".into());
    }
    Ok(plain)
}

fn svg(bytes: &[u8]) -> Result<RgbaImage, String> {
    use resvg::{tiny_skia, usvg};
    let unpacked;
    let bytes = if bytes.starts_with(&[0x1f, 0x8b]) {
        unpacked = unpack(bytes)?;
        &unpacked
    } else {
        bytes
    };
    // An SVG can name other files as pictures inside it. None is opened: one could be any file
    // on the computer or on a network, of any size, and an icon has no business reading it.
    let mut options = usvg::Options::default();
    options.image_href_resolver.resolve_string = Box::new(|_, _| None);
    let tree = usvg::Tree::from_data(bytes, &options).map_err(|e| format!("that SVG couldn't be read: {e}"))?;
    let size = tree.size();
    let longest = size.width().max(size.height());
    if longest.is_nan() || longest <= 0.0 {
        return Err("that SVG has no size".into());
    }
    let scale = DRAFT as f32 / longest;
    let (dx, dy) = ((DRAFT as f32 - size.width() * scale) / 2.0, (DRAFT as f32 - size.height() * scale) / 2.0);
    let mut pixmap = tiny_skia::Pixmap::new(DRAFT, DRAFT).ok_or("no memory for the picture")?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale).post_translate(dx, dy), &mut pixmap.as_mut());
    // tiny-skia keeps colour multiplied by opacity; PNG wants it straight.
    let mut out = RgbaImage::new(DRAFT, DRAFT);
    for (from, to) in pixmap.pixels().iter().zip(out.pixels_mut()) {
        let c = from.demultiply();
        *to = Rgba([c.red(), c.green(), c.blue(), c.alpha()]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32, colour: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        RgbaImage::from_pixel(width, height, Rgba(colour)).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        out
    }

    #[test]
    fn a_wide_picture_is_fitted_and_centred() {
        let stored = normalise(&png(400, 200, [255, 0, 0, 255])).unwrap();
        let rgba = pixels(&stored, SIDE).unwrap();
        let at = |x: u32, y: u32| &rgba[((y * SIDE + x) * 4) as usize..][..4];
        assert_eq!(at(64, 64), [255, 0, 0, 255]);
        // Above and below the picture there is nothing.
        assert_eq!(at(64, 8)[3], 0);
        assert_eq!(at(64, 120)[3], 0);
        // The edge of an opaque picture keeps its colour instead of darkening.
        assert_eq!(&at(0, 64)[..3], [255, 0, 0]);
    }

    #[test]
    fn an_empty_margin_is_trimmed() {
        // A red square with a see-through border a quarter of the picture wide.
        let mut padded = RgbaImage::new(200, 200);
        for (x, y, pixel) in padded.enumerate_pixels_mut() {
            if (50..150).contains(&x) && (50..150).contains(&y) {
                *pixel = Rgba([255, 0, 0, 255]);
            }
        }
        let mut file = Vec::new();
        padded.write_to(&mut std::io::Cursor::new(&mut file), image::ImageFormat::Png).unwrap();
        let rgba = pixels(&normalise(&file).unwrap(), SIDE).unwrap();
        // The square now reaches the corners of what is stored.
        assert_eq!(&rgba[..4], [255, 0, 0, 255]);
        assert_eq!(&rgba[rgba.len() - 4..], [255, 0, 0, 255]);
    }

    #[test]
    fn a_large_picture_is_trimmed_and_shrunk_the_same_way() {
        // Red in the middle half of a picture far larger than an icon, with nothing around it.
        let mut large = RgbaImage::new(3000, 2400);
        for (x, y, pixel) in large.enumerate_pixels_mut() {
            if (600..2400).contains(&x) && (300..2100).contains(&y) {
                *pixel = Rgba([255, 0, 0, 255]);
            }
        }
        let mut file = Vec::new();
        large.write_to(&mut std::io::Cursor::new(&mut file), image::ImageFormat::Png).unwrap();
        let rgba = pixels(&normalise(&file).unwrap(), SIDE).unwrap();
        assert_eq!(&rgba[..4], [255, 0, 0, 255]);
        assert_eq!(&rgba[rgba.len() - 4..], [255, 0, 0, 255]);
        let middle = ((SIDE / 2 * SIDE + SIDE / 2) * 4) as usize;
        assert_eq!(&rgba[middle..middle + 4], [255, 0, 0, 255]);
    }

    #[test]
    fn a_picture_with_no_opacity_of_its_own_is_shrunk_as_it_was_read() {
        // A photo: three colours a pixel, larger than the size that is scaled in one step.
        let photo = image::RgbImage::from_fn(2400, 1200, |x, _| if x < 1200 { image::Rgb([255, 0, 0]) } else { image::Rgb([0, 0, 255]) });
        let mut file = Vec::new();
        photo.write_to(&mut std::io::Cursor::new(&mut file), image::ImageFormat::Png).unwrap();
        let rgba = pixels(&normalise(&file).unwrap(), SIDE).unwrap();
        let at = |x: u32, y: u32| &rgba[((y * SIDE + x) * 4) as usize..][..4];
        assert_eq!(at(4, SIDE / 2), [255, 0, 0, 255]);
        assert_eq!(at(SIDE - 5, SIDE / 2), [0, 0, 255, 255]);
        assert_eq!(at(SIDE / 2, 4)[3], 0, "half as tall as wide: clear above");
        assert_eq!(at(SIDE / 2, SIDE / 4 + 2)[3], 255);
    }

    #[test]
    fn a_picture_past_the_size_limit_is_refused() {
        let mut file = Vec::new();
        RgbaImage::new(LONGEST + 1, 1).write_to(&mut std::io::Cursor::new(&mut file), image::ImageFormat::Png).unwrap();
        assert!(normalise(&file).unwrap_err().contains("too large"));
    }

    #[test]
    fn a_long_thin_picture_keeps_its_proportions() {
        // 2048 by 23 is one row at 128 wide, also when it is brought down in two steps.
        let rgba = pixels(&normalise(&png(2048, 23, [255, 0, 0, 255])).unwrap(), SIDE).unwrap();
        let rows = (0..SIDE).filter(|y| rgba[((y * SIDE + SIDE / 2) * 4 + 3) as usize] > 0).count();
        assert_eq!(rows, 1);
    }

    fn gzip(plain: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut packer = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        packer.write_all(plain).unwrap();
        packer.finish().unwrap()
    }

    #[test]
    fn a_gzipped_svg_is_drawn_and_one_that_unpacks_too_large_is_refused() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="#0000ff"/></svg>"##;
        let rgba = pixels(&normalise(&gzip(svg)).unwrap(), 20).unwrap();
        assert_eq!(&rgba[(10 * 20 + 10) * 4..][..4], [0, 0, 255, 255]);

        // A small file that unpacks to more than a plain SVG may be.
        let bomb = gzip(&vec![b' '; MAX_FILE as usize + 1024]);
        assert!(bomb.len() < 1024 * 1024);
        assert!(normalise(&bomb).unwrap_err().contains("too large"));
    }

    #[test]
    fn an_svg_cannot_bring_in_another_file() {
        let other = std::env::temp_dir().join(format!("lane-icon-test-{}.svg", std::process::id()));
        std::fs::write(&other, br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="#0000ff"/></svg>"##)
            .unwrap();
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="2" height="10" fill="#ff0000"/><image href="{}" width="10" height="10"/></svg>"##,
            other.display()
        );
        let stored = normalise(svg.as_bytes());
        std::fs::remove_file(&other).unwrap();
        // Only the SVG's own red bar is drawn, so that is all there is to fill the square.
        let rgba = pixels(&stored.unwrap(), 20).unwrap();
        assert!(rgba.chunks(4).all(|pixel| pixel[2] == 0), "nothing blue from the other file");
        assert_eq!(&rgba[(10 * 20 + 10) * 4..][..4], [255, 0, 0, 255]);
    }

    #[test]
    fn an_svg_is_drawn() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="#00ff00"/></svg>"##;
        let rgba = pixels(&normalise(svg).unwrap(), 20).unwrap();
        assert_eq!(rgba.len(), 20 * 20 * 4);
        assert_eq!(&rgba[(10 * 20 + 10) * 4..][..4], [0, 255, 0, 255]);
    }

    #[test]
    fn letters_come_from_words_or_inner_capitals() {
        assert_eq!(letters("Spotlight"), "S");
        assert_eq!(letters("Bero Suite"), "BS");
        assert_eq!(letters("Personal site"), "PS");
        assert_eq!(letters("ZenTune"), "ZT");
        assert_eq!(letters("BuildTracker"), "BT");
        assert_eq!(letters("MIA"), "M");
        assert_eq!(letters("url-shortener v2"), "US");
        assert_eq!(letters("  "), "?");
    }

    #[test]
    fn other_files_are_refused() {
        assert!(normalise(b"not a picture").is_err());
        assert!(pixels(b"not a picture", 20).is_none());
    }
}
