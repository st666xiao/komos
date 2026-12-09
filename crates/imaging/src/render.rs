use crate::decode::{self, MAX_AXIS};
use crate::{Format, ImageError, ImageSource, copy_exact};
use bytes::Bytes;
use libloading::Library;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::ptr::{NonNull, null, null_mut};
use std::sync::OnceLock;

pub(crate) const MAX_OUTPUT: u64 = 16 * 1024 * 1024;
const SIZE_DOWN: c_int = 2;

const THEME_IMAGE_MAX_BYTES: usize = 5 * 1024 * 1024;
const THEME_IMAGE_MAX_AXIS: u32 = 8192;
const THEME_IMAGE_MAX_PIXELS: u64 = 16_000_000;
const THEME_IMAGE_MAX_EDGE: u32 = 2560;

#[derive(Debug, Clone)]
pub struct ReencodedWebp {
    pub bytes: Bytes,
    pub width: u32,
    pub height: u32,
    pub source_media_type: &'static str,
}

type Object = *mut c_void;
type Descriptor = unsafe extern "C" fn(c_int) -> Object;
type SetInt = unsafe extern "C" fn(c_int);
type Unref = unsafe extern "C" fn(Object);
type Thumbnail = unsafe extern "C" fn(Object, *mut Object, c_int, ...) -> c_int;
type Save = unsafe extern "C" fn(Object, Object, ...) -> c_int;
type CopyImage = unsafe extern "C" fn(Object, *mut Object, ...) -> c_int;
type GetFields = unsafe extern "C" fn(Object) -> *mut *mut c_char;
type RemoveField = unsafe extern "C" fn(Object, *const c_char) -> c_int;
type FreeStrings = unsafe extern "C" fn(*mut *mut c_char);

struct Vips {
    _library: Library,
    source: Descriptor,
    target: Descriptor,
    thumbnail: Thumbnail,
    save_jpeg: Save,
    save_png: Save,
    save_webp: Save,
    get_width: ImageAxis,
    get_height: ImageAxis,
    copy: CopyImage,
    get_fields: GetFields,
    remove_field: RemoveField,
    free_strings: FreeStrings,
    unref: Unref,
    error_buffer: unsafe extern "C" fn() -> *const c_char,
    error_clear: unsafe extern "C" fn(),
}

struct VipsObject<'a> {
    vips: &'a Vips,
    pointer: NonNull<c_void>,
}

impl Drop for VipsObject<'_> {
    fn drop(&mut self) {
        // Each handle owns exactly one GObject reference.
        unsafe { (self.vips.unref)(self.pointer.as_ptr()) };
    }
}

impl Vips {
    fn load() -> Result<Self, String> {
        let path = std::env::var_os("KOMGA_RS_VIPS_LIBRARY").unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                "libvips.42.dylib"
            } else {
                "libvips.so.42"
            }
            .into()
        });
        // These signatures are the stable libvips and GObject C ABI. Retain
        // the library handle for the lifetime of every function pointer.
        unsafe {
            let library = Library::new(path).map_err(|e| e.to_string())?;
            let init = *library
                .get::<unsafe extern "C" fn(*const c_char) -> c_int>(b"vips_init")
                .map_err(|e| e.to_string())?;
            let concurrency = *library
                .get::<SetInt>(b"vips_concurrency_set")
                .map_err(|e| e.to_string())?;
            let cache = *library
                .get::<SetInt>(b"vips_cache_set_max")
                .map_err(|e| e.to_string())?;
            let block = *library
                .get::<SetInt>(b"vips_block_untrusted_set")
                .map_err(|e| e.to_string())?;
            let vips = Self {
                source: *library
                    .get(b"vips_source_new_from_descriptor")
                    .map_err(|e| e.to_string())?,
                target: *library
                    .get(b"vips_target_new_to_descriptor")
                    .map_err(|e| e.to_string())?,
                thumbnail: *library
                    .get(b"vips_thumbnail_source")
                    .map_err(|e| e.to_string())?,
                save_jpeg: *library
                    .get(b"vips_jpegsave_target")
                    .map_err(|e| e.to_string())?,
                save_png: *library
                    .get(b"vips_pngsave_target")
                    .map_err(|e| e.to_string())?,
                save_webp: *library
                    .get(b"vips_webpsave_target")
                    .map_err(|e| e.to_string())?,
                get_width: *library
                    .get(b"vips_image_get_width")
                    .map_err(|e| e.to_string())?,
                get_height: *library
                    .get(b"vips_image_get_height")
                    .map_err(|e| e.to_string())?,
                copy: *library.get(b"vips_copy").map_err(|e| e.to_string())?,
                get_fields: *library
                    .get(b"vips_image_get_fields")
                    .map_err(|e| e.to_string())?,
                remove_field: *library
                    .get(b"vips_image_remove")
                    .map_err(|e| e.to_string())?,
                free_strings: *library.get(b"g_strfreev").map_err(|e| e.to_string())?,
                unref: *library.get(b"g_object_unref").map_err(|e| e.to_string())?,
                error_buffer: *library
                    .get(b"vips_error_buffer")
                    .map_err(|e| e.to_string())?,
                error_clear: *library
                    .get(b"vips_error_clear")
                    .map_err(|e| e.to_string())?,
                _library: library,
            };
            if init(c"komga-rs".as_ptr()) != 0 {
                return Err(vips.error());
            }
            concurrency(1);
            cache(0);
            block(1);
            Ok(vips)
        }
    }

    fn resize(&self, input: &File, width: u32, height: u32) -> Result<VipsObject<'_>, ImageError> {
        self.resize_with_option(input, width, height, None)
    }

    fn resize_with_option(
        &self,
        input: &File,
        width: u32,
        height: u32,
        option_string: Option<&CStr>,
    ) -> Result<VipsObject<'_>, ImageError> {
        // libvips duplicates the descriptor and retains the source for lazy reads.
        unsafe {
            let source = self.object((self.source)(input.as_raw_fd()))?;
            let mut image = null_mut();
            let status = if let Some(opts) = option_string {
                (self.thumbnail)(
                    source.pointer.as_ptr(),
                    &mut image,
                    width as c_int,
                    c"height".as_ptr(),
                    height as c_int,
                    c"size".as_ptr(),
                    SIZE_DOWN,
                    c"option-string".as_ptr(),
                    opts.as_ptr(),
                    null::<c_char>(),
                )
            } else {
                (self.thumbnail)(
                    source.pointer.as_ptr(),
                    &mut image,
                    width as c_int,
                    c"height".as_ptr(),
                    height as c_int,
                    c"size".as_ptr(),
                    SIZE_DOWN,
                    null::<c_char>(),
                )
            };
            if status != 0 {
                return Err(ImageError::Render(self.error()));
            }
            self.object(image)
        }
    }

    /// A lazy copy of `image` without EXIF, XMP, IPTC or ICC metadata.
    ///
    /// Savers still get `strip=TRUE`, but libvips 8.14.0 and 8.14.1 (Debian
    /// bookworm, our Docker image) ignore it in webpsave and write the EXIF,
    /// XMP and ICC chunks anyway; savers also rebuild EXIF from the `exif-*`
    /// fields. Removing the fields first holds on every libvips version.
    fn without_metadata<'a>(
        &'a self,
        image: &VipsObject<'a>,
    ) -> Result<VipsObject<'a>, ImageError> {
        // vips_copy shares the pixels and duplicates the metadata table, so
        // removing fields from the copy leaves `image` untouched.
        unsafe {
            let mut copy = null_mut();
            if (self.copy)(image.pointer.as_ptr(), &mut copy, null::<c_char>()) != 0 {
                return Err(ImageError::Render(self.error()));
            }
            let copy = self.object(copy)?;
            let fields = (self.get_fields)(copy.pointer.as_ptr());
            if !fields.is_null() {
                let mut index = 0;
                while let Some(name) = NonNull::new(*fields.add(index)) {
                    if is_private_metadata(CStr::from_ptr(name.as_ptr()).to_bytes()) {
                        (self.remove_field)(copy.pointer.as_ptr(), name.as_ptr());
                    }
                    index += 1;
                }
                (self.free_strings)(fields);
            }
            Ok(copy)
        }
    }

    fn error(&self) -> String {
        // libvips owns this NUL-terminated buffer until vips_error_clear.
        unsafe {
            let pointer = (self.error_buffer)();
            let message = if pointer.is_null() {
                "libvips operation failed".to_owned()
            } else {
                CStr::from_ptr(pointer).to_string_lossy().into_owned()
            };
            (self.error_clear)();
            message
        }
    }

    fn object(&self, pointer: Object) -> Result<VipsObject<'_>, ImageError> {
        NonNull::new(pointer)
            .map(|pointer| VipsObject {
                vips: self,
                pointer,
            })
            .ok_or_else(|| ImageError::Render(self.error()))
    }
}

