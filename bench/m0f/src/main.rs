use std::{
    error::Error,
    fs::{self, File},
    io::{self, BufRead, BufReader},
    path::Path,
    time::{Duration, Instant},
};

use fast_image_resize::{PixelType, Resizer, images::Image};
use image::{ImageReader, codecs::jpeg::JpegEncoder};
use rc_zip_sync::ReadZip;
use rusqlite::{Connection, OpenFlags, params};
use serde_json::Value;
use tantivy::{
    Index, Term,
    collector::TopDocs,
    doc,
    query::{BooleanQuery, Occur, TermQuery},
    schema::{
        INDEXED, IndexRecordOption, STORED, Schema, TextFieldIndexing, TextOptions, Value as _,
    },
    tokenizer::{LowerCaser, NgramTokenizer, TextAnalyzer},
};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

fn rss(stage: &str) -> Result {
    let status = fs::read_to_string("/proc/self/status")?;
    let rss = status
        .lines()
        .find(|line| line.starts_with("VmRSS:"))
        .unwrap();
    println!("{stage} {rss}");
    Ok(())
}

const FIELDS: [&str; 4] = ["title", "series", "authors", "tags"];

fn fts_build(path: &Path, input: &Path) -> Result {
    let mut conn = Connection::open(path)?;
    conn.execute_batch(
        "CREATE VIRTUAL TABLE books USING fts5(title,series,authors,tags,tokenize='trigram')",
    )?;
    let tx = conn.transaction()?;
    let mut count = 0;
    {
        let mut statement =
            tx.prepare("INSERT INTO books(rowid,title,series,authors,tags) VALUES(?,?,?,?,?)")?;
        for line in BufReader::new(File::open(input)?).lines() {
            let row: Value = serde_json::from_str(&line?)?;
            statement.execute(params![
                row[0].as_i64().unwrap(),
                row[1].as_str().unwrap(),
                row[2].as_str().unwrap(),
                row[3].as_str().unwrap(),
                row[4].as_str().unwrap(),
            ])?;
            count += 1;
        }
    }
    tx.execute("INSERT INTO books(books) VALUES('optimize')", [])?;
    tx.commit()?;
    println!("sqlite={} documents={count}", rusqlite::version());
    Ok(())
}

fn fts_query(path: &Path, input: &Path) -> Result {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.query_row("SELECT count(*) FROM sqlite_schema", [], |r| {
        r.get::<_, i64>(0)
    })?;
    let probes: Value = serde_json::from_reader(File::open(input)?)?;
    rss("before_queries")?;
    for probe in probes.as_array().unwrap() {
        let label = probe[0].as_str().unwrap();
        let term = probe[1].as_str().unwrap();
        let expected = probe[2].as_i64().unwrap();
        let field = probe[3].as_str().unwrap();
        assert!(FIELDS.contains(&field));
        let start = Instant::now();
        let count: i64 = if term.chars().count() < 3 {
            conn.query_row(
                &format!("SELECT count(*) FROM books WHERE instr({field},?)>0"),
                [term],
                |r| r.get(0),
            )?
        } else {
            let escaped = term.replace('"', "\"\"");
            conn.query_row(
                "SELECT count(*) FROM books WHERE books MATCH ?",
                [format!("{field}:\"{escaped}\"")],
                |r| r.get(0),
            )?
        };
        println!(
            "{label} matches={count} expected={expected} us={}",
            start.elapsed().as_micros()
        );
        assert_eq!(count, expected);
    }
    std::thread::sleep(Duration::from_secs(2));
    rss("warm_idle")?;
    Ok(())
}

fn register_grams(index: &Index) -> Result {
    index.tokenizers().register(
        "grams",
        TextAnalyzer::builder(NgramTokenizer::new(2, 3, false)?)
            .filter(LowerCaser)
            .build(),
    );
    Ok(())
}

fn index_build(index_dir: &Path, input: &Path) -> Result {
    fs::create_dir_all(index_dir)?;
    let mut builder = Schema::builder();
    let id = builder.add_u64_field("id", INDEXED | STORED);
    let field_options = TextOptions::default().set_stored().set_indexing_options(
        TextFieldIndexing::default()
            .set_tokenizer("grams")
            .set_index_option(IndexRecordOption::Basic),
    );
    let fields: Vec<_> = FIELDS
        .iter()
        .map(|name| builder.add_text_field(name, field_options.clone()))
        .collect();
    let index = Index::create_in_dir(index_dir, builder.build())?;
    register_grams(&index)?;
    let mut writer: tantivy::IndexWriter = index.writer_with_num_threads(1, 32_000_000)?;
    let mut rows = 0;
    for line in BufReader::new(File::open(input)?).lines() {
        let row: Value = serde_json::from_str(&line?)?;
        let mut document = doc!(id => row[0].as_u64().unwrap());
        for (position, field) in fields.iter().enumerate() {
            document.add_text(*field, row[position + 1].as_str().unwrap());
        }
        writer.add_document(document)?;
        rows += 1;
    }
    writer.commit()?;
    writer.wait_merging_threads()?;
    println!("documents={rows}");
    Ok(())
}

