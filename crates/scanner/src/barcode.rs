use komga_archive::{Inspection, NameEncoding, pdf::Pdfium};
use komga_imaging::{ArchivePage, FileStamp, ImageSource, PageLocator, barcode_luma};
use rxing::{
    BinaryBitmap, DecodeHints, Luma8Source, Reader, common::HybridBinarizer, oned::EAN13Reader,
};
use std::path::Path;

const PAGES_LAST: usize = 3;
const PAGES_FIRST: usize = 3;

pub(crate) fn find_isbn(
    path: &Path,
    encoding: NameEncoding,
    result: &Inspection,
    pdfium: &Pdfium,
) -> anyhow::Result<Option<String>> {
    if result.epub.is_some() || result.pages.is_empty() {
        return Ok(None);
    }
    let started = std::time::Instant::now();
    let stamp = FileStamp::observed(&path.symlink_metadata()?)?;
    let pdf = result.media_type == Some(komga_archive::pdf::MIME);
    let pages = &result.pages;
    let isbn = page_order(pages.len()).find_map(|position| {
        let page = &pages[position];
        let locator = if pdf {
            PageLocator::Pdf {
                number: u32::try_from(position + 1).ok()?,
            }
        } else {
            PageLocator::Indexed {
                index: page.index,
                raw_name: page.raw_name.clone(),
            }
        };
        let source = ImageSource::cbz(
            path.into(),
            stamp,
            ArchivePage {
                book_id: String::new(),
                fingerprint: String::new(),
                locator,
                size: page.size,
                encoding,
                revision: 0,
            },
            page.image.media_type.into(),
        );
        let frame = match barcode_luma(&source, pdfium) {
            Ok(Some(frame)) => frame,
            Ok(None) => return None,
            Err(error) => {
                tracing::debug!(page = position + 1, %error, "could not prepare ISBN barcode page");
                return None;
            }
        };
        let source = Luma8Source::new(frame.pixels, frame.width, frame.height).ok()?;
        let mut bitmap = BinaryBitmap::new(HybridBinarizer::new(source));
        let hints = DecodeHints {
            TryHarder: Some(true),
            ..Default::default()
        };
        let found = EAN13Reader.decode_with_hints(&mut bitmap, &hints).ok()?;
        let digits = found.getText();
        komga_metadata::valid_isbn13(digits).then(|| digits.to_owned())
    });
    tracing::debug!(
        elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
        found = isbn.is_some(),
        "ISBN barcode lookup finished"
    );
    Ok(isbn)
}

fn page_order(count: usize) -> impl Iterator<Item = usize> {
    let last_start = count.saturating_sub(PAGES_LAST);
    (last_start..count)
        .rev()
        .chain(0..last_start.min(PAGES_FIRST))
}

#[cfg(test)]
mod tests {
    use super::page_order;

    #[test]
    fn last_three_then_first_three_without_duplicates() {
        assert_eq!(page_order(7).collect::<Vec<_>>(), [6, 5, 4, 0, 1, 2]);
        assert_eq!(page_order(4).collect::<Vec<_>>(), [3, 2, 1, 0]);
        assert_eq!(page_order(1).collect::<Vec<_>>(), [0]);
        assert_eq!(page_order(0).count(), 0);
    }
}