/// Metadata a saver could write out: EXIF (including the `exif-ifd*` fields it is
/// rebuilt from), XMP, IPTC and the ICC profile.
fn is_private_metadata(name: &[u8]) -> bool {
    name.starts_with(b"exif-") || matches!(name, b"xmp-data" | b"iptc-data" | b"icc-profile-data")
}

fn renderer() -> Result<&'static Vips, ImageError> {
    static VIPS: OnceLock<Result<Vips, String>> = OnceLock::new();
    VIPS.get_or_init(Vips::load)
        .as_ref()
        .map_err(|error| ImageError::RendererUnavailable(error.clone()))
}

fn page_file(
    scratch: &Path,
    picture: &ImageSource,
    pdfium: &komga_archive::pdf::Pdfium,
) -> Result<File, ImageError> {
    if picture.is_pdf() {
        return picture.open_pdf(pdfium, false);
    }
    let mut input = tempfile::tempfile_in(scratch)?;
    picture.read(|reader| copy_exact(reader, &mut input, picture.size()))?;
    Ok(input)
}

pub(crate) fn thumbnail(
    scratch: &Path,
    picture: &ImageSource,
    width: Option<u32>,
    format: Format,
    pdfium: &komga_archive::pdf::Pdfium,
) -> Result<Bytes, ImageError> {
    if picture.size() > komga_archive::MAX_PAGE_BYTES {
        return Err(ImageError::TooLarge);
    }
    let vips = renderer()?;
    let mut input = page_file(scratch, picture, pdfium)?;
    input.rewind()?;
    let header = komga_archive::probe_image_reader(&mut input)?;
    let (media_type, input_width, input_height) = header
        .and_then(|header| Some((header.image.media_type, header.width?, header.height?)))
        .ok_or_else(|| ImageError::Render("cannot determine image dimensions".into()))?;
    // Full-size output is only used for PDF pages and never needs the larger limit.
    let _decode = decode::admit(
        &mut input,
        media_type,
        input_width,
        input_height,
        width.is_some(),
    )?;
    let target_width = width.unwrap_or(input_width);
    let target_height = if picture.is_pdf() {
        width.unwrap_or(input_height)
    } else {
        4096
    };
    let mut output = tempfile::tempfile_in(scratch)?;

    // libvips duplicates both descriptors. These seekable files and descriptors
    // stay live until the pipeline, including its lazy JPEG sink, has finished.
    unsafe {
        let target = vips.object((vips.target)(output.as_raw_fd()))?;
        let image = vips.resize(&input, target_width, target_height)?;
        let image = vips.without_metadata(&image)?;
        let image = image.pointer.as_ptr();
        let target = target.pointer.as_ptr();
        let status = match format {
            Format::Jpeg => (vips.save_jpeg)(
                image,
                target,
                c"Q".as_ptr(),
                85 as c_int,
                c"strip".as_ptr(),
                1 as c_int,
                null::<c_char>(),
            ),
            Format::Png => (vips.save_png)(
                image,
                target,
                c"strip".as_ptr(),
                1 as c_int,
                null::<c_char>(),
            ),
        };
        if status != 0 {
            return Err(ImageError::Render(vips.error()));
        }
    }

    let size = output.metadata()?.len();
    let max = if width.is_some() {
        MAX_OUTPUT
    } else {
        komga_archive::MAX_PAGE_BYTES
    };
    if size == 0 || size > max {
        return Err(ImageError::TooLarge);
    }
    output.rewind()?;
    let mut encoded = Vec::with_capacity(size as usize);
    output.read_to_end(&mut encoded)?;
    Ok(encoded.into())
}

const MAX_BOUNDED_INPUT_BYTES: usize = 10 * 1024 * 1024;

/// Resize raw uploaded/downloaded image bytes so neither dimension exceeds `max_width`/`max_height`.
/// The caller must hold a shared heavy-work permit.
pub(crate) fn thumbnail_bytes(
    scratch: &Path,
    data: &[u8],
    max_width: u32,
    max_height: u32,
    format: Format,
) -> Result<Bytes, ImageError> {
    if data.is_empty() {
        return Err(ImageError::Render("empty image".into()));
    }
    if data.len() > MAX_BOUNDED_INPUT_BYTES {
        return Err(ImageError::TooLarge);
    }
    let vips = renderer()?;
    let mut input = tempfile::tempfile_in(scratch)?;
    input.write_all(data)?;
    input.rewind()?;
    let header = komga_archive::probe_image_reader(&mut input)?
        .ok_or_else(|| ImageError::Render("unsupported image format".into()))?;
    if !matches!(
        header.image.media_type,
        "image/jpeg" | "image/png" | "image/webp" | "image/gif" | "image/avif"
    ) {
        return Err(ImageError::Render("unsupported image format".into()));
    }
    let (input_width, input_height) = header
        .width
        .zip(header.height)
        .ok_or_else(|| ImageError::Render("cannot determine image dimensions".into()))?;
    if input_width == 0 || input_height == 0 {
        return Err(ImageError::TooLarge);
    }
    let _decode = decode::admit(
        &mut input,
        header.image.media_type,
        input_width,
        input_height,
        false,
    )?;
    input.rewind()?;
    let mut output = tempfile::tempfile_in(scratch)?;
    unsafe {
        let target = vips.object((vips.target)(output.as_raw_fd()))?;
        let image = vips.resize(&input, max_width, max_height)?;
        let image = vips.without_metadata(&image)?;
        let image = image.pointer.as_ptr();
        let target = target.pointer.as_ptr();
        let status = match format {
            Format::Jpeg => (vips.save_jpeg)(
                image,
                target,
                c"Q".as_ptr(),
                85 as c_int,
                c"strip".as_ptr(),
                1 as c_int,
                null::<c_char>(),
            ),
            Format::Png => (vips.save_png)(
                image,
                target,
                c"strip".as_ptr(),
                1 as c_int,
                null::<c_char>(),
            ),
        };
        if status != 0 {
            return Err(ImageError::Render(vips.error()));
        }
    }
    let size = output.metadata()?.len();
    if size == 0 || size > MAX_OUTPUT {
        return Err(ImageError::TooLarge);
    }
    output.rewind()?;
    let mut encoded = Vec::with_capacity(size as usize);
    output.read_to_end(&mut encoded)?;
    Ok(encoded.into())
}

fn is_animated_webp(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return false;
    }
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_len = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        if chunk_id == b"ANIM" || chunk_id == b"ANMF" {
            return true;
        }
        let padded = chunk_len.saturating_add(chunk_len & 1);
        match pos.checked_add(8).and_then(|p| p.checked_add(padded)) {
            Some(next) if next <= bytes.len() => pos = next,
            _ => break,
        }
    }
    false
}

/// Drops the EXIF, XMP and ICC chunks from a WebP file and clears their VP8X flags.
///
/// libvips 8.14.0 and 8.14.1 ignore `strip` in webpsave and always write an
/// EXIF chunk: with the private fields removed it is rebuilt from the image's
/// resolution and size, which is harmless but is still metadata.
fn strip_webp_metadata(bytes: Vec<u8>) -> Result<Vec<u8>, ImageError> {
    const VP8X_ICC: u8 = 0x20;
    const VP8X_EXIF: u8 = 0x08;
    const VP8X_XMP: u8 = 0x04;
    let invalid = || ImageError::Render("invalid webp output".into());
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return Err(invalid());
    }
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(&bytes[..12]);
    let mut pos = 12;
    while pos < bytes.len() {
        let header = bytes.get(pos..pos + 8).ok_or_else(invalid)?;
        let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        let end = len
            .checked_add(len & 1)
            .and_then(|padded| (pos + 8).checked_add(padded))
            .filter(|&end| end <= bytes.len())
            .ok_or_else(invalid)?;
        let kind = &header[..4];
        if !matches!(kind, b"EXIF" | b"XMP " | b"ICCP") {
            let start = out.len();
            out.extend_from_slice(&bytes[pos..end]);
            if kind == b"VP8X" && len > 0 {
                out[start + 8] &= !(VP8X_ICC | VP8X_EXIF | VP8X_XMP);
            }
        }
        pos = end;
    }
    let riff_size = u32::try_from(out.len() - 8).map_err(|_| invalid())?;
    out[4..8].copy_from_slice(&riff_size.to_le_bytes());
    Ok(out)
}

