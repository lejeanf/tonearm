//! Pictures: every image the cover finder handles (a source's candidate, a pasted address, an
//! upload) is decoded here and re-encoded as a JPEG made by Tonearm. Nothing a remote server or
//! a browser sent is ever written as it came.
//!
//! The checks run in this order, the cheap ones first:
//! 1. the byte size ([`MAX_INPUT_BYTES`]), before anything is parsed;
//! 2. the format by magic bytes: JPEG, PNG or WebP, nothing else (no SVG, no GIF, no HEIC);
//! 3. the dimensions read from the header, before decoding: at most [`MAX_PIXELS`] and
//!    [`MAX_SIDE_IN`] on a side (decompression bombs);
//! 4. the decode itself, under the decoder's own allocation limit;
//! 5. the result: oriented as the camera said, cropped if asked, scaled down to at most
//!    [`MAX_SIDE_OUT`], and encoded as a baseline JPEG under [`MAX_COVER_BYTES`].

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

use crate::net::Kind;

/// Largest image accepted, uploaded or fetched (PLAN §8: 15 MB).
pub const MAX_INPUT_BYTES: usize = 15 * 1024 * 1024;
/// Largest image accepted, in pixels (PLAN §8: 50 megapixels).
pub const MAX_PIXELS: u64 = 50_000_000;
/// Longest side accepted.
pub const MAX_SIDE_IN: u32 = 20_000;
/// The decoder may allocate at most this much.
const MAX_ALLOC: u64 = 320 * 1024 * 1024;
/// Longest side of a written cover; bigger images are scaled down.
pub const MAX_SIDE_OUT: u32 = 1500;
/// Largest `cover.jpg` written.
pub const MAX_COVER_BYTES: usize = 4 * 1024 * 1024;
/// Longest side of a review thumbnail.
pub const THUMB_SIDE: u32 = 300;
/// The formats accepted.
pub const KINDS: &[Kind] = &[Kind::Jpeg, Kind::Png, Kind::Webp];

/// A square crop: `zoom` 1 keeps the whole short side; `x` and `y` (0 to 1) place the square
/// like CSS `object-position` (0 = left/top, 1 = right/bottom).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Crop {
    pub x: f32,
    pub y: f32,
    pub zoom: f32,
}

impl Crop {
    /// Clamped to sane values; `None` for anything that is not a number.
    pub fn new(x: f32, y: f32, zoom: f32) -> Option<Self> {
        if !(x.is_finite() && y.is_finite() && zoom.is_finite()) {
            return None;
        }
        Some(Self {
            x: x.clamp(0.0, 1.0),
            y: y.clamp(0.0, 1.0),
            zoom: zoom.clamp(1.0, 8.0),
        })
    }

    /// `(left, top, side)` in the pixels of a `w` × `h` image.
    pub fn rect(self, w: u32, h: u32) -> (u32, u32, u32) {
        let short = w.min(h) as f32;
        let side = (short / self.zoom).round().max(1.0) as u32;
        let side = side.min(w).min(h);
        let left = ((w - side) as f32 * self.x).round() as u32;
        let top = ((h - side) as f32 * self.y).round() as u32;
        (left.min(w - side), top.min(h - side), side)
    }
}

/// A cover made by Tonearm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    /// The JPEG to write as `cover.jpg`.
    pub cover: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The image as it came, oriented, before the crop and the scaling.
    pub source_width: u32,
    pub source_height: u32,
    /// A small JPEG for the review screen.
    pub thumb: Vec<u8>,
    /// What the picture looks like, in 64 bits ([`look`]).
    pub look: u64,
}

/// Checks, decodes and re-encodes `bytes`. Blocking (CPU): run it off the async workers.
pub fn make(bytes: &[u8], crop: Option<Crop>) -> Result<Made, String> {
    let img = decode(bytes)?;
    let (source_width, source_height) = (img.width(), img.height());
    let img = match crop {
        Some(c) => {
            let (left, top, side) = c.rect(source_width, source_height);
            img.crop_imm(left, top, side, side)
        }
        None => img,
    };
    let scaled = fit(&img, MAX_SIDE_OUT);
    let (width, height) = (scaled.width(), scaled.height());
    let mut cover = encode(&scaled, 90)?;
    if cover.len() > MAX_COVER_BYTES {
        cover = encode(&scaled, 75)?;
    }
    if cover.len() > MAX_COVER_BYTES {
        return Err("the image is too detailed to keep under the size limit".into());
    }
    let thumb = encode(&fit(&scaled, THUMB_SIDE), 80)?;
    let look = look(&scaled);
    Ok(Made {
        cover,
        width,
        height,
        source_width,
        source_height,
        thumb,
        look,
    })
}

