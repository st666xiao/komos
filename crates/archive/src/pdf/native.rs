use super::{Error, MAX_PIXELS, PageInfo, RESOLUTION, number};
use libloading::Library;
use std::{
    ffi::{CString, OsStr, OsString, c_char, c_int, c_ulong, c_void},
    io::{self, Write},
    path::Path,
    ptr::{NonNull, null},
    slice,
};

type Handle = *mut c_void;
type Close = unsafe extern "C" fn(Handle);

#[repr(C)]
#[derive(Default)]
struct Rect {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

#[repr(C)]
struct FileWrite {
    version: c_int,
    write_block: unsafe extern "C" fn(*mut FileWrite, *const c_void, c_ulong) -> c_int,
}

// All signatures come from the pinned distribution's public fpdf headers.
macro_rules! api {
    ($($field:ident : $ty:ty, $symbol:literal);+ $(;)?) => {
        struct Api {
            _library: Library,
            $($field: $ty,)+
        }

        impl Api {
            fn load(path: &Path) -> Result<Self, Error> {
                // The library outlives all copied symbols and native handles.
                unsafe {
                    let library = Library::new(path).map_err(|_| Error::Unavailable)?;
                    $(let $field = *library.get::<$ty>($symbol).map_err(|_| Error::Unavailable)?;)+
                    Ok(Self { _library: library, $($field,)+ })
                }
            }
        }
    };
}

api! {
    init: unsafe extern "C" fn(), b"FPDF_InitLibrary";
    destroy: unsafe extern "C" fn(), b"FPDF_DestroyLibrary";
    load: unsafe extern "C" fn(*const c_char, *const c_char) -> Handle, b"FPDF_LoadDocument";
    close: Close, b"FPDF_CloseDocument";
    count: unsafe extern "C" fn(Handle) -> c_int, b"FPDF_GetPageCount";
    load_page: unsafe extern "C" fn(Handle, c_int) -> Handle, b"FPDF_LoadPage";
    close_page: Close, b"FPDF_ClosePage";
    bounds: unsafe extern "C" fn(Handle, *mut Rect) -> c_int, b"FPDF_GetPageBoundingBox";
    rotation: unsafe extern "C" fn(Handle) -> c_int, b"FPDFPage_GetRotation";
    bitmap: unsafe extern "C" fn(c_int, c_int, c_int, Handle, c_int) -> Handle, b"FPDFBitmap_CreateEx";
    fill: unsafe extern "C" fn(Handle, c_int, c_int, c_int, c_int, c_ulong) -> c_int, b"FPDFBitmap_FillRect";
    destroy_bitmap: Close, b"FPDFBitmap_Destroy";
    render: unsafe extern "C" fn(Handle, Handle, c_int, c_int, c_int, c_int, c_int, c_int), b"FPDF_RenderPageBitmap";
    new_document: unsafe extern "C" fn() -> Handle, b"FPDF_CreateNewDocument";
    import: unsafe extern "C" fn(Handle, Handle, *const c_int, c_ulong, c_int) -> c_int, b"FPDF_ImportPagesByIndex";
    save: unsafe extern "C" fn(Handle, *mut FileWrite, c_ulong) -> c_int, b"FPDF_SaveAsCopy";
}

struct Owned {
    handle: NonNull<c_void>,
    close: Close,
}

impl Owned {
    fn new(handle: Handle, close: Close) -> Result<Self, Error> {
        let handle = NonNull::new(handle).ok_or(Error::Invalid)?;
        Ok(Self { handle, close })
    }

    fn get(&self) -> Handle {
        self.handle.as_ptr()
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // This handle is uniquely owned and its library is still loaded.
        unsafe { (self.close)(self.get()) }
    }
}

impl Api {
    fn open(&self, path: &Path) -> Result<Owned, Error> {
        let path = CString::new(path.as_os_str().as_encoded_bytes()).map_err(|_| Error::Invalid)?;
        unsafe { Owned::new((self.load)(path.as_ptr(), null()), self.close) }
    }

    fn page(&self, doc: &Owned, index: usize) -> Result<Owned, Error> {
        let index = c_int::try_from(index).map_err(|_| Error::Invalid)?;
        unsafe { Owned::new((self.load_page)(doc.get(), index), self.close_page) }
    }

    fn dimensions(&self, page: &Owned) -> Result<(f32, f32), Error> {
        let mut rect = Rect::default();
        if unsafe { (self.bounds)(page.get(), &mut rect) } == 0 {
            return Err(Error::Invalid);
        }
        let width = rect.right - rect.left;
        let height = rect.top - rect.bottom;
        if !width.is_finite() || width <= 0.0 || !height.is_finite() || height <= 0.0 {
            return Err(Error::Invalid);
        }
        Ok((width, height))
    }

