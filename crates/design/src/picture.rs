use std::{fmt, fs, io::Cursor, path::Path, sync::Arc};

use gpui::{DevicePixels, Hsla, RenderImage, SvgRenderer, SvgSize, rgb, size};
use image::{DynamicImage, Frame, ImageDecoder, ImageReader, RgbaImage};
use jxl_oxide::integration::JxlDecoder;
use material_colors::{
    color::Argb,
    quantize::{Quantizer, QuantizerCelebi},
    score::Score,
};

/// A picture reduced to what the theme needs from it.
pub struct Picture {
    /// A small version, to show which picture it is.
    pub thumbnail: Arc<RenderImage>,
    /// The colors most suitable as a theme's seed, best first, as Material 3 ranks them. Empty if
    /// the picture has only grays.
    pub colors: Vec<Hsla>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureError {
    Unreadable,
    Unsupported,
}

impl fmt::Display for PictureError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Unreadable => "This file cannot be opened",
            Self::Unsupported => "This is not a picture the app can read",
        })
    }
}

impl std::error::Error for PictureError {}

impl Picture {
    /// The longer side of the thumbnail, which is also what the colors come from. Material 3
    /// recommends about this size: more pixels take longer and do not change the result.
    const SIZE: u32 = 160;
    /// How many groups of similar colors to look for, as in Android.
    const GROUPS: usize = 128;
    const MAX_COLORS: i32 = 4;

    /// Decoding a large picture takes a while, so do not call it on the UI thread.
    pub fn read(path: &Path, svg: &SvgRenderer) -> Result<Self, PictureError> {
        let bytes = fs::read(path).map_err(|_| PictureError::Unreadable)?;
        let is_svg = path.extension().is_some_and(|extension| {
            ["svg", "svgz"]
                .iter()
                .any(|svg| extension.eq_ignore_ascii_case(svg))
        });
        let pixels = if is_svg {
            decode_svg(&bytes, svg)
        } else {
            decode(&bytes).map(|picture| picture.thumbnail(Self::SIZE, Self::SIZE).into_rgba8())
        }
        .ok_or(PictureError::Unsupported)?;
        let colors = rank_colors(&pixels);
        Ok(Self {
            thumbnail: Arc::new(RenderImage::new(vec![Frame::new(swap_red_and_blue(
                pixels,
            ))])),
            colors,
        })
    }
}

fn decode(bytes: &[u8]) -> Option<DynamicImage> {
    // The `image` crate does not know JPEG XL, the format of most of GNOME's wallpapers.
    const JXL_STREAM: &[u8] = b"\xff\x0a";
    const JXL_CONTAINER: &[u8] = b"\0\0\0\x0cJXL ";
    if bytes.starts_with(JXL_STREAM) || bytes.starts_with(JXL_CONTAINER) {
        let decoder = JxlDecoder::new(Cursor::new(bytes)).ok()?;
        return DynamicImage::from_decoder(decoder).ok();
    }
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    // Photos are often stored sideways, with a note on how to turn them.
    let orientation = decoder.orientation().ok();
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(orientation) = orientation {
        picture.apply_orientation(orientation);
    }
    Some(picture)
}

fn decode_svg(bytes: &[u8], renderer: &SvgRenderer) -> Option<RgbaImage> {
    let svg = renderer.parse_svg(bytes).ok()?;
    let side = DevicePixels(Picture::SIZE as i32);
    let image = renderer
        .render_parsed(&svg, SvgSize::Size(size(side, side)))
        .ok()?;
    let size = image.size(0);
    let pixels = image.as_bytes(0)?.to_vec();
    RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, pixels).map(swap_red_and_blue)
}

/// Converts between RGBA and the BGRA of [`RenderImage`].
fn swap_red_and_blue(mut pixels: RgbaImage) -> RgbaImage {
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    pixels
}

fn rank_colors(pixels: &RgbaImage) -> Vec<Hsla> {
    // Returned in place of colors if none is suitable. Nothing in the picture is transparent.
    const NOTHING: Argb = Argb::new(0, 0, 0, 0);
    let opaque: Vec<_> = pixels
        .pixels()
        .filter(|pixel| pixel.0[3] == u8::MAX)
        .map(|pixel| Argb::new(u8::MAX, pixel.0[0], pixel.0[1], pixel.0[2]))
        .collect();
    if opaque.is_empty() {
        return Vec::new();
    }
    let groups = QuantizerCelebi::quantize(&opaque, Picture::GROUPS).color_to_count;
    Score::score(&groups, Some(Picture::MAX_COLORS), Some(NOTHING), None)
        .into_iter()
        .filter(|color| *color != NOTHING)
        .map(|color| rgb(u32::from_be_bytes([0, color.red, color.green, color.blue])).into())
        .collect()
}

#[cfg(test)]
mod tests {
    use gpui::Rgba;
    use image::{ImageFormat, Rgb, RgbImage};

    use super::*;

    fn read(name: &str, bytes: &[u8]) -> Result<Picture, PictureError> {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(name);
        fs::write(&path, bytes).unwrap();
        Picture::read(&path, &SvgRenderer::new(Arc::new(())))
    }

    fn png(color_at: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        RgbImage::from_fn(300, 200, |x, y| Rgb(color_at(x, y)))
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    #[track_caller]
    fn assert_close(color: Hsla, expected: u32) {
        let (color, expected) = (Rgba::from(color), rgb(expected));
        for (a, b) in [
            (color.r, expected.r),
            (color.g, expected.g),
            (color.b, expected.b),
        ] {
            assert!((a - b).abs() < 0.03, "{color:?} is not {expected:?}");
        }
    }

    #[test]
    fn finds_the_main_colors_among_grays() {
        let picture = png(|x, _| match x {
            0..150 => [0x80, 0x80, 0x80],
            150..260 => [0xb3, 0x38, 0x6b],
            _ => [0x3b, 0x6f, 0xd4],
        });
        let picture = read("picture.png", &picture).unwrap();
        assert_eq!(picture.colors.len(), 2);
        assert_close(picture.colors[0], 0xb3386b);
        assert_close(picture.colors[1], 0x3b6fd4);
        let size = picture.thumbnail.size(0);
        assert_eq!((size.width.0, size.height.0), (160, 107));
    }

    #[test]
    fn a_gray_picture_has_no_colors() {
        let picture = png(|x, _| [(x / 2) as u8; 3]);
        assert!(read("gray.png", &picture).unwrap().colors.is_empty());
    }

    #[test]
    fn reads_jpeg_xl_and_svg() {
        let jxl = read("pink.jxl", include_bytes!("fixtures/pink.jxl")).unwrap();
        assert_close(jxl.colors[0], 0xb3386b);
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
            <rect width="20" height="10" fill="#b3386b"/></svg>"##;
        assert_close(read("pink.SVG", svg).unwrap().colors[0], 0xb3386b);
    }

    #[test]
    fn rejects_what_is_not_a_picture() {
        let error = |name, bytes| read(name, bytes).err();
        assert_eq!(error("a.png", b"text"), Some(PictureError::Unsupported));
        assert_eq!(error("a.svg", b"text"), Some(PictureError::Unsupported));
        assert_eq!(error("a.jxl", b"\xff\x0a"), Some(PictureError::Unsupported));
        let missing = Picture::read(Path::new("/nowhere"), &SvgRenderer::new(Arc::new(())));
        assert_eq!(missing.err(), Some(PictureError::Unreadable));
    }
}