/// A difference hash: the picture shrunk to 9 × 8 grey pixels, one bit per pair of
/// neighbours. The same artwork from two sources (other sizes, other JPEG settings) differs
/// in a few bits at most; other artwork in about half of them.
pub fn look(img: &DynamicImage) -> u64 {
    let small =
        image::imageops::resize(&img.to_luma8(), 9, 8, image::imageops::FilterType::Triangle);
    let mut bits = 0u64;
    for y in 0..8 {
        for x in 0..8 {
            bits <<= 1;
            if small.get_pixel(x, y)[0] < small.get_pixel(x + 1, y)[0] {
                bits |= 1;
            }
        }
    }
    bits
}

/// Two [`look`]s of the same artwork.
pub fn same_look(a: u64, b: u64) -> bool {
    (a ^ b).count_ones() <= SAME_LOOK_BITS
}

/// The most bits two copies of one artwork differ in.
const SAME_LOOK_BITS: u32 = 10;

/// The size of an image file from its header, without decoding it (folder images in a scan).
pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let format = format_of(bytes).ok()?;
    ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .ok()
}

fn format_of(bytes: &[u8]) -> Result<ImageFormat, String> {
    match Kind::sniff(bytes) {
        Some(Kind::Jpeg) => Ok(ImageFormat::Jpeg),
        Some(Kind::Png) => Ok(ImageFormat::Png),
        Some(Kind::Webp) => Ok(ImageFormat::WebP),
        _ => Err("only JPEG, PNG and WebP images are accepted".into()),
    }
}

/// Steps 1 to 4 of the module text; the picture is turned as its EXIF orientation says.
pub fn decode(bytes: &[u8]) -> Result<DynamicImage, String> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!(
            "the image is larger than {} MB",
            MAX_INPUT_BYTES / (1024 * 1024)
        ));
    }
    let format = format_of(bytes)?;
    let (w, h) = ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .map_err(|_| "the image cannot be read".to_owned())?;
    if w == 0 || h == 0 {
        return Err("the image is empty".into());
    }
    if w > MAX_SIDE_IN || h > MAX_SIDE_IN || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(format!(
            "the image is too big ({w} × {h}): at most {} megapixels",
            MAX_PIXELS / 1_000_000
        ));
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE_IN);
    limits.max_image_height = Some(MAX_SIDE_IN);
    limits.max_alloc = Some(MAX_ALLOC);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .map_err(|_| "the image cannot be read".to_owned())?;
    let orientation = decoder.orientation().ok();
    let mut img =
        DynamicImage::from_decoder(decoder).map_err(|_| "the image is damaged".to_owned())?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    Ok(img)
}

/// Scaled down to fit `side` × `side` (never up).
fn fit(img: &DynamicImage, side: u32) -> DynamicImage {
    if img.width() <= side && img.height() <= side {
        img.clone()
    } else {
        img.resize(side, side, FilterType::Lanczos3)
    }
}

fn encode(img: &DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let rgb = img.to_rgb8();
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, quality)
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|_| "the cover cannot be encoded".to_owned())?;
    Ok(out)
}

