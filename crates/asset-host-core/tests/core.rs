#![allow(clippy::unwrap_used, clippy::panic)]

use std::io::Cursor;

use asset_host_core::{Address, Checked, Format, Labels, Limits, Refused, check};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage, metadata::Orientation};

const SECRET: &[u8] = b"52.3702N 4.8952E";

fn picture(format: Format) -> Vec<u8> {
    let picture = RgbImage::from_fn(40, 30, |x, y| image::Rgb([x as u8 * 6, y as u8 * 8, 90]));
    let mut out = Cursor::new(Vec::new());
    DynamicImage::from(picture).write_to(&mut out, library(format)).unwrap();
    out.into_inner()
}

fn library(format: Format) -> ImageFormat {
    match format {
        Format::Png => ImageFormat::Png,
        Format::Jpeg => ImageFormat::Jpeg,
        Format::Webp => ImageFormat::WebP,
    }
}

/// EXIF as a phone writes it: turned a quarter, with a GPS part that holds the secret.
fn exif(way: u8) -> Vec<u8> {
    let mut out = b"II*\0\x08\0\0\0\x02\0".to_vec();
    out.extend([0x12, 0x01, 3, 0, 1, 0, 0, 0, way, 0, 0, 0]);
    out.extend([0x25, 0x88, 4, 0, 1, 0, 0, 0, 38, 0, 0, 0]);
    out.extend([0; 4]);
    out.extend([1, 0, 0x1d, 0, 2, 0, 16, 0, 0, 0, 56, 0, 0, 0, 0, 0, 0, 0]);
    out.extend(SECRET);
    out
}

fn png_chunk(name: &[u8; 4], content: &[u8]) -> Vec<u8> {
    let named = [name.as_slice(), content].concat();
    let mut out = (content.len() as u32).to_be_bytes().to_vec();
    out.extend(&named);
    out.extend(crc32fast::hash(&named).to_be_bytes());
    out
}

fn jpeg_segment(marker: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![0xff, marker];
    out.extend((content.len() as u16 + 2).to_be_bytes());
    out.extend(content);
    out
}

fn webp_chunk(name: &[u8; 4], content: &[u8]) -> Vec<u8> {
    let mut out = name.to_vec();
    out.extend((content.len() as u32).to_le_bytes());
    out.extend(content);
    out.extend(vec![0; content.len() % 2]);
    out
}

/// A picture with the secret in every place that its format has for it, and after its end.
fn telling(format: Format, way: u8) -> Vec<u8> {
    let plain = picture(format);
    let mut out = match format {
        Format::Png => {
            let text = [b"Comment\0".as_slice(), SECRET].concat();
            let xmp = [b"XML:com.adobe.xmp\0\0\0\0\0".as_slice(), SECRET].concat();
            let extra = [
                png_chunk(b"eXIf", &exif(way)),
                png_chunk(b"tEXt", &text),
                png_chunk(b"iTXt", &xmp),
                png_chunk(b"prVt", SECRET),
            ];
            [&plain[..33], &extra.concat(), &plain[33..]].concat()
        }
        Format::Jpeg => {
            let xmp = [b"http://ns.adobe.com/xap/1.0/\0".as_slice(), SECRET].concat();
            let extra = [
                jpeg_segment(0xe1, &[b"Exif\0\0".as_slice(), &exif(way)].concat()),
                jpeg_segment(0xe1, &xmp),
                jpeg_segment(0xed, SECRET),
                jpeg_segment(0xfe, SECRET),
            ];
            [&plain[..2], &extra.concat(), &plain[2..]].concat()
        }
        Format::Webp => {
            let chunks = [
                b"WEBP".to_vec(),
                webp_chunk(b"VP8X", &[0x0c, 0, 0, 0, 39, 0, 0, 29, 0, 0]),
                plain[12..].to_vec(),
                webp_chunk(b"EXIF", &exif(way)),
                webp_chunk(b"XMP ", SECRET),
                webp_chunk(b"prVt", SECRET),
            ];
            webp_chunk(b"RIFF", &chunks.concat())
        }
    };
    out.extend(SECRET);
    out
}

fn accept(bytes: &[u8]) -> Checked {
    check(bytes, Limits::default()).unwrap()
}

fn has_secret(bytes: &[u8]) -> bool {
    bytes.windows(SECRET.len()).any(|w| w == SECRET)
}

fn pixels(bytes: &[u8]) -> Vec<u8> {
    image::load_from_memory(bytes).unwrap().into_rgb8().into_raw()
}

fn way_up(format: Format, bytes: &[u8]) -> Orientation {
    let reader = ImageReader::with_format(Cursor::new(bytes), library(format));
    reader.into_decoder().unwrap().orientation().unwrap()
}

#[test]
fn accepts_every_format_and_finds_its_size() {
    for format in Format::ALL {
        let checked = accept(&picture(format));
        assert_eq!((checked.format, checked.width, checked.height), (format, 40, 30));
    }
}

#[test]
fn removes_the_location_and_everything_else_that_tells_on_the_maker() {
    for format in Format::ALL {
        let before = telling(format, 6);
        assert!(has_secret(&before), "{format:?}");
        let after = accept(&before).bytes;
        assert!(!has_secret(&after), "{format:?}");
        assert_eq!(pixels(&after), pixels(&before), "{format:?}");
    }
}