fn index_query(index_dir: &Path, input: &Path) -> Result {
    let index = Index::open_in_dir(index_dir)?;
    register_grams(&index)?;
    let reader = index.reader()?;
    let searcher = reader.searcher();
    let schema = index.schema();
    let probes: Value = serde_json::from_reader(File::open(input)?)?;
    rss("before_queries")?;
    for probe in probes.as_array().unwrap() {
        let label = probe[0].as_str().unwrap();
        let term = probe[1].as_str().unwrap().to_lowercase();
        let expected = probe[2].as_u64().unwrap() as usize;
        let field = schema.get_field(probe[3].as_str().unwrap())?;
        let letters: Vec<_> = term.chars().collect();
        let width = letters.len().min(3);
        assert!(width >= 2);
        let terms = letters
            .windows(width)
            .map(|chars| {
                let token: String = chars.iter().collect();
                let query = TermQuery::new(
                    Term::from_field_text(field, &token),
                    IndexRecordOption::Basic,
                );
                (
                    Occur::Must,
                    Box::new(query) as Box<dyn tantivy::query::Query>,
                )
            })
            .collect();
        let start = Instant::now();
        let query = BooleanQuery::new(terms);
        let docs = searcher.search(&query, &TopDocs::with_limit(6_000).order_by_score())?;
        let mut count = 0;
        for (_, addr) in &docs {
            let doc: tantivy::TantivyDocument = searcher.doc(*addr)?;
            if doc
                .get_first(field)
                .unwrap()
                .as_str()
                .unwrap()
                .contains(&term)
            {
                count += 1;
            }
        }
        println!(
            "{label} candidates={} matches={count} expected={expected} us={}",
            docs.len(),
            start.elapsed().as_micros()
        );
        assert_eq!(count, expected);
    }
    std::thread::sleep(Duration::from_secs(2));
    rss("warm_idle")?;
    Ok(())
}

fn zip_reads(kind: &str, path: &Path, rounds: usize) -> Result {
    println!("archive_bytes={} rounds={rounds}", path.metadata()?.len());
    let started = Instant::now();
    let mut bytes = 0;
    let mut entries = 0;
    for _ in 0..rounds {
        let file = File::open(path)?;
        match kind {
            "zip" => {
                let mut archive = zip::ZipArchive::new(BufReader::new(file))?;
                entries = archive.len();
                let mut largest = None;
                for position in 0..entries {
                    let size = archive.by_index_raw(position)?.size();
                    if largest.is_none_or(|(_, largest_size)| size >= largest_size) {
                        largest = Some((position, size));
                    }
                }
                let (position, size) = largest.ok_or("empty archive")?;
                let read = io::copy(&mut archive.by_index(position)?, &mut io::sink())?;
                assert_eq!(size, read);
                bytes += read;
            }
            "rc-zip" => {
                let archive = file.read_zip()?;
                entries = archive.entries().count();
                let entry = archive
                    .entries()
                    .max_by_key(|entry| entry.uncompressed_size)
                    .ok_or("empty archive")?;
                let size = entry.uncompressed_size;
                let read = io::copy(&mut entry.reader(), &mut io::sink())?;
                assert_eq!(size, read);
                bytes += read;
            }
            _ => unreachable!(),
        }
    }
    let elapsed = started.elapsed();
    std::thread::sleep(Duration::from_secs(1));
    println!(
        "entries={entries} decoded_bytes={bytes} elapsed_ms={}",
        elapsed.as_millis()
    );
    rss("after_drop")?;
    Ok(())
}

fn resize(path: &Path, output: &Path, cap: Option<u64>) -> Result {
    let start = Instant::now();
    let mut reader = ImageReader::open(path)?.with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = cap;
    reader.limits(limits);
    let decoded = reader.decode()?.into_rgba8();
    let (width, height) = decoded.dimensions();
    let out_height = (height * 800 + width / 2) / width;
    let original = Image::from_vec_u8(width, height, decoded.into_raw(), PixelType::U8x4)?;
    let mut resized = Image::new(800, out_height, PixelType::U8x4);
    Resizer::new().resize(&original, &mut resized, None)?;
    drop(original);
    let rgba = image::RgbaImage::from_raw(800, out_height, resized.into_vec()).unwrap();
    let rgb = image::DynamicImage::from(rgba).into_rgb8();
    JpegEncoder::new_with_quality(File::create(output)?, 85).encode_image(&rgb)?;
    println!(
        "rgba_bytes={} output={}x{} jpeg_bytes={} elapsed_ms={}",
        u64::from(width) * u64::from(height) * 4,
        800,
        out_height,
        output.metadata()?.len(),
        start.elapsed().as_millis()
    );
    rss("after_drop")?;
    Ok(())
}

fn main() -> Result {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["fts-build", file, data] => fts_build(file.as_ref(), data.as_ref()),
        ["fts-query", file, data] => fts_query(file.as_ref(), data.as_ref()),
        ["index", dir, data] => index_build(dir.as_ref(), data.as_ref()),
        ["query", dir, probes] => index_query(dir.as_ref(), probes.as_ref()),
        [kind @ ("zip" | "rc-zip"), file, rounds] => zip_reads(kind, file.as_ref(), rounds.parse()?),
        ["resize", file, out] => resize(file.as_ref(), out.as_ref(), Some(512 * 1024 * 1024)),
        ["resize-limited", file, out] => resize(file.as_ref(), out.as_ref(), Some(128 * 1024 * 1024)),
        _ => Err("usage: fts-build DB ROWS | fts-query DB PROBES | index DIR ROWS | query DIR PROBES | (zip|rc-zip) CBZ ROUNDS | (resize|resize-limited) PNG JPEG".into()),
    }
}