/// Re-encode a validated theme or appearance background image (PNG/JPEG/WebP) into a
/// metadata-stripped static WebP whose longest edge does not exceed 2560 pixels.
/// The caller must hold both the theme-image concurrency permit (1) and a heavy-work permit.
pub(crate) fn reencode_theme_webp(
    scratch: &Path,
    data: &[u8],
) -> Result<ReencodedWebp, ImageError> {
    if data.is_empty() {
        return Err(ImageError::Render("empty image".into()));
    }
    if data.len() > THEME_IMAGE_MAX_BYTES {
        return Err(ImageError::TooLarge);
    }
    let mut input = tempfile::tempfile_in(scratch)?;
    input.write_all(data)?;
    input.rewind()?;

    let header = komga_archive::probe_image_reader(&mut input)?
        .ok_or_else(|| ImageError::Render("unsupported image format".into()))?;
    let source_media_type = header.image.media_type;
    if !matches!(source_media_type, "image/png" | "image/jpeg" | "image/webp") {
        return Err(ImageError::Render("unsupported image format".into()));
    }
    let (input_width, input_height) = header
        .width
        .zip(header.height)
        .ok_or_else(|| ImageError::Render("cannot determine image dimensions".into()))?;
    if input_width == 0
        || input_height == 0
        || input_width > THEME_IMAGE_MAX_AXIS
        || input_height > THEME_IMAGE_MAX_AXIS
        || u64::from(input_width) * u64::from(input_height) > THEME_IMAGE_MAX_PIXELS
    {
        return Err(ImageError::TooLarge);
    }

    let vips = renderer()?;
    input.rewind()?;
    let option = if source_media_type == "image/webp" {
        Some(c"n=1")
    } else {
        None
    };
    let mut output = tempfile::tempfile_in(scratch)?;
    let (out_width, out_height) = unsafe {
        let target = vips.object((vips.target)(output.as_raw_fd()))?;
        let image =
            vips.resize_with_option(&input, THEME_IMAGE_MAX_EDGE, THEME_IMAGE_MAX_EDGE, option)?;
        let raw_w = (vips.get_width)(image.pointer.as_ptr());
        let raw_h = (vips.get_height)(image.pointer.as_ptr());
        if raw_w <= 0
            || raw_h <= 0
            || raw_w as u32 > THEME_IMAGE_MAX_EDGE
            || raw_h as u32 > THEME_IMAGE_MAX_EDGE
        {
            return Err(ImageError::TooLarge);
        }
        let image = vips.without_metadata(&image)?;
        let status = (vips.save_webp)(
            image.pointer.as_ptr(),
            target.pointer.as_ptr(),
            c"Q".as_ptr(),
            85 as c_int,
            c"strip".as_ptr(),
            1 as c_int,
            null::<c_char>(),
        );
        if status != 0 {
            return Err(ImageError::Render(vips.error()));
        }
        (raw_w as u32, raw_h as u32)
    };

    let size = output.metadata()?.len();
    if size == 0 || size > MAX_OUTPUT {
        return Err(ImageError::TooLarge);
    }
    output.rewind()?;
    let mut encoded = Vec::with_capacity(size as usize);
    output.read_to_end(&mut encoded)?;
    let encoded = strip_webp_metadata(encoded)?;

    let probed = komga_archive::probe_image_reader(encoded.as_slice())?
        .ok_or_else(|| ImageError::Render("invalid reencoded webp output".into()))?;
    if probed.image.media_type != "image/webp" || is_animated_webp(&encoded) {
        return Err(ImageError::Render(
            "reencoded output is not static webp".into(),
        ));
    }

    Ok(ReencodedWebp {
        bytes: encoded.into(),
        width: out_width,
        height: out_height,
        source_media_type,
    })
}

/// Larger pages would hold two full raw frames in memory at once.
pub const MAX_TILED_PIXELS: u64 = 24_000_000;
const MAX_TILED_INPUT_BYTES: usize = 32 * 1024 * 1024;
type FromMemory = unsafe extern "C" fn(*const c_void, usize, c_int, c_int, c_int, c_int) -> Object;

/// Copies each `[src_x, src_y, dst_x, dst_y, w, h]` block of the decoded image onto a copy of it,
/// in order, and returns a lossless WebP. The caller must hold a shared heavy-work permit.
pub(crate) fn compose_tiles(
    scratch: &Path,
    data: &[u8],
    tiles: &[[u32; 6]],
) -> Result<Bytes, ImageError> {
    if data.is_empty() {
        return Err(ImageError::Render("empty image".into()));
    }
    if data.len() > MAX_TILED_INPUT_BYTES {
        return Err(ImageError::TooLarge);
    }
    let mut input = tempfile::tempfile_in(scratch)?;
    input.write_all(data)?;
    input.rewind()?;
    let header = komga_archive::probe_image_reader(&mut input)?
        .ok_or_else(|| ImageError::Render("unsupported image format".into()))?;
    if !matches!(
        header.image.media_type,
        "image/jpeg" | "image/png" | "image/webp" | "image/gif" | "image/avif"
    ) {
        return Err(ImageError::Render("unsupported image format".into()));
    }
    let (width, height) = header
        .width
        .zip(header.height)
        .ok_or_else(|| ImageError::Render("cannot determine image dimensions".into()))?;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_TILED_PIXELS {
        return Err(ImageError::TooLarge);
    }
    for tile in tiles {
        let [sx, sy, dx, dy, w, h] = tile.map(u64::from);
        if w == 0
            || h == 0
            || sx + w > u64::from(width)
            || dx + w > u64::from(width)
            || sy + h > u64::from(height)
            || dy + h > u64::from(height)
        {
            return Err(ImageError::Render("tile outside the image".into()));
        }
    }
    let _decode = decode::admit(&mut input, header.image.media_type, width, height, false)?;
    input.rewind()?;
    let vips = renderer()?;
    // Decode at full size without EXIF rotation, so tile coordinates match the stored pixels.
    let image = unsafe {
        let source = vips.object((vips.source)(input.as_raw_fd()))?;
        let mut image = null_mut();
        if (vips.thumbnail)(
            source.pointer.as_ptr(),
            &mut image,
            width as c_int,
            c"height".as_ptr(),
            height as c_int,
            c"no-rotate".as_ptr(),
            1 as c_int,
            null::<c_char>(),
        ) != 0
        {
            return Err(ImageError::Render(vips.error()));
        }
        vips.object(image)?
    };
    let (source, got_width, got_height, bands, _) =
        extract_srgb_u8(vips, &image, width.max(height))?;
    drop(image);
    if (got_width, got_height) != (width, height) {
        return Err(ImageError::Render("decoded size changed".into()));
    }
    let mut pixels = source.clone();
    let stride = width as usize * bands;
    for &[sx, sy, dx, dy, w, h] in tiles {
        let run = w as usize * bands;
        for row in 0..h as usize {
            let from = (sy as usize + row) * stride + sx as usize * bands;
            let to = (dy as usize + row) * stride + dx as usize * bands;
            pixels[to..to + run].copy_from_slice(&source[from..from + run]);
        }
    }
    drop(source);
    let mut output = tempfile::tempfile_in(scratch)?;
    // `pixels` outlives the image wrapping it and the save that reads it.
    unsafe {
        let from_memory = vips
            ._library
            .get::<FromMemory>(b"vips_image_new_from_memory")
            .map_err(vips_symbol_error)?;
        let composed = vips.object(from_memory(
            pixels.as_ptr().cast(),
            pixels.len(),
            width as c_int,
            height as c_int,
            bands as c_int,
            VIPS_FORMAT_UCHAR,
        ))?;
        let composed = vips.without_metadata(&composed)?;
        let target = vips.object((vips.target)(output.as_raw_fd()))?;
        if (vips.save_webp)(
            composed.pointer.as_ptr(),
            target.pointer.as_ptr(),
            c"lossless".as_ptr(),
            1 as c_int,
            c"strip".as_ptr(),
            1 as c_int,
            null::<c_char>(),
        ) != 0
        {
            return Err(ImageError::Render(vips.error()));
        }
    }
    drop(pixels);
    let size = output.metadata()?.len();
    if size == 0 || size > MAX_TILED_INPUT_BYTES as u64 {
        return Err(ImageError::TooLarge);
    }
    output.rewind()?;
    let mut encoded = Vec::with_capacity(size as usize);
    output.read_to_end(&mut encoded)?;
    Ok(strip_webp_metadata(encoded)?.into())
}