    fn render_jpeg(&self, page: &Owned, output: &mut dyn Write) -> Result<(), Error> {
        let (width, height) = self.dimensions(page)?;
        let scale = RESOLUTION / width.min(height);
        // PDFBox floors the bitmap dimensions and swaps axes for 90/270°.
        let mut width = (width * scale).floor() as u32;
        let mut height = (height * scale).floor() as u32;
        if u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(Error::TooLarge);
        }
        if unsafe { (self.rotation)(page.get()) } % 2 == 1 {
            std::mem::swap(&mut width, &mut height);
        }
        let width = u16::try_from(width).map_err(|_| Error::TooLarge)?;
        let height = u16::try_from(height).map_err(|_| Error::TooLarge)?;
        let stride = usize::from(width) * 4;
        let mut pixels = vec![0; stride * usize::from(height)];
        {
            // BGRx format uses an aligned stride and borrows pixels until the
            // bitmap is destroyed. The encoder consumes RGB via its Bgra input.
            const BGRX: c_int = 3;
            const ANNOT_AND_LIMIT_IMAGE_CACHE: c_int = 0x201;
            unsafe {
                let bitmap = Owned::new(
                    (self.bitmap)(
                        width.into(),
                        height.into(),
                        BGRX,
                        pixels.as_mut_ptr().cast(),
                        stride as c_int,
                    ),
                    self.destroy_bitmap,
                )?;
                if (self.fill)(bitmap.get(), 0, 0, width.into(), height.into(), 0xffff_ffff) == 0 {
                    return Err(Error::Invalid);
                }
                (self.render)(
                    bitmap.get(),
                    page.get(),
                    0,
                    0,
                    width.into(),
                    height.into(),
                    0,
                    ANNOT_AND_LIMIT_IMAGE_CACHE,
                );
            }
        }
        jpeg_encoder::Encoder::new(output, 75)
            .encode(&pixels, width, height, jpeg_encoder::ColorType::Bgra)
            .map_err(|_| Error::Invalid)
    }

    fn inspect(
        &self,
        doc: &Owned,
        dimensions: bool,
        hashes: bool,
        limit: usize,
    ) -> Result<Vec<PageInfo>, Error> {
        let count =
            usize::try_from(unsafe { (self.count)(doc.get()) }).map_err(|_| Error::Invalid)?;
        if count > limit {
            return Err(Error::TooLarge);
        }
        let mut pages = Vec::with_capacity(count);
        for index in 0..count {
            let mut info = PageInfo::default();
            let hash = hashes && crate::hash_position(index, count);
            if dimensions || hash {
                let page = self.page(doc, index)?;
                if dimensions {
                    let (width, height) = self.dimensions(&page)?;
                    info.width = Some(width.round() as u32);
                    info.height = Some(height.round() as u32);
                }
                if hash {
                    let mut jpeg = Vec::new();
                    match self.render_jpeg(&page, &mut jpeg) {
                        Ok(()) => info.hash = Some(crate::hash_reader(jpeg.as_slice())?),
                        Err(Error::TooLarge) => {}
                        Err(error) => return Err(error),
                    }
                }
            }
            pages.push(info);
        }
        Ok(pages)
    }

    fn export(&self, doc: &Owned, index: usize, output: &mut dyn Write) -> Result<(), Error> {
        let index = c_int::try_from(index).map_err(|_| Error::Invalid)?;
        // The output document owns its imported objects. The source remains
        // open across import and save.
        unsafe {
            let output_doc = Owned::new((self.new_document)(), self.close)?;
            if (self.import)(output_doc.get(), doc.get(), &index, 1, 0) == 0 {
                return Err(Error::Invalid);
            }
            let mut writer = LimitedWriter {
                header: FileWrite {
                    version: 1,
                    write_block,
                },
                output,
                remaining: crate::MAX_PAGE_BYTES,
                too_large: false,
            };
            if (self.save)(output_doc.get(), &mut writer.header, 0) == 0 {
                return Err(if writer.too_large {
                    Error::TooLarge
                } else {
                    Error::Invalid
                });
            }
        }
        Ok(())
    }
}

#[repr(C)]
struct LimitedWriter<'a> {
    header: FileWrite,
    output: &'a mut dyn Write,
    remaining: u64,
    too_large: bool,
}

unsafe extern "C" fn write_block(
    writer: *mut FileWrite,
    data: *const c_void,
    len: c_ulong,
) -> c_int {
    // PDFium receives the first field of a live LimitedWriter and provides a
    // read-only buffer for this synchronous callback.
    let writer = unsafe { &mut *writer.cast::<LimitedWriter<'_>>() };
    let Ok(len) = usize::try_from(len) else {
        return 0;
    };
    if len == 0 {
        return 1;
    }
    if len as u64 > writer.remaining {
        writer.too_large = true;
        return 0;
    }
    writer.remaining -= len as u64;
    let bytes = unsafe { slice::from_raw_parts(data.cast::<u8>(), len) };
    c_int::from(writer.output.write_all(bytes).is_ok())
}

pub(super) fn run(
    operation: &OsStr,
    library: &Path,
    path: &Path,
    mut args: impl Iterator<Item = OsString>,
    output: &mut dyn Write,
) -> Result<(), Error> {
    let api = Api::load(library)?;
    unsafe { (api.init)() };
    let result = (|| {
        let doc = api.open(path)?;
        if operation == "inspect" {
            let dimensions = number(args.next())? == 1;
            let hashes = number(args.next())? == 1;
            let limit = number(args.next())?;
            let pages = api.inspect(&doc, dimensions, hashes, limit)?;
            return serde_json::to_writer(output, &pages)
                .map_err(|error| io::Error::other(error).into());
        }
        let index = number(args.next())?.checked_sub(1).ok_or(Error::Invalid)?;
        match operation.to_str() {
            Some("image") => api.render_jpeg(&api.page(&doc, index)?, output),
            Some("pdf") => api.export(&doc, index, output),
            _ => Err(Error::Invalid),
        }
    })();
    unsafe { (api.destroy)() };
    result
}
