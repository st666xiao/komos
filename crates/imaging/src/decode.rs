//! Memory limits for handing a page to libvips.
//!
//! `vips_thumbnail_source` decodes most pages in scanline order, so a 148 MP
//! baseline JPEG needs about 80 MB. Progressive or multi-scan JPEG, interlaced
//! PNG and lossless WebP decoders hold the whole frame instead, and only those
//! need a tighter limit.

use crate::ImageError;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::sync::{Mutex, MutexGuard};

/// Pages up to this size are accepted whatever their format.
pub(crate) const MAX_PIXELS: u64 = 64_000_000;
pub(crate) const MAX_AXIS: u32 = 32_768;
/// Bounds decoding time of the larger pages.
const MAX_LARGE_PIXELS: u64 = 200_000_000;
/// Whole-frame decoder buffer allowed above `MAX_PIXELS`. Pages below it can
/// already need 512 MB (64 MP CMYK progressive JPEG), so the peak does not rise.
const MAX_FRAME_BYTES: u64 = 448 * 1024 * 1024;
/// Decoders larger than this run one at a time.
const SERIAL_FRAME_BYTES: u64 = 128 * 1024 * 1024;
const MAX_SEGMENTS: usize = 10_000;

static LARGE_FRAME: Mutex<()> = Mutex::new(());

/// Held while libvips decodes; serializes decoders that buffer a large frame.
pub(crate) struct Permit {
    _large: Option<MutexGuard<'static, ()>>,
}

/// Check a page whose header reports `width` × `height` before decoding it.
/// Only `thumbnail` may pass `allow_large`. Leaves `input` at its start.
pub(crate) fn admit(
    input: &mut File,
    media_type: &str,
    width: u32,
    height: u32,
    allow_large: bool,
) -> Result<Permit, ImageError> {
    let pixels = u64::from(width) * u64::from(height);
    if width > MAX_AXIS || height > MAX_AXIS || pixels > MAX_LARGE_PIXELS {
        return Err(ImageError::TooLarge);
    }
    if pixels > MAX_PIXELS && !allow_large {
        return Err(ImageError::TooLarge);
    }
    input.rewind()?;
    let frame = frame_bytes(&mut BufReader::new(&*input), media_type, width, height)?;
    input.rewind()?;
    if pixels > MAX_PIXELS && frame.is_none_or(|bytes| bytes > MAX_FRAME_BYTES) {
        return Err(ImageError::TooLarge);
    }
    let large = frame.unwrap_or(pixels * 4) > SERIAL_FRAME_BYTES;
    Ok(Permit {
        _large: large.then(|| {
            LARGE_FRAME
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        }),
    })
}

/// Upper bound on what the decoder buffers for the whole frame: 0 when it
/// streams, `None` when the format or header is not understood.
fn frame_bytes(
    input: &mut (impl Read + Seek),
    media_type: &str,
    width: u32,
    height: u32,
) -> io::Result<Option<u64>> {
    let result = match media_type {
        "image/jpeg" => jpeg(input, width, height),
        "image/png" => png(input, width, height),
        "image/webp" => webp(input, width, height),
        _ => return Ok(None),
    };
    match result {
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
        result => result,
    }
}