#[test]
fn keeps_which_way_is_up() {
    for format in Format::ALL {
        for (way, expected) in [(6, Orientation::Rotate90), (1, Orientation::NoTransforms)] {
            let after = accept(&telling(format, way)).bytes;
            assert_eq!(way_up(format, &after), expected, "{format:?}");
        }
    }
}

#[test]
fn keeps_the_colour_profile() {
    let profile = b"ICC_PROFILE\0\x01\x01the profile";
    let plain = picture(Format::Jpeg);
    let with = [&plain[..2], &jpeg_segment(0xe2, profile), &plain[2..]].concat();
    let after = accept(&with).bytes;
    assert!(after.windows(profile.len()).any(|w| w == profile));
}

#[test]
fn checking_twice_changes_nothing_more() {
    for format in Format::ALL {
        let once = accept(&telling(format, 6)).bytes;
        assert_eq!(accept(&once).bytes, once, "{format:?}");
    }
}

#[test]
fn refuses_other_types_whatever_they_claim() {
    let files: [&[u8]; 6] = [
        b"",
        b"GIF89a\x01\0\x01\0",
        b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>",
        b"<!doctype html><title>picture.png</title>",
        b"%PDF-1.7",
        b"RIFF\x04\0\0\0WAVE",
    ];
    for file in files {
        assert_eq!(check(file, Limits::default()).unwrap_err(), Refused::WrongType);
    }
}

#[test]
fn refuses_what_only_begins_like_a_picture() {
    for format in Format::ALL {
        let whole = picture(format);
        for end in 12..whole.len() {
            let refused = check(&whole[..end], Limits::default()).unwrap_err();
            assert_eq!(refused, Refused::Damaged, "{format:?} cut at {end}");
        }
        let page = [&whole[..12], b"<script>alert(1)</script>"].concat();
        assert_eq!(check(&page, Limits::default()).unwrap_err(), Refused::Damaged);
    }
}

#[test]
fn never_falls_over_on_changed_bytes() {
    for format in Format::ALL {
        let whole = telling(format, 6);
        for at in 0..whole.len() {
            for value in [0x00, 0x7f, 0xff] {
                let mut changed = whole.clone();
                changed[at] = value;
                let _ = check(&changed, Limits::default());
            }
        }
    }
}

#[test]
fn refuses_too_many_bytes_or_pixels() {
    let picture = picture(Format::Png);
    let size = picture.len() as u64;
    let limits = |bytes, pixels| Limits { bytes, pixels };
    assert!(check(&picture, limits(size, 1200)).is_ok());
    assert_eq!(check(&picture, limits(size - 1, 1200)).unwrap_err(), Refused::TooManyBytes { limit: size - 1 });
    assert_eq!(check(&picture, limits(size, 1199)).unwrap_err(), Refused::TooManyPixels { pixels: 1200, limit: 1199 });
}

#[test]
fn refuses_a_small_file_that_claims_to_be_huge_without_decoding_it() {
    let mut header = 60_000u32.to_be_bytes().to_vec();
    header.extend(60_000u32.to_be_bytes());
    header.extend([8, 6, 0, 0, 0]);
    let bomb = [
        b"\x89PNG\r\n\x1a\n".to_vec(),
        png_chunk(b"IHDR", &header),
        png_chunk(b"IDAT", &[0x78, 0x9c]),
        png_chunk(b"IEND", &[]),
    ];
    let refused = check(&bomb.concat(), Limits::default()).unwrap_err();
    assert!(matches!(refused, Refused::TooManyPixels { pixels: 3_600_000_000, .. }));
}

#[test]
fn an_address_reads_back_and_has_one_spelling() {
    for format in Format::ALL {
        let address = Address::random(format);
        assert_eq!(address.to_string().parse(), Ok(address));
    }
    let id = "0b5c0d6e-7c0f-4a55-9d0c-0a1b2c3d4e5f";
    assert!(format!("images/{id}.png").parse::<Address>().is_ok());
    for wrong in [
        format!("videos/{id}.png"),
        format!("images/{id}.gif"),
        format!("images/{id}.jpeg"),
        format!("images/{}.png", id.to_uppercase()),
        format!("images/{}.png", id.replace('-', "")),
        format!("images/{id}.png.png"),
        format!("images/../{id}.png"),
        format!("/images/{id}.png"),
        id.to_owned(),
        String::new(),
    ] {
        assert!(wrong.parse::<Address>().is_err(), "{wrong}");
    }
}

#[test]
fn labels_are_tidied_and_bounded() {
    let labels = Labels::new(["Portrait", " map ", "portrait"]).unwrap();
    assert_eq!(labels.into_vec(), ["map", "portrait"]);
    assert!(Labels::new(["épée"]).is_ok());
    assert!(Labels::new(["a".repeat(51)]).is_err());
    assert!(Labels::new([""]).is_err());
    assert!(Labels::new(["a\nb"]).is_err());
    assert!(Labels::new((0..21).map(|n| n.to_string())).is_err());
}
