use komga_archive::{Archive, NameEncoding};
use komga_imaging::{
    ArchivePage, FileStamp, HeavyWorkGate, ImageSource, Imaging, PageLocator, Priority,
};
use std::path::PathBuf;
use std::time::Instant;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut inputs = std::env::args_os().skip(1).map(PathBuf::from);
    let path = inputs
        .next()
        .ok_or("usage: m3_bench <fixture.cbz> <empty-cache-dir>")?;
    let cache = inputs.next().ok_or("missing cache directory")?;
    let archive = Archive::open(&path, NameEncoding::default())?;
    let entry = archive.entries().first().ok_or("archive has no page")?;
    let page = ImageSource::cbz(
        path.clone(),
        FileStamp::observed(&std::fs::metadata(path)?)?,
        ArchivePage {
            book_id: "synthetic".to_owned(),
            fingerprint: String::new(),
            locator: PageLocator::Indexed {
                index: entry.index,
                raw_name: entry.raw_name.clone(),
            },
            size: entry.size,
            encoding: NameEncoding::default(),
            revision: 1,
        },
        "image/png".to_owned(),
    );
    drop(archive);
    let imaging = Imaging::new(cache.clone(), 64 * 1024 * 1024, HeavyWorkGate::new(2));
    let start = Instant::now();
    let cold = imaging
        .derived(page.clone(), 800, Priority::ReadingPage)
        .await?;
    let digest = page.key(Some(800));
    let path = cache
        .join("images-v1")
        .join(&digest[..2])
        .join(format!("{digest}.jpg"));
    assert_eq!(std::fs::read(path)?, cold);
    println!(
        "cold_ms={:.3} jpeg_bytes={}",
        start.elapsed().as_secs_f64() * 1000.0,
        cold.len()
    );

    let mut samples = Vec::with_capacity(100);
    for _ in 0..100 {
        let start = Instant::now();
        let hit = imaging
            .derived(page.clone(), 800, Priority::ReadingPage)
            .await?;
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(cold, hit);
    }
    samples.sort_by(f64::total_cmp);
    println!("warm_hits={} warm_p95_ms={:.3}", samples.len(), samples[94]);
    assert!(samples[94] < 50.0);

    let expected = page.size();
    let mut stream = imaging.raw(page).await?;
    let mut count = 0_u64;
    let mut largest = 0_usize;
    while let Some(result) = stream.recv().await {
        let bytes = result?;
        count += bytes.len() as u64;
        largest = largest.max(bytes.len());
    }
    assert_eq!(count, expected);
    assert!(largest < 1024 * 1024);
    println!("raw_bytes={count} largest_raw_chunk_bytes={largest}");
    Ok(())
}