/// Like `thumbnail_bytes`, but encodes a static WebP.
pub(crate) fn thumbnail_webp_bytes(
    scratch: &Path,
    data: &[u8],
    max_edge: u32,
) -> Result<Bytes, ImageError> {
    if data.is_empty() {
        return Err(ImageError::Render("empty image".into()));
    }
    if data.len() > MAX_BOUNDED_INPUT_BYTES {
        return Err(ImageError::TooLarge);
    }
    let mut input = tempfile::tempfile_in(scratch)?;
    input.write_all(data)?;
    input.rewind()?;
    let header = komga_archive::probe_image_reader(&mut input)?
        .ok_or_else(|| ImageError::Render("unsupported image format".into()))?;
    if !matches!(
        header.image.media_type,
        "image/jpeg" | "image/png" | "image/webp" | "image/gif" | "image/avif"
    ) {
        return Err(ImageError::Render("unsupported image format".into()));
    }
    let (width, height) = header
        .width
        .zip(header.height)
        .ok_or_else(|| ImageError::Render("cannot determine image dimensions".into()))?;
    if width == 0 || height == 0 {
        return Err(ImageError::TooLarge);
    }
    let _decode = decode::admit(&mut input, header.image.media_type, width, height, false)?;
    input.rewind()?;
    let vips = renderer()?;
    let option = (header.image.media_type == "image/webp").then_some(c"n=1");
    let mut output = tempfile::tempfile_in(scratch)?;
    unsafe {
        let target = vips.object((vips.target)(output.as_raw_fd()))?;
        let image = vips.resize_with_option(&input, max_edge, max_edge, option)?;
        let image = vips.without_metadata(&image)?;
        if (vips.save_webp)(
            image.pointer.as_ptr(),
            target.pointer.as_ptr(),
            c"Q".as_ptr(),
            82 as c_int,
            c"strip".as_ptr(),
            1 as c_int,
            null::<c_char>(),
        ) != 0
        {
            return Err(ImageError::Render(vips.error()));
        }
    }
    let size = output.metadata()?.len();
    if size == 0 || size > MAX_OUTPUT {
        return Err(ImageError::TooLarge);
    }
    output.rewind()?;
    let mut encoded = Vec::with_capacity(size as usize);
    output.read_to_end(&mut encoded)?;
    Ok(strip_webp_metadata(encoded)?.into())
}

const BARCODE_EDGE: u32 = 1600;
const BARCODE_INPUT_BYTES: u64 = 16 * 1024 * 1024;
const BARCODE_INPUT_PIXELS: u64 = 16_000_000;
const ART_EDGE: u32 = 48;
pub const ART_MAX_PAGE_BYTES: u64 = 16 * 1024 * 1024;
const AD_SUSPECT_MAX_BYTES: u64 = 12 * 1024;
const VIPS_INTERPRETATION_B_W: c_int = 1;
const VIPS_INTERPRETATION_SRGB: c_int = 22;
const VIPS_FORMAT_UCHAR: c_int = 0;

type ImageOp = unsafe extern "C" fn(Object, *mut Object, c_int, ...) -> c_int;
type ImageMemory = unsafe extern "C" fn(Object, *mut usize) -> *mut u8;
type ImageAxis = unsafe extern "C" fn(Object) -> c_int;

pub struct BarcodeLuma {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Resize a page before materializing one bounded 8-bit grayscale band.
/// The caller must hold the shared heavy-work permit.
pub fn barcode_luma(
    picture: &ImageSource,
    pdfium: &komga_archive::pdf::Pdfium,
) -> Result<Option<BarcodeLuma>, ImageError> {
    if picture.size() > BARCODE_INPUT_BYTES {
        return Err(ImageError::TooLarge);
    }
    let scratch = std::env::temp_dir();
    let mut input = page_file(&scratch, picture, pdfium)?;
    if input.metadata()?.len() > BARCODE_INPUT_BYTES {
        return Err(ImageError::TooLarge);
    }
    input.rewind()?;
    let Some(header) = komga_archive::probe_image_reader(&mut input)? else {
        return Ok(None);
    };
    let Some((width, height)) = header.width.zip(header.height) else {
        return Ok(None);
    };
    if width > MAX_AXIS
        || height > MAX_AXIS
        || u64::from(width) * u64::from(height) > BARCODE_INPUT_PIXELS
    {
        return Err(ImageError::TooLarge);
    }
    // JPEG and non-interlaced PNG can be processed in scanline order.
    // Avoid loading formats whose libvips loaders materialize a full source frame.
    input.rewind()?;
    match header.image.media_type {
        "image/jpeg" => (),
        "image/png" => {
            let mut ihdr = [0_u8; 29];
            input.read_exact(&mut ihdr)?;
            if ihdr[28] != 0 {
                return Ok(None);
            }
            input.rewind()?;
        }
        _ => return Ok(None),
    }

    let vips = renderer()?;
    let image = vips.resize(&input, BARCODE_EDGE, BARCODE_EDGE)?;
    let (pixels, width, height) = extract_gray_u8(vips, &image, BARCODE_EDGE)?;
    Ok(Some(BarcodeLuma {
        pixels,
        width,
        height,
    }))
}

/// Resize encoded image bytes to a tiny thumbnail and compute its 8-bit grayscale
/// pixel standard deviation (0.0..=127.5) for conservative blank-cover detection.
/// The caller must hold a shared heavy-work permit.
pub(crate) fn luma_stddev_bytes(scratch: &Path, data: &[u8]) -> Result<f64, ImageError> {
    if data.is_empty() {
        return Err(ImageError::Render("empty image".into()));
    }
    if data.len() > MAX_OUTPUT.max(MAX_BOUNDED_INPUT_BYTES as u64) as usize {
        return Err(ImageError::TooLarge);
    }
    let vips = renderer()?;
    let mut input = tempfile::tempfile_in(scratch)?;
    input.write_all(data)?;
    input.rewind()?;
    let header = komga_archive::probe_image_reader(&mut input)?
        .ok_or_else(|| ImageError::Render("unsupported image format".into()))?;
    let (input_width, input_height) = header
        .width
        .zip(header.height)
        .ok_or_else(|| ImageError::Render("cannot determine image dimensions".into()))?;
    if input_width == 0 || input_height == 0 {
        return Err(ImageError::TooLarge);
    }
    let _decode = decode::admit(
        &mut input,
        header.image.media_type,
        input_width,
        input_height,
        false,
    )?;
    input.rewind()?;
    let image = vips.resize(&input, 64, 64)?;
    let (pixels, _, _) = extract_gray_u8(vips, &image, 64)?;
    let n = pixels.len() as f64;
    if n == 0.0 {
        return Err(ImageError::Render("empty grayscale image".into()));
    }
    let mean = pixels.iter().map(|&p| f64::from(p)).sum::<f64>() / n;
    let variance = pixels
        .iter()
        .map(|&p| {
            let d = f64::from(p) - mean;
            d * d
        })
        .sum::<f64>()
        / n;
    Ok(variance.sqrt())
}

fn extract_gray_u8(
    vips: &Vips,
    image: &VipsObject<'_>,
    max_edge: u32,
) -> Result<(Vec<u8>, u32, u32), ImageError> {
    unsafe {
        // The input and all intermediate GObjects live until the reduced image has been read.
        let load = |name| vips._library.get::<ImageOp>(name);
        let colourspace = load(b"vips_colourspace").map_err(vips_symbol_error)?;
        let extract_band = load(b"vips_extract_band").map_err(vips_symbol_error)?;
        let cast = load(b"vips_cast").map_err(vips_symbol_error)?;
        let write_memory = vips
            ._library
            .get::<ImageMemory>(b"vips_image_write_to_memory")
            .map_err(vips_symbol_error)?;
        let free = vips
            ._library
            .get::<Unref>(b"g_free")
            .map_err(vips_symbol_error)?;
        let get_width = vips
            ._library
            .get::<ImageAxis>(b"vips_image_get_width")
            .map_err(vips_symbol_error)?;
        let get_height = vips
            ._library
            .get::<ImageAxis>(b"vips_image_get_height")
            .map_err(vips_symbol_error)?;
        let apply = |operation: ImageOp, image: &VipsObject<'_>, value| {
            let mut result = null_mut();
            if operation(image.pointer.as_ptr(), &mut result, value, null::<c_char>()) != 0 {
                return Err(ImageError::Render(vips.error()));
            }
            vips.object(result)
        };
        let gray = apply(*colourspace, image, VIPS_INTERPRETATION_B_W)?;
        let band = apply(*extract_band, &gray, 0)?;
        let luma = apply(*cast, &band, VIPS_FORMAT_UCHAR)?;
        let luma = luma.pointer.as_ptr();
        let width = get_width(luma) as u32;
        let height = get_height(luma) as u32;
        if width == 0 || height == 0 || width > max_edge || height > max_edge {
            return Err(ImageError::TooLarge);
        }
        let mut size = 0;
        let pixels = NonNull::new(write_memory(luma, &mut size))
            .ok_or_else(|| ImageError::Render(vips.error()))?;
        let result = if size == (width * height) as usize {
            Ok((
                std::slice::from_raw_parts(pixels.as_ptr(), size).to_vec(),
                width,
                height,
            ))
        } else {
            Err(ImageError::Render("invalid grayscale dimensions".into()))
        };
        free(pixels.as_ptr().cast());
        result
    }
}

