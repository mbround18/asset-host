//! Removes metadata by copying only the parts of a file that are known to be needed. Whatever isn't
//! on the list goes, so a new kind of metadata doesn't slip through.
//!
//! `None` means that the file isn't built the way its format says.

use image::metadata::Orientation;

use crate::Format;

pub(crate) fn strip(format: Format, bytes: &[u8]) -> Option<Vec<u8>> {
    match format {
        Format::Png => png(bytes),
        Format::Jpeg => jpeg(bytes),
        Format::Webp => webp(bytes),
    }
}

const EXIF: &[u8] = b"Exif\0\0";

/// EXIF that says nothing but which way is up. `None` if the picture is upright already.
fn only_orientation(exif: &[u8]) -> Option<Vec<u8>> {
    let exif = exif.strip_prefix(EXIF).unwrap_or(exif);
    let way = Orientation::from_exif_chunk(exif)?;
    if way == Orientation::NoTransforms {
        return None;
    }
    let mut kept = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
    kept.extend([way.to_exif(), 0, 0, 0, 0, 0, 0, 0]);
    Some(kept)
}

fn be32(bytes: &[u8]) -> Option<usize> {
    usize::try_from(u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?)).ok()
}

fn le32(bytes: &[u8]) -> Option<usize> {
    usize::try_from(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?)).ok()
}

fn png(bytes: &[u8]) -> Option<Vec<u8>> {
    const KEPT: [&[u8; 4]; 18] = [
        b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"cHRM", b"gAMA", b"iCCP", b"sBIT", b"sRGB", b"cICP", b"mDCV",
        b"cLLI", b"bKGD", b"pHYs", b"acTL", b"fcTL", b"fdAT",
    ];
    let (start, mut rest) = bytes.split_at_checked(8)?;
    let mut out = start.to_vec();
    loop {
        let length = be32(rest)?;
        let (chunk, after) = rest.split_at_checked(length.checked_add(12)?)?;
        let name: &[u8; 4] = chunk.get(4..8)?.try_into().ok()?;
        if KEPT.contains(&name) {
            out.extend(chunk);
        } else if name == b"eXIf"
            && let Some(exif) = only_orientation(chunk.get(8..8 + length)?)
        {
            out.extend(u32::try_from(exif.len()).ok()?.to_be_bytes());
            let named = [b"eXIf", exif.as_slice()].concat();
            out.extend(&named);
            out.extend(crc32fast::hash(&named).to_be_bytes());
        }
        if name == b"IEND" {
            return Some(out);
        }
        rest = after;
    }
}

fn jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = bytes.get(..2)?.to_vec();
    let mut at = 2;
    loop {
        if *bytes.get(at)? != 0xff {
            return None;
        }
        // Any number of 0xff may come before a marker.
        while *bytes.get(at)? == 0xff {
            at += 1;
        }
        let marker = *bytes.get(at)?;
        at += 1;
        if marker == 0xd9 {
            out.extend([0xff, marker]);
            return Some(out);
        }
        let length = usize::from(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
        let segment = bytes.get(at..at.checked_add(length)?)?;
        let content = segment.get(2..)?;
        at += length;
        match marker {
            // Tables, frame headers and the start of a scan.
            0xc0..=0xcf | 0xda..=0xdd => push(&mut out, marker, content)?,
            // JFIF, without the small copy of the picture it may contain.
            0xe0 if content.starts_with(b"JFIF\0") => {
                let mut kept = content.get(..12)?.to_vec();
                kept.extend([0, 0]);
                push(&mut out, marker, &kept)?;
            }
            0xe1 if content.starts_with(EXIF) => {
                if let Some(exif) = only_orientation(content) {
                    push(&mut out, marker, &[EXIF, &exif].concat())?;
                }
            }
            0xe2 if content.starts_with(b"ICC_PROFILE\0") => push(&mut out, marker, content)?,
            // How the colours are stored.
            0xee if content.starts_with(b"Adobe") => push(&mut out, marker, content.get(..12)?)?,
            0xe0..=0xef | 0xfe => {}
            _ => return None,
        }
        if marker == 0xda {
            let begin = at;
            // The compressed data goes on until a marker that isn't part of it.
            while !(*bytes.get(at)? == 0xff && !matches!(*bytes.get(at + 1)?, 0x00 | 0xd0..=0xd7 | 0xff)) {
                at += 1;
            }
            out.extend(bytes.get(begin..at)?);
        }
    }
}

fn push(out: &mut Vec<u8>, marker: u8, content: &[u8]) -> Option<()> {
    out.extend([0xff, marker]);
    out.extend(u16::try_from(content.len() + 2).ok()?.to_be_bytes());
    out.extend(content);
    Some(())
}

const HAS_EXIF: u8 = 0x08;
const HAS_XMP: u8 = 0x04;

fn webp(bytes: &[u8]) -> Option<Vec<u8>> {
    let length = le32(bytes.get(4..)?)?;
    let mut rest = bytes.get(12..length.checked_add(8)?)?;
    let mut out = b"RIFF\0\0\0\0WEBP".to_vec();
    let mut flags = None;
    let mut has_exif = false;
    while !rest.is_empty() {
        let (name, content, after) = webp_chunk(rest)?;
        match name {
            b"VP8X" => {
                flags = Some(out.len() + 8);
                push_webp(&mut out, name, content)?;
            }
            b"VP8 " | b"VP8L" | b"ALPH" | b"ANIM" | b"ICCP" => push_webp(&mut out, name, content)?,
            b"ANMF" => {
                let (header, mut inner) = content.split_at_checked(16)?;
                let mut frame = header.to_vec();
                while !inner.is_empty() {
                    let (name, content, after) = webp_chunk(inner)?;
                    if matches!(name, b"VP8 " | b"VP8L" | b"ALPH") {
                        push_webp(&mut frame, name, content)?;
                    }
                    inner = after;
                }
                push_webp(&mut out, name, &frame)?;
            }
            b"EXIF" if !has_exif => {
                if let Some(exif) = only_orientation(content) {
                    push_webp(&mut out, name, &exif)?;
                    has_exif = true;
                }
            }
            _ => {}
        }
        rest = after;
    }
    if let Some(flags) = flags {
        let flags = out.get_mut(flags)?;
        *flags &= !(HAS_EXIF | HAS_XMP);
        if has_exif {
            *flags |= HAS_EXIF;
        }
    }
    let length = u32::try_from(out.len() - 8).ok()?.to_le_bytes();
    out.get_mut(4..8)?.copy_from_slice(&length);
    Some(out)
}

/// The name and content of the first chunk, and what comes after it.
fn webp_chunk(bytes: &[u8]) -> Option<(&[u8; 4], &[u8], &[u8])> {
    let name = bytes.get(..4)?.try_into().ok()?;
    let length = le32(bytes.get(4..)?)?;
    let end = length.checked_add(8)?;
    let content = bytes.get(8..end)?;
    // An odd length is followed by a byte of padding, which some programs forget at the very end.
    Some((name, content, bytes.get(end + length % 2..).unwrap_or_default()))
}

fn push_webp(out: &mut Vec<u8>, name: &[u8; 4], content: &[u8]) -> Option<()> {
    out.extend(name);
    out.extend(u32::try_from(content.len()).ok()?.to_le_bytes());
    out.extend(content);
    if content.len() % 2 == 1 {
        out.push(0);
    }
    Some(())
}