/// A test picture: `w` × `h`, in `format`.
#[cfg(test)]
pub fn sample(w: u32, h: u32, format: ImageFormat) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([(x % 251) as u8, (y % 241) as u8, 90])
    });
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(img)
        .write_to(&mut out, format)
        .unwrap_or_else(|e| panic!("sample image: {e}"));
    out.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_artwork_at_other_sizes_looks_the_same_and_other_artwork_does_not() {
        let big = make(&sample(1200, 1200, ImageFormat::Png), None).unwrap();
        let small = make(&sample(1200, 1200, ImageFormat::Jpeg), None).unwrap();
        let shrunk = look(&decode(&small.thumb).unwrap());
        assert!(same_look(big.look, small.look));
        assert!(same_look(big.look, shrunk));
        let other = DynamicImage::ImageRgb8(image::RgbImage::from_fn(600, 600, |x, y| {
            let v = if (x / 75 + y / 75) % 2 == 0 { 230 } else { 20 };
            image::Rgb([v, v, v])
        }));
        assert!(!same_look(big.look, look(&other)));
    }

    #[test]
    fn a_png_becomes_a_jpeg_of_the_same_size() {
        let made = make(&sample(640, 480, ImageFormat::Png), None).unwrap();
        assert_eq!((made.width, made.height), (640, 480));
        assert_eq!((made.source_width, made.source_height), (640, 480));
        assert_eq!(Kind::sniff(&made.cover), Some(Kind::Jpeg));
        assert_eq!(Kind::sniff(&made.thumb), Some(Kind::Jpeg));
        assert_eq!(dimensions(&made.thumb), Some((300, 225)));
    }

    #[test]
    fn big_images_are_scaled_down_and_small_ones_kept() {
        let made = make(&sample(3000, 3000, ImageFormat::Jpeg), None).unwrap();
        assert_eq!((made.width, made.height), (MAX_SIDE_OUT, MAX_SIDE_OUT));
        assert!(made.cover.len() <= MAX_COVER_BYTES);
        let small = make(&sample(200, 200, ImageFormat::Jpeg), None).unwrap();
        assert_eq!((small.width, small.height), (200, 200));
    }

    #[test]
    fn webp_is_accepted() {
        let made = make(&sample(64, 64, ImageFormat::WebP), None).unwrap();
        assert_eq!(made.width, 64);
    }

    #[test]
    fn anything_but_jpeg_png_and_webp_is_refused_by_its_bytes() {
        for bad in [
            &b""[..],
            b"<svg xmlns=\"http://www.w3.org/2000/svg\" onload=\"alert(1)\"/>",
            b"<!DOCTYPE html><html></html>",
            b"GIF89a\x01\0\x01\0\0\0\0;",
            b"%PDF-1.7",
            b"\0\0\0\x18ftypheic",
        ] {
            assert!(make(bad, None).is_err(), "{bad:?}");
        }
        // A JPEG start followed by garbage is damaged, not accepted.
        assert!(make(b"\xff\xd8\xff\xe0garbage", None).is_err());
    }

    #[test]
    fn oversized_input_is_refused_before_decoding() {
        let mut big = sample(16, 16, ImageFormat::Png);
        big.resize(MAX_INPUT_BYTES + 1, 0);
        let err = make(&big, None).unwrap_err();
        assert!(err.contains("larger than"), "{err}");
    }

    #[test]
    fn a_decompression_bomb_is_refused_from_its_header() {
        // A valid PNG header claiming 20000 × 20000 (400 megapixels), with no pixel data.
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&20_000u32.to_be_bytes());
        png.extend_from_slice(&20_000u32.to_be_bytes());
        png.extend_from_slice(&[8, 2, 0, 0, 0]);
        let crc = crc32(&png[12..]);
        png.extend_from_slice(&crc.to_be_bytes());
        // An empty IDAT and the end: the reader gets past the header without pixel data.
        png.extend_from_slice(b"\0\0\0\0IDAT");
        png.extend_from_slice(&crc32(b"IDAT").to_be_bytes());
        png.extend_from_slice(b"\0\0\0\0IEND");
        png.extend_from_slice(&crc32(b"IEND").to_be_bytes());
        assert_eq!(dimensions(&png), Some((20_000, 20_000)));
        let err = make(&png, None).unwrap_err();
        assert!(err.contains("too big"), "{err}");
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    #[test]
    fn crops_are_square_and_placed_like_object_position() {
        let c = |x, y, z| Crop::new(x, y, z).unwrap();
        assert_eq!(c(0.5, 0.5, 1.0).rect(400, 200), (100, 0, 200));
        assert_eq!(c(0.0, 0.5, 1.0).rect(400, 200), (0, 0, 200));
        assert_eq!(c(1.0, 0.5, 1.0).rect(400, 200), (200, 0, 200));
        assert_eq!(c(0.5, 0.5, 2.0).rect(400, 200), (150, 50, 100));
        assert_eq!(c(1.0, 1.0, 2.0).rect(400, 200), (300, 100, 100));
        // Out-of-range values are clamped; NaN is refused.
        assert_eq!(c(-3.0, 9.0, 100.0).rect(400, 200), (0, 175, 25));
        assert!(Crop::new(f32::NAN, 0.0, 1.0).is_none());
        let made = make(&sample(400, 200, ImageFormat::Png), Some(c(0.5, 0.5, 2.0))).unwrap();
        assert_eq!((made.width, made.height), (100, 100));
        assert_eq!((made.source_width, made.source_height), (400, 200));
    }
}
