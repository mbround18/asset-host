use std::io::Cursor;

use image::{ImageFormat, ImageReader};

use crate::{Format, strip::strip};

/// The most that is accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub bytes: u64,
    pub pixels: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self { bytes: 50 * 1024 * 1024, pixels: 100_000_000 }
    }
}

/// A file that may be stored, without its metadata.
#[derive(Debug, Clone)]
pub struct Checked {
    pub bytes: Vec<u8>,
    pub format: Format,
    pub width: u32,
    pub height: u32,
}

/// Why a file isn't accepted. The text is meant for whoever uploads.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("the file is larger than {limit} bytes")]
    TooManyBytes { limit: u64 },
    #[error("the picture has {pixels} pixels, and {limit} is the most")]
    TooManyPixels { pixels: u64, limit: u64 },
    #[error("only png, jpeg and webp pictures are accepted")]
    WrongType,
    #[error("the file is damaged or isn't really a picture")]
    Damaged,
}

/// Decides whether a file is accepted, and removes what a picture says about its maker: EXIF with
/// the location, XMP, comments, and anything after the end. The picture isn't compressed again.
///
/// This decodes the picture, so it takes a while and up to about 4 bytes per allowed pixel.
pub fn check(bytes: &[u8], limits: Limits) -> Result<Checked, Refused> {
    if bytes.len() as u64 > limits.bytes {
        return Err(Refused::TooManyBytes { limit: limits.bytes });
    }
    let format = Format::of(bytes).ok_or(Refused::WrongType)?;
    // What gets decoded is what gets stored, so a mistake in the removal can't go unnoticed.
    let bytes = strip(format, bytes).ok_or(Refused::Damaged)?;

    let (width, height) = reader(format, &bytes).into_dimensions().map_err(|_| Refused::Damaged)?;
    let pixels = u64::from(width) * u64::from(height);
    if pixels > limits.pixels {
        return Err(Refused::TooManyPixels { pixels, limit: limits.pixels });
    }
    let mut reader = reader(format, &bytes);
    let mut room = image::Limits::default();
    room.max_alloc = Some(limits.pixels.saturating_mul(4).saturating_add(64 * 1024 * 1024));
    reader.limits(room);
    reader.decode().map_err(|_| Refused::Damaged)?;
    Ok(Checked { bytes, format, width, height })
}

fn reader(format: Format, bytes: &[u8]) -> ImageReader<Cursor<&[u8]>> {
    let format = match format {
        Format::Png => ImageFormat::Png,
        Format::Jpeg => ImageFormat::Jpeg,
        Format::Webp => ImageFormat::WebP,
    };
    ImageReader::with_format(Cursor::new(bytes), format)
}