fn take<const N: usize>(input: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn skip(input: &mut (impl Read + Seek), bytes: u64) -> io::Result<()> {
    input.seek(SeekFrom::Current(bytes as i64)).map(drop)
}

/// libjpeg keeps every DCT coefficient (two bytes) for progressive files and
/// for baseline files whose first scan does not hold all components.
fn jpeg(input: &mut (impl Read + Seek), width: u32, height: u32) -> io::Result<Option<u64>> {
    if take::<2>(input)? != [0xff, 0xd8] {
        return Ok(None);
    }
    let mut frame = None;
    for _ in 0..MAX_SEGMENTS {
        let [prefix, mut marker] = take::<2>(input)?;
        if prefix != 0xff {
            return Ok(None);
        }
        while marker == 0xff {
            [marker] = take::<1>(input)?;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        let length = u64::from(u16::from_be_bytes(take(input)?));
        let Some(length) = length.checked_sub(2) else {
            return Ok(None);
        };
        match marker {
            0xc0..=0xc2 => {
                if frame.is_some() || length < 6 {
                    return Ok(None);
                }
                let head: [u8; 6] = take(input)?;
                let rows = u16::from_be_bytes([head[1], head[2]]);
                let columns = u16::from_be_bytes([head[3], head[4]]);
                let components = usize::from(head[5]);
                if head[0] != 8
                    || u32::from(columns) != width
                    || u32::from(rows) != height
                    || !(1..=4).contains(&components)
                    || length != 6 + 3 * components as u64
                {
                    return Ok(None);
                }
                let mut sampling = Vec::with_capacity(components);
                for _ in 0..components {
                    let [_, factors, _] = take::<3>(input)?;
                    let (across, down) = (u64::from(factors >> 4), u64::from(factors & 15));
                    if !(1..=4).contains(&across) || !(1..=4).contains(&down) {
                        return Ok(None);
                    }
                    sampling.push((across, down));
                }
                frame = Some((marker, sampling));
            }
            // Lossless, hierarchical and arithmetic-coded processes.
            0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => return Ok(None),
            0xda => {
                let Some((process, sampling)) = frame else {
                    return Ok(None);
                };
                let [in_scan] = take::<1>(input)?;
                if process != 0xc2 && usize::from(in_scan) == sampling.len() {
                    return Ok(Some(0));
                }
                return Ok(Some(coefficient_bytes(width, height, &sampling)));
            }
            0xd8 | 0xd9 => return Ok(None),
            _ => skip(input, length)?,
        }
    }
    Ok(None)
}

fn coefficient_bytes(width: u32, height: u32, sampling: &[(u64, u64)]) -> u64 {
    let widest = sampling.iter().map(|s| s.0).max().unwrap_or(1);
    let tallest = sampling.iter().map(|s| s.1).max().unwrap_or(1);
    let mcus = u64::from(width).div_ceil(8 * widest) * u64::from(height).div_ceil(8 * tallest);
    let blocks: u64 = sampling.iter().map(|(across, down)| across * down).sum();
    mcus * blocks * 64 * 2
}

/// Interlaced PNG is decoded to a full frame. `tRNS` may add an alpha band.
fn png(input: &mut (impl Read + Seek), width: u32, height: u32) -> io::Result<Option<u64>> {
    skip(input, 16)?;
    let header: [u8; 13] = take(input)?;
    if header[12] == 0 {
        return Ok(Some(0));
    }
    let bands = match header[9] {
        0 | 4 => 2,
        _ => 4,
    };
    let sample = if header[8] == 16 { 2 } else { 1 };
    Ok(Some(u64::from(width) * u64::from(height) * bands * sample))
}

/// Lossy WebP is scaled while decoding; lossless WebP and the alpha plane are
/// decoded in full. Animations are not accepted.
fn webp(input: &mut (impl Read + Seek), width: u32, height: u32) -> io::Result<Option<u64>> {
    let pixels = u64::from(width) * u64::from(height);
    skip(input, 12)?;
    let mut alpha = false;
    for _ in 0..MAX_SEGMENTS {
        let kind: [u8; 4] = take(input)?;
        let length = u64::from(u32::from_le_bytes(take(input)?));
        match &kind {
            b"VP8 " => return Ok(Some(if alpha { pixels * 5 } else { 0 })),
            b"VP8L" => return Ok(Some(pixels * 4)),
            b"ANIM" | b"ANMF" => return Ok(None),
            b"ALPH" => alpha = true,
            b"VP8X" if length >= 1 => {
                let [flags] = take::<1>(input)?;
                if flags & 0x02 != 0 {
                    return Ok(None);
                }
                skip(input, length - 1 + (length & 1))?;
                continue;
            }
            _ => {}
        }
        skip(input, length + (length & 1))?;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn jpeg_bytes(sof: u8, sampling: &[u8], in_scan: u8) -> Option<u64> {
        let mut data = vec![0xff, 0xd8];
        // A large colour profile and fill bytes come before the frame header.
        data.extend_from_slice(&[0xff, 0xe2, 0xff, 0xff]);
        data.resize(data.len() + 0xfffd, 0);
        data.extend_from_slice(&[0xff, 0xff, 0xff, sof, 0]);
        data.push(8 + 3 * sampling.len() as u8);
        data.push(8);
        data.extend_from_slice(&10_240_u16.to_be_bytes());
        data.extend_from_slice(&14_471_u16.to_be_bytes());
        data.push(sampling.len() as u8);
        for factors in sampling {
            data.extend_from_slice(&[0, *factors, 0]);
        }
        data.extend_from_slice(&[0xff, 0xda, 0, 8, in_scan]);
        frame_bytes(&mut Cursor::new(data), "image/jpeg", 14_471, 10_240).unwrap()
    }

    #[test]
    fn frame_buffers_match_the_measured_decoders() {
        assert_eq!(jpeg_bytes(0xc0, &[0x22, 0x11, 0x11], 3), Some(0));
        assert_eq!(jpeg_bytes(0xc1, &[0x11], 1), Some(0));
        let coefficients = 905 * 640 * 6 * 128;
        assert_eq!(jpeg_bytes(0xc2, &[0x22, 0x11, 0x11], 3), Some(coefficients));
        assert_eq!(jpeg_bytes(0xc0, &[0x22, 0x11, 0x11], 1), Some(coefficients));
        // The largest page in the real library fits even when progressive.
        assert!(coefficients <= MAX_FRAME_BYTES);
        assert_eq!(jpeg_bytes(0xc9, &[0x22, 0x11, 0x11], 3), None);
        assert_eq!(jpeg_bytes(0xc2, &[0x22, 0x01, 0x11], 3), None);
        // Truncated header.
        let cut = Cursor::new(vec![0xff, 0xd8, 0xff]);
        assert_eq!(
            frame_bytes(&mut { cut }, "image/jpeg", 10, 10).unwrap(),
            None
        );
    }

    #[test]
    fn jpeg_header_must_agree_with_the_probed_size() {
        let mut data = vec![0xff, 0xd8, 0xff, 0xc0, 0, 11, 8];
        data.extend_from_slice(&[0x40, 0, 0x40, 0, 1, 1, 0x11, 0]);
        data.extend_from_slice(&[0xff, 0xda, 0, 8, 1]);
        let probe = |width, height| {
            frame_bytes(&mut Cursor::new(&data), "image/jpeg", width, height).unwrap()
        };
        assert_eq!(probe(16_384, 16_384), Some(0));
        assert_eq!(probe(8000, 8001), None);
    }

    #[test]
    fn webp_animation_flag_is_not_accepted() {
        let webp = |flags: u8| {
            let mut data = b"RIFF\0\0\0\0WEBPVP8X".to_vec();
            data.extend_from_slice(&[10, 0, 0, 0, flags, 0, 0, 0]);
            data.extend_from_slice(&[0; 6]);
            data.extend_from_slice(b"VP8 \x0a\0\0\0");
            frame_bytes(&mut Cursor::new(data), "image/webp", 10, 10).unwrap()
        };
        assert_eq!(webp(0), Some(0));
        assert_eq!(webp(0x02), None);
    }

    #[test]
    fn unknown_formats_have_no_bound() {
        for media_type in ["image/gif", "image/avif", "image/tiff", "image/jxl"] {
            let mut input = Cursor::new(vec![0; 64]);
            assert_eq!(frame_bytes(&mut input, media_type, 10, 10).unwrap(), None);
        }
    }
}