fn vips_symbol_error(error: libloading::Error) -> ImageError {
    ImageError::RendererUnavailable(error.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageArtMetrics {
    pub mean_saturation: f64,
    pub white_ratio: f64,
    pub mean_luma: f64,
    pub is_color: bool,
    pub is_ad_suspect: bool,
}

/// Resize a single page to <= 48 px and compute mean HSV saturation and white-ad metrics.
/// The caller must hold a shared heavy-work permit.
pub(crate) fn analyze_page_art(
    scratch: &Path,
    picture: &ImageSource,
    pdfium: &komga_archive::pdf::Pdfium,
) -> Result<PageArtMetrics, ImageError> {
    if picture.size() > ART_MAX_PAGE_BYTES || picture.size() > komga_archive::MAX_PAGE_BYTES {
        return Err(ImageError::TooLarge);
    }
    let mut input = page_file(scratch, picture, pdfium)?;
    let input_bytes = input.metadata()?.len();
    if input_bytes == 0 {
        return Err(ImageError::Render("empty image".into()));
    }
    if input_bytes > ART_MAX_PAGE_BYTES {
        return Err(ImageError::TooLarge);
    }
    input.rewind()?;
    let header = komga_archive::probe_image_reader(&mut input)?
        .ok_or_else(|| ImageError::Render("unsupported image format".into()))?;
    let (input_width, input_height) = header
        .width
        .zip(header.height)
        .ok_or_else(|| ImageError::Render("cannot determine image dimensions".into()))?;
    if input_width == 0 || input_height == 0 {
        return Err(ImageError::TooLarge);
    }
    let _decode = decode::admit(
        &mut input,
        header.image.media_type,
        input_width,
        input_height,
        false,
    )?;

    input.rewind()?;
    let vips = renderer()?;
    let resized = vips.resize_with_option(&input, ART_EDGE, ART_EDGE, Some(c"fail-on=error"))?;
    let (pixels, _w, _h, bands, orig_bands) = extract_srgb_u8(vips, &resized, ART_EDGE)?;
    Ok(compute_page_art_metrics(
        &pixels,
        bands,
        orig_bands,
        input_bytes,
    ))
}

fn compute_page_art_metrics(
    pixels: &[u8],
    bands: usize,
    orig_bands: i32,
    input_bytes: u64,
) -> PageArtMetrics {
    let pixel_count = pixels.len() / bands;
    if pixel_count == 0 {
        return PageArtMetrics {
            mean_saturation: 0.0,
            white_ratio: 0.0,
            mean_luma: 0.0,
            is_color: false,
            is_ad_suspect: false,
        };
    }
    let is_gray_source = orig_bands <= 2;
    let mut sum_sat = 0.0_f64;
    let mut sum_luma = 0.0_f64;
    let mut white_count = 0usize;

    for px in pixels.chunks_exact(bands) {
        let (r, g, b) = if bands >= 4 {
            let a = u16::from(px[3]);
            let blend = |c: u8| -> u8 { ((u16::from(c) * a + 255 * (255 - a) + 127) / 255) as u8 };
            (blend(px[0]), blend(px[1]), blend(px[2]))
        } else {
            (px[0], px[1], px[2])
        };

        if !is_gray_source {
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            if max_c > 0 {
                sum_sat += f64::from(max_c - min_c) / f64::from(max_c);
            }
        }

        let luma = 0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b);
        sum_luma += luma;
        if r >= 240 && g >= 240 && b >= 240 {
            white_count += 1;
        }
    }

    let n = pixel_count as f64;
    let mean_saturation = if is_gray_source { 0.0 } else { sum_sat / n };
    let white_ratio = (white_count as f64) / n;
    let mean_luma = sum_luma / n;
    let is_color = mean_saturation > 0.1;
    let is_ad_suspect =
        input_bytes < AD_SUSPECT_MAX_BYTES && white_ratio >= 0.95 && mean_luma >= 245.0;

    PageArtMetrics {
        mean_saturation,
        white_ratio,
        mean_luma,
        is_color,
        is_ad_suspect,
    }
}

fn extract_srgb_u8(
    vips: &Vips,
    image: &VipsObject<'_>,
    max_edge: u32,
) -> Result<(Vec<u8>, u32, u32, usize, i32), ImageError> {
    unsafe {
        let load = |name| vips._library.get::<ImageOp>(name);
        let colourspace = load(b"vips_colourspace").map_err(vips_symbol_error)?;
        let cast = load(b"vips_cast").map_err(vips_symbol_error)?;
        let write_memory = vips
            ._library
            .get::<ImageMemory>(b"vips_image_write_to_memory")
            .map_err(vips_symbol_error)?;
        let free = vips
            ._library
            .get::<Unref>(b"g_free")
            .map_err(vips_symbol_error)?;
        let get_bands = vips
            ._library
            .get::<ImageAxis>(b"vips_image_get_bands")
            .map_err(vips_symbol_error)?;
        let apply = |operation: ImageOp, image: &VipsObject<'_>, value| {
            let mut result = null_mut();
            if operation(image.pointer.as_ptr(), &mut result, value, null::<c_char>()) != 0 {
                return Err(ImageError::Render(vips.error()));
            }
            vips.object(result)
        };
        let orig_bands = get_bands(image.pointer.as_ptr());
        let srgb = apply(*colourspace, image, VIPS_INTERPRETATION_SRGB)?;
        let u8_img = apply(*cast, &srgb, VIPS_FORMAT_UCHAR)?;
        let ptr = u8_img.pointer.as_ptr();
        let width = (vips.get_width)(ptr);
        let height = (vips.get_height)(ptr);
        let bands = get_bands(ptr);
        if width <= 0 || height <= 0 || width as u32 > max_edge || height as u32 > max_edge {
            return Err(ImageError::TooLarge);
        }
        if bands < 3 {
            return Err(ImageError::Render("unexpected sRGB band count".into()));
        }
        let width_u32 = width as u32;
        let height_u32 = height as u32;
        let bands_usize = bands as usize;
        let mut size = 0;
        let pixels = NonNull::new(write_memory(ptr, &mut size))
            .ok_or_else(|| ImageError::Render(vips.error()))?;
        let expected = (width_u32 as usize) * (height_u32 as usize) * bands_usize;
        let result = if size == expected {
            Ok((
                std::slice::from_raw_parts(pixels.as_ptr(), size).to_vec(),
                width_u32,
                height_u32,
                bands_usize,
                orig_bands,
            ))
        } else {
            Err(ImageError::Render("invalid sRGB dimensions".into()))
        };
        free(pixels.as_ptr().cast());
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffff_u32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }

    fn adler32(data: &[u8]) -> u32 {
        let mut s1 = 1_u32;
        let mut s2 = 0_u32;
        for &b in data {
            s1 = (s1 + u32::from(b)) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        (s2 << 16) | s1
    }

    fn push_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        let mut crc_buf = Vec::with_capacity(4 + payload.len());
        crc_buf.extend_from_slice(kind);
        crc_buf.extend_from_slice(payload);
        out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
    }

    fn make_rgb_png(
        width: u32,
        height: u32,
        pixel_fn: impl Fn(usize, usize) -> [u8; 3],
    ) -> Vec<u8> {
        let row_bytes = (width as usize) * 3 + 1;
        let mut raw = vec![0_u8; row_bytes * (height as usize)];
        for y in 0..height as usize {
            raw[y * row_bytes] = 0;
            for x in 0..width as usize {
                let rgb = pixel_fn(x, y);
                let off = y * row_bytes + 1 + x * 3;
                raw[off] = rgb[0];
                raw[off + 1] = rgb[1];
                raw[off + 2] = rgb[2];
            }
        }
        let mut zlib = Vec::new();
        zlib.extend_from_slice(&[0x78, 0x01]);
        let chunks: Vec<&[u8]> = raw.chunks(65_535).collect();
        for (idx, chunk) in chunks.iter().enumerate() {
            let is_last = idx + 1 == chunks.len();
            zlib.push(u8::from(is_last));
            let len = chunk.len() as u16;
            zlib.extend_from_slice(&len.to_le_bytes());
            zlib.extend_from_slice(&(!len).to_le_bytes());
            zlib.extend_from_slice(chunk);
        }
        zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

        let mut out = Vec::from([137_u8, 80, 78, 71, 13, 10, 26, 10]);
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        push_png_chunk(&mut out, b"IHDR", &ihdr);
        push_png_chunk(&mut out, b"IDAT", &zlib);
        push_png_chunk(&mut out, b"IEND", &[]);
        out
    }

    type Black = unsafe extern "C" fn(*mut Object, c_int, c_int, ...) -> c_int;

    /// Encode a synthetic all-black RGB page with libvips itself.
    fn encode_black(dir: &Path, width: u32, height: u32, kind: &str) -> ImageSource {
        let vips = renderer().unwrap();
        let path = dir.join(format!("{kind}-{width}x{height}"));
        let file = File::create(&path).unwrap();
        unsafe {
            let black = vips._library.get::<Black>(b"vips_black").unwrap();
            let mut image = null_mut();
            let bands = black(
                &mut image,
                width as c_int,
                height as c_int,
                c"bands".as_ptr(),
                3 as c_int,
                null::<c_char>(),
            );
            assert_eq!(bands, 0, "{}", vips.error());
            let image = vips.object(image).unwrap();
            let target = vips.object((vips.target)(file.as_raw_fd())).unwrap();
            let (image, target) = (image.pointer.as_ptr(), target.pointer.as_ptr());
            let end = null::<c_char>();
            let status = match kind {
                "jpeg" => (vips.save_jpeg)(image, target, end),
                "progressive" => {
                    (vips.save_jpeg)(image, target, c"interlace".as_ptr(), 1 as c_int, end)
                }
                "png" => (vips.save_png)(image, target, c"compression".as_ptr(), 1 as c_int, end),
                "webp" => (vips.save_webp)(image, target, c"effort".as_ptr(), 0 as c_int, end),
                _ => unreachable!(),
            };
            assert_eq!(status, 0, "{kind}: {}", vips.error());
        }
        file_source(&path)
    }

    fn file_source(path: &Path) -> ImageSource {
        let stamp = crate::FileStamp::observed(&std::fs::metadata(path).unwrap()).unwrap();
        ImageSource::sidecar(path.into(), stamp, "image/jpeg".into())
    }

    fn small_thumbnail(dir: &Path, source: &ImageSource) -> Result<Bytes, ImageError> {
        let pdfium = komga_archive::pdf::Pdfium::default();
        thumbnail(dir, source, Some(300), Format::Jpeg, &pdfium)
    }

    /// SOI, SOF, SOS for a page with the given per-component sampling factors.
    fn jpeg_header(sof: u8, width: u16, height: u16, sampling: &[u8], in_scan: u8) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8, 0xff, sof];
        out.extend_from_slice(&(8 + 3 * sampling.len() as u16).to_be_bytes());
        out.push(8);
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&width.to_be_bytes());
        out.push(sampling.len() as u8);
        for (index, factors) in sampling.iter().enumerate() {
            out.extend_from_slice(&[index as u8 + 1, *factors, 0]);
        }
        out.extend_from_slice(&[0xff, 0xda]);
        out.extend_from_slice(&(6 + 2 * u16::from(in_scan)).to_be_bytes());
        out.push(in_scan);
        for index in 0..in_scan {
            out.extend_from_slice(&[index + 1, 0]);
        }
        out.extend_from_slice(&[0, 63, 0, 0]);
        out
    }

    fn png_header(width: u32, height: u32, depth: u8, color: u8, interlace: u8) -> Vec<u8> {
        let mut out = Vec::from([137_u8, 80, 78, 71, 13, 10, 26, 10]);
        let mut ihdr = [width.to_be_bytes(), height.to_be_bytes()].concat();
        ihdr.extend_from_slice(&[depth, color, 0, 0, interlace]);
        push_png_chunk(&mut out, b"IHDR", &ihdr);
        out
    }

    fn webp_file(chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut body = b"WEBP".to_vec();
        for (kind, payload) in chunks {
            body.extend_from_slice(*kind);
            body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            body.extend_from_slice(payload);
            if payload.len() % 2 == 1 {
                body.push(0);
            }
        }
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    fn vp8l(width: u32, height: u32) -> Vec<u8> {
        let mut out = vec![0x2f];
        out.extend_from_slice(&((width - 1) | ((height - 1) << 14)).to_le_bytes());
        out
    }

    fn vp8(width: u16, height: u16) -> Vec<u8> {
        let mut out = vec![0, 0, 0, 0x9d, 0x01, 0x2a];
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out
    }

    fn vp8x(flags: u8, width: u32, height: u32) -> Vec<u8> {
        let mut out = vec![flags, 0, 0, 0];
        out.extend_from_slice(&(width - 1).to_le_bytes()[..3]);
        out.extend_from_slice(&(height - 1).to_le_bytes()[..3]);
        out
    }

    #[test]
    fn oversized_pages_get_a_thumbnail_when_the_decoder_stays_bounded() {
        let dir = tempfile::tempdir().unwrap();
        for (kind, width, height) in [
            ("jpeg", 8500, 12118),
            ("png", 10064, 14208),
            ("progressive", 9000, 7200),
            ("webp", 9000, 7200),
        ] {
            let source = encode_black(dir.path(), width, height, kind);
            let bytes = small_thumbnail(dir.path(), &source)
                .unwrap_or_else(|error| panic!("{kind} {width}x{height}: {error}"));
            let header = komga_archive::probe_image_reader(&bytes[..])
                .unwrap()
                .unwrap();
            assert_eq!(header.width, Some(300), "{kind}");
        }
    }

    #[test]
    fn oversized_pages_that_need_a_full_frame_stay_too_large() {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in [
            // Axis and pixel caps apply to every format.
            ("axis", png_header(32_769, 10, 8, 2, 0)),
            ("bomb png", png_header(20_000, 20_000, 8, 2, 0)),
            (
                "bomb jpeg",
                jpeg_header(0xc0, 20_000, 20_000, &[0x22, 0x11, 0x11], 3),
            ),
            // Coefficients for the whole frame: 103 MP × 3 components × 2 bytes.
            (
                "progressive 4:4:4",
                jpeg_header(0xc2, 8500, 12118, &[0x11, 0x11, 0x11], 3),
            ),
            (
                "one scan per component",
                jpeg_header(0xc0, 8500, 12118, &[0x11, 0x11, 0x11], 1),
            ),
            (
                "progressive CMYK",
                jpeg_header(0xc2, 8500, 12118, &[0x11; 4], 4),
            ),
            (
                "unknown JPEG process",
                jpeg_header(0xc3, 8500, 12118, &[0x11], 1),
            ),
            ("interlaced png", png_header(10_064, 14_208, 8, 2, 1)),
            ("interlaced 16-bit png", png_header(8000, 8200, 16, 6, 1)),
            (
                "lossless webp",
                webp_file(&[(b"VP8L", vp8l(12_142, 12_000))]),
            ),
            (
                "webp with alpha",
                webp_file(&[
                    (b"VP8X", vp8x(0x10, 12_142, 8598)),
                    (b"ALPH", vec![0; 4]),
                    (b"VP8 ", vp8(12_142, 8598)),
                ]),
            ),
            (
                "animated webp",
                webp_file(&[
                    (b"VP8X", vp8x(0x02, 9000, 7200)),
                    (b"ANIM", vec![0; 6]),
                    (b"ANMF", vec![0; 16]),
                ]),
            ),
        ] {
            let path = dir.path().join("page");
            std::fs::write(&path, bytes).unwrap();
            assert!(
                matches!(
                    small_thumbnail(dir.path(), &file_source(&path)),
                    Err(ImageError::TooLarge)
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn solid_images_have_near_zero_luma_stddev_and_contrast_is_high() {
        let dir = tempfile::tempdir().unwrap();
        let white = make_rgb_png(32, 32, |_, _| [255, 255, 255]);
        let black = make_rgb_png(32, 32, |_, _| [0, 0, 0]);
        let flat_blue = make_rgb_png(32, 32, |_, _| [40, 80, 180]);
        let checker = make_rgb_png(32, 32, |x, y| {
            if ((x / 4) + (y / 4)) % 2 == 0 {
                [10, 10, 10]
            } else {
                [245, 245, 245]
            }
        });

        let w_std = luma_stddev_bytes(dir.path(), &white).unwrap();
        let b_std = luma_stddev_bytes(dir.path(), &black).unwrap();
        let f_std = luma_stddev_bytes(dir.path(), &flat_blue).unwrap();
        let c_std = luma_stddev_bytes(dir.path(), &checker).unwrap();

        assert!(w_std < 1.0, "white={w_std}");
        assert!(b_std < 1.0, "black={b_std}");
        assert!(f_std < 1.0, "flat_blue={f_std}");
        assert!(c_std > 40.0, "checker={c_std}");
    }

    fn make_png_header_only(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::from([137_u8, 80, 78, 71, 13, 10, 26, 10]);
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        push_png_chunk(&mut out, b"IHDR", &ihdr);
        push_png_chunk(
            &mut out,
            b"IDAT",
            &[0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01],
        );
        push_png_chunk(&mut out, b"IEND", &[]);
        out
    }

    /// A 4x4 baseline JPEG whose EXIF ImageDescription is `SECRET_EXIF`.
    const JPEG_WITH_EXIF: &[u8] = &[
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0xff, 0xe1, 0x00, 0x2e, 0x45, 0x78, 0x69, 0x66, 0x00, 0x00,
        0x4d, 0x4d, 0x00, 0x2a, 0x00, 0x00, 0x00, 0x08, 0x00, 0x01, 0x01, 0x0e, 0x00, 0x02, 0x00,
        0x00, 0x00, 0x0c, 0x00, 0x00, 0x00, 0x1a, 0x00, 0x00, 0x00, 0x00, 0x53, 0x45, 0x43, 0x52,
        0x45, 0x54, 0x5f, 0x45, 0x58, 0x49, 0x46, 0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x06, 0x04,
        0x05, 0x06, 0x05, 0x04, 0x06, 0x06, 0x05, 0x06, 0x07, 0x07, 0x06, 0x08, 0x0a, 0x10, 0x0a,
        0x0a, 0x09, 0x09, 0x0a, 0x14, 0x0e, 0x0f, 0x0c, 0x10, 0x17, 0x14, 0x18, 0x18, 0x17, 0x14,
        0x16, 0x16, 0x1a, 0x1d, 0x25, 0x1f, 0x1a, 0x1b, 0x23, 0x1c, 0x16, 0x16, 0x20, 0x2c, 0x20,
        0x23, 0x26, 0x27, 0x29, 0x2a, 0x29, 0x19, 0x1f, 0x2d, 0x30, 0x2d, 0x28, 0x30, 0x25, 0x28,
        0x29, 0x28, 0xff, 0xdb, 0x00, 0x43, 0x01, 0x07, 0x07, 0x07, 0x0a, 0x08, 0x0a, 0x13, 0x0a,
        0x0a, 0x13, 0x28, 0x1a, 0x16, 0x1a, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28,
        0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28,
        0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28,
        0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0xff, 0xc0, 0x00, 0x11,
        0x08, 0x00, 0x04, 0x00, 0x04, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01,
        0xff, 0xc4, 0x00, 0x1f, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08,
        0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04,
        0x03, 0x05, 0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7d, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11,
        0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81,
        0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72,
        0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34,
        0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53,
        0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a,
        0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
        0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6,
        0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
        0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9,
        0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4,
        0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff, 0xc4, 0x00, 0x1f, 0x01, 0x00, 0x03, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02,
        0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x11, 0x00,
        0x02, 0x01, 0x02, 0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77,
        0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61,
        0x71, 0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33,
        0x52, 0xf0, 0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18,
        0x19, 0x1a, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44,
        0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63,
        0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a,
        0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97,
        0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4,
        0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca,
        0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7,
        0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff, 0xda, 0x00,
        0x0c, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00, 0xe2, 0x28, 0xa2, 0x8a,
        0xf0, 0x0f, 0x68, 0xff, 0xd9,
    ];

    /// `JPEG_WITH_EXIF` with an XMP packet (`SECRET_XMP`) added after the JFIF header.
    fn jpeg_with_exif_and_xmp() -> Vec<u8> {
        let mut xmp = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
        xmp.extend_from_slice(b"<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">SECRET_XMP</x:xmpmeta>");
        let jfif_end = 4 + usize::from(u16::from_be_bytes([JPEG_WITH_EXIF[4], JPEG_WITH_EXIF[5]]));
        let mut out = JPEG_WITH_EXIF[..jfif_end].to_vec();
        out.extend_from_slice(&[0xff, 0xe1]);
        out.extend_from_slice(&u16::try_from(xmp.len() + 2).unwrap().to_be_bytes());
        out.extend_from_slice(&xmp);
        out.extend_from_slice(&JPEG_WITH_EXIF[jfif_end..]);
        out
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn webp_metadata_chunks_are_dropped_and_their_flags_cleared() {
        // VP8X flags: ICC 0x20 | alpha 0x10 | EXIF 0x08 | XMP 0x04.
        let with_metadata = webp_file(&[
            (b"VP8X", vp8x(0x3c, 4, 4)),
            (b"ICCP", b"SECRET_ICC".to_vec()),
            (b"VP8L", vp8l(4, 4)),
            (b"EXIF", b"Exif\0\0SECRET_EXIF".to_vec()),
            (b"XMP ", b"SECRET_XMP!".to_vec()),
        ]);
        let stripped = strip_webp_metadata(with_metadata).unwrap();
        assert_eq!(
            stripped,
            webp_file(&[(b"VP8X", vp8x(0x10, 4, 4)), (b"VP8L", vp8l(4, 4))])
        );

        let simple = webp_file(&[(b"VP8L", vp8l(4, 4))]);
        assert_eq!(strip_webp_metadata(simple.clone()).unwrap(), simple);

        let mut truncated = webp_file(&[(b"VP8L", vp8l(4, 4)), (b"EXIF", vec![0; 9])]);
        truncated.truncate(truncated.len() - 4);
        assert!(strip_webp_metadata(truncated).is_err());
        assert!(strip_webp_metadata(b"RIFF\0\0\0\0WEBX".to_vec()).is_err());
    }

    /// libvips 8.14.0/8.14.1 (Debian bookworm) ignores `strip` in webpsave, so every
    /// encoder must drop the metadata itself.
    #[test]
    fn every_encoder_drops_exif_and_xmp_from_uploads() {
        let dir = tempfile::tempdir().unwrap();
        let jpeg = jpeg_with_exif_and_xmp();
        assert!(contains(&jpeg, b"SECRET_EXIF") && contains(&jpeg, b"SECRET_XMP"));
        let path = dir.path().join("page.jpg");
        std::fs::write(&path, &jpeg).unwrap();

        let outputs = [
            (
                "theme webp",
                reencode_theme_webp(dir.path(), &jpeg).unwrap().bytes,
            ),
            (
                "cover webp",
                thumbnail_webp_bytes(dir.path(), &jpeg, 300).unwrap(),
            ),
            (
                "bounded jpeg",
                thumbnail_bytes(dir.path(), &jpeg, 512, 512, Format::Jpeg).unwrap(),
            ),
            (
                "bounded png",
                thumbnail_bytes(dir.path(), &jpeg, 512, 512, Format::Png).unwrap(),
            ),
            (
                "page thumbnail",
                small_thumbnail(dir.path(), &file_source(&path)).unwrap(),
            ),
            (
                "composed tiles",
                compose_tiles(dir.path(), &jpeg, &[[0, 0, 2, 2, 2, 2]]).unwrap(),
            ),
        ];
        for (name, bytes) in outputs {
            assert!(!bytes.is_empty(), "{name}");
            assert!(!contains(&bytes, b"Exif\0\0"), "{name} kept an EXIF block");
            assert!(!contains(&bytes, b"SECRET_EXIF"), "{name} kept EXIF");
            assert!(!contains(&bytes, b"SECRET_XMP"), "{name} kept XMP");
        }
    }

    #[test]
    fn reencode_theme_webp_handles_png_jpeg_anim_webp_metadata_and_limits() {
        let dir = tempfile::tempdir().unwrap();

        // 1. PNG with tEXt metadata -> static WebP with metadata stripped, small image not upscaled
        let mut png = make_rgb_png(32, 24, |x, y| [(x * 7) as u8, (y * 9) as u8, 120]);
        let iend_pos = png.len() - 12;
        let iend = png.split_off(iend_pos);
        let mut text_payload = b"Comment\0".to_vec();
        text_payload.extend_from_slice(b"SECRET_PNG_METADATA");
        push_png_chunk(&mut png, b"tEXt", &text_payload);
        png.extend_from_slice(&iend);

        let res_png = reencode_theme_webp(dir.path(), &png).unwrap();
        assert_eq!(res_png.source_media_type, "image/png");
        assert_eq!(res_png.width, 32);
        assert_eq!(res_png.height, 24);
        assert!(
            !res_png
                .bytes
                .windows(19)
                .any(|w| w == b"SECRET_PNG_METADATA")
        );

        // 2. Oversized edge (> 2560) scaled down proportionally
        let wide_png = make_rgb_png(3200, 200, |_, _| [80, 120, 160]);
        let res_wide = reencode_theme_webp(dir.path(), &wide_png).unwrap();
        assert_eq!(res_wide.width, 2560);
        assert_eq!(res_wide.height, 160);

        // 3. Oversized pixels (> 16M) & axis (> 8192) rejected before libvips decode
        let over_px_png = make_png_header_only(4001, 4001);
        assert!(matches!(
            reencode_theme_webp(dir.path(), &over_px_png),
            Err(ImageError::TooLarge)
        ));
        let over_axis_png = make_png_header_only(8193, 4);
        assert!(matches!(
            reencode_theme_webp(dir.path(), &over_axis_png),
            Err(ImageError::TooLarge)
        ));

        // 4. Animated WebP -> extracts first frame as static WebP
        let anim_webp: &[u8] = &[
            0x52, 0x49, 0x46, 0x46, 0xc4, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50,
            0x38, 0x58, 0x0a, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03,
            0x00, 0x00, 0x41, 0x4e, 0x49, 0x4d, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x41, 0x4e, 0x4d, 0x46, 0x4a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x64, 0x00, 0x00, 0x02, 0x56, 0x50,
            0x38, 0x20, 0x32, 0x00, 0x00, 0x00, 0x30, 0x01, 0x00, 0x9d, 0x01, 0x2a, 0x04, 0x00,
            0x04, 0x00, 0x01, 0x40, 0x26, 0x25, 0xa0, 0x00, 0x03, 0x70, 0x00, 0xfe, 0xf2, 0xeb,
            0x7f, 0xff, 0xf9, 0xb0, 0x3f, 0xf6, 0xf3, 0xff, 0x04, 0x7a, 0x01, 0xff, 0xff, 0xd2,
            0xe0, 0xff, 0xfe, 0x97, 0x07, 0xff, 0xf4, 0xb8, 0x3f, 0xf4, 0xa4, 0x00, 0x00, 0x00,
            0x41, 0x4e, 0x4d, 0x46, 0x46, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00, 0x56, 0x50, 0x38, 0x20,
            0x2e, 0x00, 0x00, 0x00, 0x34, 0x01, 0x00, 0x9d, 0x01, 0x2a, 0x04, 0x00, 0x04, 0x00,
            0x00, 0x00, 0x26, 0x25, 0xa0, 0x00, 0x03, 0x70, 0x00, 0xfe, 0xfb, 0x55, 0xe3, 0xff,
            0xff, 0x4b, 0x83, 0xff, 0xfa, 0x5c, 0x1f, 0xff, 0xd2, 0xe0, 0xff, 0xd2, 0xe0, 0xff,
            0xfa, 0xd5, 0xe5, 0x57, 0xac, 0xab, 0xa0, 0x00,
        ];
        let res_anim = reencode_theme_webp(dir.path(), anim_webp).unwrap();
        assert_eq!(res_anim.source_media_type, "image/webp");
        assert_eq!(res_anim.width, 4);
        assert_eq!(res_anim.height, 4);
        assert!(!is_animated_webp(&res_anim.bytes));

        // 5. JPEG with EXIF -> static WebP stripped
        let res_jpg = reencode_theme_webp(dir.path(), JPEG_WITH_EXIF).unwrap();
        assert_eq!(res_jpg.source_media_type, "image/jpeg");
        assert!(!res_jpg.bytes.windows(11).any(|w| w == b"SECRET_EXIF"));
    }

    fn make_gray_png(width: u32, height: u32, luma: u8) -> Vec<u8> {
        let row_bytes = (width as usize) + 1;
        let mut raw = vec![0_u8; row_bytes * (height as usize)];
        for y in 0..height as usize {
            raw[y * row_bytes] = 0;
            for x in 0..width as usize {
                raw[y * row_bytes + 1 + x] = luma;
            }
        }
        let mut zlib = Vec::new();
        zlib.extend_from_slice(&[0x78, 0x01]);
        let chunks: Vec<&[u8]> = raw.chunks(65_535).collect();
        for (idx, chunk) in chunks.iter().enumerate() {
            zlib.push(u8::from(idx + 1 == chunks.len()));
            let len = chunk.len() as u16;
            zlib.extend_from_slice(&len.to_le_bytes());
            zlib.extend_from_slice(&(!len).to_le_bytes());
            zlib.extend_from_slice(chunk);
        }
        zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
        let mut out = Vec::from([137_u8, 80, 78, 71, 13, 10, 26, 10]);
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
        push_png_chunk(&mut out, b"IHDR", &ihdr);
        push_png_chunk(&mut out, b"IDAT", &zlib);
        push_png_chunk(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn analyze_page_art_detects_color_gray_white_ad_and_failures() {
        use crate::FileStamp;
        let dir = tempfile::tempdir().unwrap();
        let pdfium = komga_archive::pdf::Pdfium::default();

        let source_for = |name: &str, bytes: &[u8]| -> ImageSource {
            let p = dir.path().join(name);
            std::fs::write(&p, bytes).unwrap();
            let stamp = FileStamp::observed(&std::fs::metadata(&p).unwrap()).unwrap();
            ImageSource::sidecar(p, stamp, "image/png".into())
        };

        // 1. Saturated color PNG -> is_color = true, is_ad_suspect = false
        let color = make_rgb_png(64, 64, |_, _| [220, 40, 40]);
        let color_m =
            analyze_page_art(dir.path(), &source_for("color.png", &color), &pdfium).unwrap();
        assert!(color_m.mean_saturation > 0.7);
        assert!(color_m.is_color);
        assert!(!color_m.is_ad_suspect);

        // 2. 1-band grayscale PNG -> mean_saturation == 0, is_color = false
        let gray_1b = make_gray_png(64, 64, 128);
        let gray_1b_m =
            analyze_page_art(dir.path(), &source_for("gray1.png", &gray_1b), &pdfium).unwrap();
        assert_eq!(gray_1b_m.mean_saturation, 0.0);
        assert!(!gray_1b_m.is_color);
        assert!(!gray_1b_m.is_ad_suspect);

        // 3. 3-band R==G==B PNG -> saturation <= 0.1, is_color = false
        let gray_rgb = make_rgb_png(64, 64, |x, _| {
            let v = ((x * 4) % 240) as u8;
            [v, v, v]
        });
        let gray_rgb_m =
            analyze_page_art(dir.path(), &source_for("gray3.png", &gray_rgb), &pdfium).unwrap();
        assert!(gray_rgb_m.mean_saturation < 0.01);
        assert!(!gray_rgb_m.is_color);

        // 4. Small (< 12 KB) nearly white PNG -> is_ad_suspect = true, is_color = false
        let small_white = make_rgb_png(32, 32, |_, _| [253, 253, 253]);
        assert!(small_white.len() < 12 * 1024);
        let small_white_m = analyze_page_art(
            dir.path(),
            &source_for("white_ad.png", &small_white),
            &pdfium,
        )
        .unwrap();
        assert!(!small_white_m.is_color);
        assert!(small_white_m.is_ad_suspect);

        // 5. Large (>= 12 KB) white PNG -> is_ad_suspect = false
        let large_white = make_rgb_png(80, 80, |_, _| [253, 253, 253]);
        assert!(large_white.len() >= 12 * 1024);
        let large_white_m = analyze_page_art(
            dir.path(),
            &source_for("white_big.png", &large_white),
            &pdfium,
        )
        .unwrap();
        assert!(!large_white_m.is_ad_suspect);

        // 6. Corrupt image bytes -> Err
        assert!(
            analyze_page_art(dir.path(), &source_for("bad.png", b"not an image"), &pdfium).is_err()
        );

        // 7. Oversized pixel dimensions (> MAX_PIXELS) -> TooLarge before libvips decode
        let huge = make_png_header_only(9000, 9000);
        assert!(matches!(
            analyze_page_art(dir.path(), &source_for("huge.png", &huge), &pdfium),
            Err(ImageError::TooLarge)
        ));
    }
}
