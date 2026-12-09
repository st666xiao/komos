use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use flate2::Compression;
use flate2::write::ZlibEncoder;
use http_body_util::BodyExt;
use komga_core::AppConfig;
use komga_db::DbPools;
use komga_server::{
    AppState,
    auth::{sha256_hex, sha512_hex},
    build_app_router,
};
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use tower::ServiceExt;

const ADMIN_KEY: &str = "m9-themes-admin-key";
const READER_KEY: &str = "m9-themes-reader-key";
const READER2_KEY: &str = "m9-themes-reader2-key";

const VALID_JPEG_4X4: &[u8] = &[
    0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01,
    0x00, 0x01, 0x00, 0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x06, 0x04, 0x05, 0x06, 0x05, 0x04, 0x06,
    0x06, 0x05, 0x06, 0x07, 0x07, 0x06, 0x08, 0x0a, 0x10, 0x0a, 0x0a, 0x09, 0x09, 0x0a, 0x14, 0x0e,
    0x0f, 0x0c, 0x10, 0x17, 0x14, 0x18, 0x18, 0x17, 0x14, 0x16, 0x16, 0x1a, 0x1d, 0x25, 0x1f, 0x1a,
    0x1b, 0x23, 0x1c, 0x16, 0x16, 0x20, 0x2c, 0x20, 0x23, 0x26, 0x27, 0x29, 0x2a, 0x29, 0x19, 0x1f,
    0x2d, 0x30, 0x2d, 0x28, 0x30, 0x25, 0x28, 0x29, 0x28, 0xff, 0xdb, 0x00, 0x43, 0x01, 0x07, 0x07,
    0x07, 0x0a, 0x08, 0x0a, 0x13, 0x0a, 0x0a, 0x13, 0x28, 0x1a, 0x16, 0x1a, 0x28, 0x28, 0x28, 0x28,
    0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28,
    0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28,
    0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0xff, 0xc0,
    0x00, 0x11, 0x08, 0x00, 0x04, 0x00, 0x04, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11,
    0x01, 0xff, 0xc4, 0x00, 0x1f, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09,
    0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05,
    0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7d, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21,
    0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23,
    0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17,
    0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a,
    0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a,
    0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a,
    0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99,
    0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7,
    0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5,
    0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1,
    0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff, 0xc4, 0x00, 0x1f, 0x01, 0x00, 0x03,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
    0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x11, 0x00,
    0x02, 0x01, 0x02, 0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77, 0x00,
    0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13,
    0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0, 0x15,
    0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26, 0x27,
    0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88,
    0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6,
    0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4,
    0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9,
    0xfa, 0xff, 0xda, 0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00, 0xe2,
    0x28, 0xa2, 0x8a, 0xf0, 0x0f, 0x68, 0xff, 0xd9,
];

const VALID_WEBP_4X4: &[u8] = &[
    0x52, 0x49, 0x46, 0x46, 0x34, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38, 0x20,
    0x28, 0x00, 0x00, 0x00, 0x70, 0x01, 0x00, 0x9d, 0x01, 0x2a, 0x04, 0x00, 0x04, 0x00, 0x01, 0x40,
    0x26, 0x25, 0xa0, 0x02, 0x74, 0x01, 0x75, 0x00, 0x00, 0xfe, 0xef, 0xfd, 0xb8, 0x1f, 0x17, 0x2f,
    0xff, 0x90, 0x63, 0xfd, 0x0d, 0x7f, 0x82, 0xbb, 0xb0, 0x00, 0x00, 0x00,
];

const ANIMATED_WEBP_4X4: &[u8] = &[
    0x52, 0x49, 0x46, 0x46, 0xc4, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38, 0x58,
    0x0a, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x41, 0x4e,
    0x49, 0x4d, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x41, 0x4e, 0x4d, 0x46,
    0x4a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x64, 0x00, 0x00, 0x02, 0x56, 0x50, 0x38, 0x20, 0x32, 0x00, 0x00, 0x00, 0x30, 0x01, 0x00, 0x9d,
    0x01, 0x2a, 0x04, 0x00, 0x04, 0x00, 0x01, 0x40, 0x26, 0x25, 0xa0, 0x00, 0x03, 0x70, 0x00, 0xfe,
    0xf2, 0xeb, 0x7f, 0xff, 0xf9, 0xb0, 0x3f, 0xf6, 0xf3, 0xff, 0x04, 0x7a, 0x01, 0xff, 0xff, 0xd2,
    0xe0, 0xff, 0xfe, 0x97, 0x07, 0xff, 0xf4, 0xb8, 0x3f, 0xf4, 0xa4, 0x00, 0x00, 0x00, 0x41, 0x4e,
    0x4d, 0x46, 0x46, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03,
    0x00, 0x00, 0x64, 0x00, 0x00, 0x00, 0x56, 0x50, 0x38, 0x20, 0x2e, 0x00, 0x00, 0x00, 0x34, 0x01,
    0x00, 0x9d, 0x01, 0x2a, 0x04, 0x00, 0x04, 0x00, 0x00, 0x00, 0x26, 0x25, 0xa0, 0x00, 0x03, 0x70,
    0x00, 0xfe, 0xfb, 0x55, 0xe3, 0xff, 0xff, 0x4b, 0x83, 0xff, 0xfa, 0x5c, 0x1f, 0xff, 0xd2, 0xe0,
    0xff, 0xd2, 0xe0, 0xff, 0xfa, 0xd5, 0xe5, 0x57, 0xac, 0xab, 0xa0, 0x00,
];

const VALID_GIF_4X4: &[u8] = &[
    0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x04, 0x00, 0x04, 0x00, 0x80, 0x00, 0x00, 0x4c, 0x69, 0x71,
    0x14, 0xb4, 0x5a, 0x21, 0xf9, 0x04, 0x05, 0x00, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00,
    0x04, 0x00, 0x04, 0x00, 0x00, 0x02, 0x04, 0x8c, 0x8f, 0x19, 0x05, 0x00, 0x3b,
];

struct TestHarness {
    app: Router,
    #[allow(dead_code)]
    state: AppState,
    pools: DbPools,
    data_dir: PathBuf,
    _dir: tempfile::TempDir,
}

async fn setup() -> TestHarness {
    let dir = tempfile::tempdir().unwrap();
    let mut config = AppConfig::default();
    config.database.path = dir.path().join("db.sqlite");
    config.storage.data_dir = dir.path().join("data");
    config.storage.cache_dir = dir.path().join("cache");
    let data_dir = config.storage.data_dir.clone();
    let pools = DbPools::connect(&config.database).await.unwrap();
    sqlx::raw_sql(
        r#"
        INSERT INTO "user"(id,email,password_hash,shared_all_libraries)
        VALUES
          ('admin1','admin@example.invalid','!',1),
          ('reader1','reader@example.invalid','!',1),
          ('reader2','reader2@example.invalid','!',1);
        INSERT INTO user_role(user_id,role)
        VALUES
          ('admin1','ADMIN'),('admin1','PAGE_STREAMING'),
          ('reader1','PAGE_STREAMING'),
          ('reader2','PAGE_STREAMING');
        "#,
    )
    .execute(&pools.writer)
    .await
    .unwrap();
    for (user, key) in [
        ("admin1", ADMIN_KEY),
        ("reader1", READER_KEY),
        ("reader2", READER2_KEY),
    ] {
        sqlx::query("INSERT INTO api_key(id,user_id,key_hash) VALUES(?1,?1,?2)")
            .bind(user)
            .bind(sha512_hex(key))
            .execute(&pools.writer)
            .await
            .unwrap();
    }
    let state = AppState::new(config, pools.clone());
    let app = build_app_router(state.clone());
    TestHarness {
        app,
        state,
        pools,
        data_dir,
        _dir: dir,
    }
}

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

fn push_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    let mut crc_buf = Vec::with_capacity(4 + payload.len());
    crc_buf.extend_from_slice(kind);
    crc_buf.extend_from_slice(payload);
    out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
}

fn make_png(width: u32, height: u32, text_comment: Option<&str>) -> Vec<u8> {
    let row_bytes = (width as usize) * 3 + 1;
    let mut raw = vec![0_u8; row_bytes * (height as usize)];
    for y in 0..height as usize {
        let off = y * row_bytes + 1;
        raw[off..off + (width as usize) * 3].fill(((y * 7) % 251) as u8);
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(&raw).unwrap();
    let zlib = enc.finish().unwrap();

    let mut out = Vec::from([137_u8, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    if let Some(comment) = text_comment {
        let mut payload = b"Comment\0".to_vec();
        payload.extend_from_slice(comment.as_bytes());
        push_png_chunk(&mut out, b"tEXt", &payload);
    }
    push_png_chunk(&mut out, b"IDAT", &zlib);
    push_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn make_apng(width: u32, height: u32) -> Vec<u8> {
    let row_bytes = (width as usize) * 3 + 1;
    // Each scanline starts with filter type 0 (None); stricter PNG decoders
    // (libvips 8.15 on Ubuntu 24.04) reject any other byte there.
    let frame = |value: u8| {
        let mut raw = vec![value; row_bytes * (height as usize)];
        raw.iter_mut()
            .step_by(row_bytes)
            .for_each(|filter| *filter = 0);
        raw
    };
    let raw1 = frame(40);
    let raw2 = frame(200);
    let mut enc1 = ZlibEncoder::new(Vec::new(), Compression::fast());
    enc1.write_all(&raw1).unwrap();
    let z1 = enc1.finish().unwrap();
    let mut enc2 = ZlibEncoder::new(Vec::new(), Compression::fast());
    enc2.write_all(&raw2).unwrap();
    let z2 = enc2.finish().unwrap();

    let mut out = Vec::from([137_u8, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    push_png_chunk(&mut out, b"IHDR", &ihdr);

    // acTL: num_frames=2, num_plays=0
    let mut actl = Vec::new();
    actl.extend_from_slice(&2u32.to_be_bytes());
    actl.extend_from_slice(&0u32.to_be_bytes());
    push_png_chunk(&mut out, b"acTL", &actl);

    let push_fctl = |out: &mut Vec<u8>, seq: u32| {
        let mut fctl = Vec::new();
        fctl.extend_from_slice(&seq.to_be_bytes());
        fctl.extend_from_slice(&width.to_be_bytes());
        fctl.extend_from_slice(&height.to_be_bytes());
        fctl.extend_from_slice(&0u32.to_be_bytes());
        fctl.extend_from_slice(&0u32.to_be_bytes());
        fctl.extend_from_slice(&10u16.to_be_bytes());
        fctl.extend_from_slice(&100u16.to_be_bytes());
        fctl.push(0);
        fctl.push(0);
        push_png_chunk(out, b"fcTL", &fctl);
    };

    push_fctl(&mut out, 0);
    push_png_chunk(&mut out, b"IDAT", &z1);
    push_fctl(&mut out, 1);
    let mut fdat = Vec::new();
    fdat.extend_from_slice(&2u32.to_be_bytes());
    fdat.extend_from_slice(&z2);
    push_png_chunk(&mut out, b"fdAT", &fdat);
    push_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn make_jpeg_with_exif(secret_marker: &str) -> Vec<u8> {
    // Build a standard TIFF IFD0 ImageDescription (tag 0x010e) payload inside APP1 Exif
    let mut marker = secret_marker.as_bytes().to_vec();
    marker.push(0);
    let mut app1 = Vec::new();
    app1.extend_from_slice(b"Exif\0\0");
    app1.extend_from_slice(b"MM\x00\x2a"); // big-endian TIFF
    app1.extend_from_slice(&8u32.to_be_bytes()); // IFD0 offset
    app1.extend_from_slice(&1u16.to_be_bytes()); // 1 tag
    app1.extend_from_slice(&0x010eu16.to_be_bytes()); // ImageDescription
    app1.extend_from_slice(&2u16.to_be_bytes()); // ASCII
    app1.extend_from_slice(&(marker.len() as u32).to_be_bytes());
    app1.extend_from_slice(&26u32.to_be_bytes()); // value offset = 8 + 2 + 12 + 4
    app1.extend_from_slice(&0u32.to_be_bytes()); // next IFD
    app1.extend_from_slice(&marker);

    let len = (app1.len() + 2) as u16;
    let mut out = Vec::new();
    out.extend_from_slice(&VALID_JPEG_4X4[..2]);
    out.extend_from_slice(&[0xff, 0xe1]);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&app1);
    out.extend_from_slice(&VALID_JPEG_4X4[2..]);
    out
}

#[derive(Clone)]
struct RawZipEntry {
    name: Vec<u8>,
    data: Vec<u8>,
    deflate: bool,
    flags: u16,
    unix_mode: u32,
    uncompressed_size_override: Option<u32>,
}

impl RawZipEntry {
    fn file(name: &str, data: Vec<u8>) -> Self {
        Self {
            name: name.as_bytes().to_vec(),
            data,
            deflate: false,
            flags: 0,
            unix_mode: 0o100644,
            uncompressed_size_override: None,
        }
    }
}

fn raw_deflate(data: &[u8]) -> Vec<u8> {
    let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), Compression::best());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn build_raw_zip(entries: &[RawZipEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cd = Vec::new();

    for e in entries {
        let local_offset = out.len() as u32;
        let crc = crc32(&e.data);
        let payload = if e.deflate {
            raw_deflate(&e.data)
        } else {
            e.data.clone()
        };
        let method: u16 = if e.deflate { 8 } else { 0 };
        let comp_size = payload.len() as u32;
        let uncomp_size = e.uncompressed_size_override.unwrap_or(e.data.len() as u32);
        let name_len = e.name.len() as u16;

        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&e.flags.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&comp_size.to_le_bytes());
        out.extend_from_slice(&uncomp_size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&e.name);
        out.extend_from_slice(&payload);

        // Central directory header
        cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        cd.extend_from_slice(&((3u16 << 8) | 20u16).to_le_bytes()); // Unix
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&e.flags.to_le_bytes());
        cd.extend_from_slice(&method.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&comp_size.to_le_bytes());
        cd.extend_from_slice(&uncomp_size.to_le_bytes());
        cd.extend_from_slice(&name_len.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&(e.unix_mode << 16).to_le_bytes());
        cd.extend_from_slice(&local_offset.to_le_bytes());
        cd.extend_from_slice(&e.name);
    }

    let cd_offset = out.len() as u32;
    let cd_size = cd.len() as u32;
    out.extend_from_slice(&cd);
    let count = entries.len() as u16;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn sample_theme_value(id: &str, version: &str) -> Value {
    let mut val: Value =
        serde_json::from_str(include_str!("../../../web/src/themes/slate.json")).unwrap();
    let obj = val.as_object_mut().unwrap();
    obj.insert("id".into(), json!(id));
    obj.insert("name".into(), json!(format!("主题 {id}")));
    obj.insert("version".into(), json!(version));
    obj.insert("author".into(), json!("阿柚"));
    obj.insert("description".into(), json!("测试主题包"));
    obj.insert("button".into(), json!("thin"));
    obj.insert("density".into(), json!("loose"));
    val
}

fn multipart_upload(
    field_name: &str,
    filename: &str,
    content_type: &str,
    file_bytes: &[u8],
    extra_fields: &[(&str, &str)],
) -> (String, Vec<u8>) {
    let boundary = "----KomgaM9ThemeBoundary7f8a9b";
    let mut body = Vec::new();
    for (k, v) in extra_fields {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n").as_bytes(),
        );
    }
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"{field_name}\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(file_bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    api_key: Option<&str>,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> Response {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(key) = api_key {
        req = req.header("X-API-Key", key);
    }
    if let Some(ct) = content_type {
        req = req.header(header::CONTENT_TYPE, ct);
    }
    app.clone()
        .oneshot(req.body(Body::from(body)).unwrap())
        .await
        .unwrap()
}

async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    api_key: Option<&str>,
    payload: Value,
) -> Response {
    send(
        app,
        method,
        uri,
        api_key,
        Some("application/json"),
        payload.to_string().into_bytes(),
    )
    .await
}

async fn read_json(resp: Response, expected: StatusCode) -> Value {
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        status,
        expected,
        "body: {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn permissions_and_cross_user_isolation() {
    let h = setup().await;

    // Unauthenticated requests -> 401 for all protected endpoints
    for (method, uri) in [
        (Method::GET, "/api/rr/v1/themes"),
        (Method::POST, "/api/rr/v1/themes/check"),
        (Method::POST, "/api/rr/v1/themes"),
        (Method::DELETE, "/api/rr/v1/themes/old-bookshop"),
        (
            Method::GET,
            "/api/rr/v1/themes/old-bookshop/background/light",
        ),
        (Method::GET, "/api/rr/v1/appearance/background"),
        (Method::PUT, "/api/rr/v1/appearance/background"),
        (Method::DELETE, "/api/rr/v1/appearance/background"),
        (Method::GET, "/api/rr/v1/appearance/site-background"),
        (Method::PUT, "/api/rr/v1/appearance/site-background"),
        (Method::DELETE, "/api/rr/v1/appearance/site-background"),
    ] {
        let resp = send(&h.app, method, uri, None, None, Vec::new()).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "uri={uri}");
    }

    // Unauthenticated /themes/site -> 204 when no site pack configured
    let site_resp = send(
        &h.app,
        Method::GET,
        "/api/rr/v1/themes/site",
        None,
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(site_resp.status(), StatusCode::NO_CONTENT);

    // Non-admin user -> 403 on admin endpoints
    let valid_json = serde_json::to_vec(&sample_theme_value("old-bookshop", "1.0.0")).unwrap();
    let (ct, mp) = multipart_upload("file", "theme.json", "application/json", &valid_json, &[]);
    assert_eq!(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(READER_KEY),
            Some(&ct),
            mp.clone()
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes",
            Some(READER_KEY),
            Some(&ct),
            mp
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &h.app,
            Method::DELETE,
            "/api/rr/v1/themes/old-bookshop",
            Some(READER_KEY),
            None,
            Vec::new()
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    let png = make_png(16, 16, None);
    let (img_ct, img_mp) = multipart_upload("file", "bg.png", "image/png", &png, &[]);
    assert_eq!(
        send(
            &h.app,
            Method::PUT,
            "/api/rr/v1/appearance/site-background",
            Some(READER_KEY),
            Some(&img_ct),
            img_mp,
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &h.app,
            Method::DELETE,
            "/api/rr/v1/appearance/site-background",
            Some(READER_KEY),
            None,
            Vec::new(),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    // Non-admin can read /themes and upload/read/delete own background, isolated from reader2
    let list_json = read_json(
        send(
            &h.app,
            Method::GET,
            "/api/rr/v1/themes",
            Some(READER_KEY),
            None,
            Vec::new(),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(list_json["themes"].as_array().unwrap().len(), 0);

    let (img_ct, img_mp) = multipart_upload("file", "mine.png", "image/png", &png, &[]);
    let put_own = read_json(
        send(
            &h.app,
            Method::PUT,
            "/api/rr/v1/appearance/background",
            Some(READER_KEY),
            Some(&img_ct),
            img_mp,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert!(put_own["hash"].as_str().unwrap().len() >= 16);

    // Reader 1 sees own image; Reader 2 gets 404 (cannot see Reader 1's image)
    let r1_get = send(
        &h.app,
        Method::GET,
        "/api/rr/v1/appearance/background",
        Some(READER_KEY),
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(r1_get.status(), StatusCode::OK);
    let r2_get = send(
        &h.app,
        Method::GET,
        "/api/rr/v1/appearance/background",
        Some(READER2_KEY),
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(r2_get.status(), StatusCode::NOT_FOUND);

    // Reader 2 deleting own does not delete Reader 1's image
    assert_eq!(
        send(
            &h.app,
            Method::DELETE,
            "/api/rr/v1/appearance/background",
            Some(READER2_KEY),
            None,
            Vec::new()
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(
            &h.app,
            Method::GET,
            "/api/rr/v1/appearance/background",
            Some(READER_KEY),
            None,
            Vec::new()
        )
        .await
        .status(),
        StatusCode::OK
    );

    // Session cookie works identically for admin check/list
    sqlx::query(
        "INSERT INTO session(token_hash,user_id,expires_at) VALUES(?1,'admin1',9999999999)",
    )
    .bind(sha256_hex("session-tok-admin"))
    .execute(&h.pools.writer)
    .await
    .unwrap();
    let cookie_resp = send(
        &h.app,
        Method::GET,
        "/api/rr/v1/themes",
        None,
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(cookie_resp.status(), StatusCode::UNAUTHORIZED);
    let req = Request::builder()
        .method(Method::GET)
        .uri("/api/rr/v1/themes")
        .header(header::COOKIE, "KOMGA-SESSION=session-tok-admin")
        .body(Body::empty())
        .unwrap();
    let cookie_ok = h.app.clone().oneshot(req).await.unwrap();
    assert_eq!(cookie_ok.status(), StatusCode::OK);
}

#[tokio::test]
async fn validation_rejects_bad_uploads_zip_attacks_json_and_contrast() {
    let h = setup().await;

    // 1. Upload > 8 MiB -> 413 (both Content-Length and streaming raw)
    let too_big = vec![b'{'; 8 * 1024 * 1024 + 1];
    let resp_big = send(
        &h.app,
        Method::POST,
        "/api/rr/v1/themes/check",
        Some(ADMIN_KEY),
        Some("application/json"),
        too_big,
    )
    .await;
    assert_eq!(resp_big.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 2. Magic-byte sniffing: garbage disguised as .json -> 400; valid JSON named .zip -> 200; valid ZIP named .json -> 200
    let (ct, mp) = multipart_upload(
        "file",
        "fake.json",
        "application/json",
        b"NOT_JSON_OR_ZIP",
        &[],
    );
    assert_eq!(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(ADMIN_KEY),
            Some(&ct),
            mp
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let json_bytes = serde_json::to_vec(&sample_theme_value("sniff-json", "1.0.0")).unwrap();
    let (ct, mp) = multipart_upload("file", "disguised.zip", "application/zip", &json_bytes, &[]);
    assert_eq!(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(ADMIN_KEY),
            Some(&ct),
            mp
        )
        .await
        .status(),
        StatusCode::OK
    );

    let zip_bytes = build_raw_zip(&[RawZipEntry::file("theme.json", json_bytes.clone())]);
    let (ct, mp) = multipart_upload(
        "file",
        "disguised.json",
        "application/json",
        &zip_bytes,
        &[],
    );
    assert_eq!(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(ADMIN_KEY),
            Some(&ct),
            mp
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 3. Adversarial ZIP cases
    let png = make_png(8, 8, None);
    let mut with_bg = sample_theme_value("zip-sec", "1.0.0");
    with_bg["light"]["background"] = json!("assets/day.png");
    let with_bg_bytes = serde_json::to_vec(&with_bg).unwrap();

    let bad_zips: Vec<(&str, Vec<u8>)> = vec![
        (
            "dotdot-path",
            build_raw_zip(&[
                RawZipEntry::file("theme.json", with_bg_bytes.clone()),
                RawZipEntry::file("../day.png", png.clone()),
            ]),
        ),
        (
            "abs-path",
            build_raw_zip(&[RawZipEntry::file("/theme.json", json_bytes.clone())]),
        ),
        (
            "backslash",
            build_raw_zip(&[
                RawZipEntry::file("theme.json", with_bg_bytes.clone()),
                RawZipEntry::file("assets\\day.png", png.clone()),
            ]),
        ),
        (
            "symlink",
            build_raw_zip(&[
                RawZipEntry::file("theme.json", with_bg_bytes.clone()),
                RawZipEntry {
                    name: b"assets/day.png".to_vec(),
                    data: b"/etc/passwd".to_vec(),
                    deflate: false,
                    flags: 0,
                    unix_mode: 0o120777,
                    uncompressed_size_override: None,
                },
            ]),
        ),
        (
            "encrypted",
            build_raw_zip(&[RawZipEntry {
                name: b"theme.json".to_vec(),
                data: json_bytes.clone(),
                deflate: false,
                flags: 0x0001,
                unix_mode: 0o100644,
                uncompressed_size_override: None,
            }]),
        ),
        (
            "case-duplicate",
            build_raw_zip(&[
                RawZipEntry::file("theme.json", json_bytes.clone()),
                RawZipEntry::file("Theme.json", json_bytes.clone()),
            ]),
        ),
        (
            "exact-duplicate",
            build_raw_zip(&[
                RawZipEntry::file("theme.json", json_bytes.clone()),
                RawZipEntry::file("theme.json", json_bytes.clone()),
            ]),
        ),
        (
            "too-many-entries",
            build_raw_zip(&[
                RawZipEntry::file("assets/", Vec::new()),
                RawZipEntry::file("theme.json", with_bg_bytes.clone()),
                RawZipEntry::file("assets/day.png", png.clone()),
                RawZipEntry::file("assets/a.png", png.clone()),
                RawZipEntry::file("assets/b.png", png.clone()),
            ]),
        ),
        (
            "extra-readme",
            build_raw_zip(&[
                RawZipEntry::file("theme.json", json_bytes.clone()),
                RawZipEntry::file("README.md", b"hi".to_vec()),
            ]),
        ),
        (
            "unreferenced-asset",
            build_raw_zip(&[
                RawZipEntry::file("theme.json", json_bytes.clone()),
                RawZipEntry::file("assets/unused.png", png.clone()),
            ]),
        ),
        (
            "lying-header-smaller",
            build_raw_zip(&[RawZipEntry {
                name: b"theme.json".to_vec(),
                data: json_bytes.clone(),
                deflate: true,
                flags: 0,
                unix_mode: 0o100644,
                uncompressed_size_override: Some(10),
            }]),
        ),
        (
            "lying-header-larger",
            build_raw_zip(&[RawZipEntry {
                name: b"theme.json".to_vec(),
                data: json_bytes.clone(),
                deflate: true,
                flags: 0,
                unix_mode: 0o100644,
                uncompressed_size_override: Some(50000),
            }]),
        ),
        (
            "zip-bomb-over-12mib",
            build_raw_zip(&[
                RawZipEntry::file("theme.json", with_bg_bytes.clone()),
                RawZipEntry {
                    name: b"assets/day.png".to_vec(),
                    data: vec![0u8; 13 * 1024 * 1024],
                    deflate: true,
                    flags: 0,
                    unix_mode: 0o100644,
                    uncompressed_size_override: None,
                },
            ]),
        ),
        (
            "json-over-64kib",
            build_raw_zip(&[RawZipEntry {
                name: b"theme.json".to_vec(),
                data: vec![b' '; 65 * 1024],
                deflate: true,
                flags: 0,
                unix_mode: 0o100644,
                uncompressed_size_override: None,
            }]),
        ),
    ];

    for (label, z) in bad_zips {
        let (ct, mp) = multipart_upload("file", "bad.zip", "application/zip", &z, &[]);
        let resp = send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "zip case {label} must fail"
        );
    }

    // 4. JSON & schema rules
    // Built-in IDs rejected
    for builtin in ["genkou", "plain", "slate"] {
        let payload = serde_json::to_vec(&sample_theme_value(builtin, "1.0.0")).unwrap();
        let (ct, mp) = multipart_upload("file", "t.json", "application/json", &payload, &[]);
        let err = read_json(
            send(
                &h.app,
                Method::POST,
                "/api/rr/v1/themes/check",
                Some(ADMIN_KEY),
                Some(&ct),
                mp,
            )
            .await,
            StatusCode::BAD_REQUEST,
        )
        .await;
        assert!(!err["issues"].as_array().unwrap().is_empty());
    }

    // Duplicate JSON keys, >6 nesting depth, invalid UTF-8, spec=2, unknown fields
    let dup_key_json = br#"{"spec":1,"spec":1,"id":"dup-test"}"#;
    let (ct, mp) = multipart_upload("file", "dup.json", "application/json", dup_key_json, &[]);
    assert_eq!(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(ADMIN_KEY),
            Some(&ct),
            mp
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let mut deep = sample_theme_value("deep-pack", "1.0.0");
    deep["layout"] = json!({"a": {"b": {"c": {"d": {"e": 1}}}}}); // depth > 6
    let deep_bytes = serde_json::to_vec(&deep).unwrap();
    let (ct, mp) = multipart_upload("file", "deep.json", "application/json", &deep_bytes, &[]);
    assert_eq!(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(ADMIN_KEY),
            Some(&ct),
            mp
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let (ct, mp) = multipart_upload(
        "file",
        "utf8.json",
        "application/json",
        &[b'{', 0xff, 0xfe, b'}'],
        &[],
    );
    assert_eq!(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(ADMIN_KEY),
            Some(&ct),
            mp
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let mut spec2 = sample_theme_value("future-spec", "1.0.0");
    spec2["spec"] = json!(2);
    let spec2_bytes = serde_json::to_vec(&spec2).unwrap();
    let (ct, mp) = multipart_upload("file", "s2.json", "application/json", &spec2_bytes, &[]);
    let spec2_err = read_json(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await,
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(spec2_err["code"], "unsupported_spec");

    // Plain JSON with background reference must fail
    let (ct, mp) = multipart_upload("file", "bg.json", "application/json", &with_bg_bytes, &[]);
    assert_eq!(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(ADMIN_KEY),
            Some(&ct),
            mp
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // Max 20 issues, sanitized control chars & truncated actual value
    let mut many_bad = sample_theme_value("bad-many", "1.0.0");
    for i in 0..25 {
        many_bad[format!("extra{i}")] = json!("x");
    }
    many_bad["light"]["colors"]["text"] = json!(format!("bad\x07\n{}", "A".repeat(120)));
    let many_bytes = serde_json::to_vec(&many_bad).unwrap();
    let (ct, mp) = multipart_upload("file", "many.json", "application/json", &many_bytes, &[]);
    let many_err = read_json(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await,
        StatusCode::BAD_REQUEST,
    )
    .await;
    let issues = many_err["issues"].as_array().unwrap();
    assert!(issues.len() <= 20 && issues.len() >= 2);
    for issue in issues {
        let actual = issue["actual"].as_str().unwrap();
        assert!(
            !actual.chars().any(char::is_control),
            "control char leaked: {actual:?}"
        );
        assert!(
            actual.chars().count() <= 68,
            "actual not truncated: {actual}"
        );
    }

    // 5. Shared contrast fixture cases
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/m9_themes/contrast_cases.json")).unwrap();
    for item in fixture["packs"].as_array().unwrap() {
        let name = item["name"].as_str().unwrap();
        let expected_ok = item["ok"].as_bool().unwrap();
        let theme_bytes = serde_json::to_vec(&item["theme"]).unwrap();
        let (ct, mp) = multipart_upload("file", "c.json", "application/json", &theme_bytes, &[]);
        let resp = send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await;
        assert_eq!(
            resp.status().is_success(),
            expected_ok,
            "contrast fixture {name} mismatch"
        );
    }

    // 6. Image validation in ZIP: extension mismatch, SVG, GIF, oversized pixels (>16M / >8192), corrupt data
    let oversized_pixels_png = make_png(5000, 4000, None);
    let oversized_axis_png = make_png(9000, 32, None);
    let bad_imgs: Vec<(&str, &str, Vec<u8>)> = vec![
        ("ext-mismatch", "assets/day.png", VALID_JPEG_4X4.to_vec()),
        (
            "svg-disguised",
            "assets/day.png",
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>".to_vec(),
        ),
        ("gif-disallowed", "assets/day.png", VALID_GIF_4X4.to_vec()),
        ("over-16m-px", "assets/day.png", oversized_pixels_png),
        ("over-8192-axis", "assets/day.png", oversized_axis_png),
        (
            "corrupt-png",
            "assets/day.png",
            b"\x89PNG\r\n\x1a\nCORRUPT".to_vec(),
        ),
    ];
    for (label, path, img_bytes) in bad_imgs {
        let mut t = sample_theme_value("bad-img", "1.0.0");
        t["light"]["background"] = json!(path);
        let z = build_raw_zip(&[
            RawZipEntry::file("theme.json", serde_json::to_vec(&t).unwrap()),
            RawZipEntry::file(path, img_bytes),
        ]);
        let (ct, mp) = multipart_upload("file", "img.zip", "application/zip", &z, &[]);
        let resp = send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "image case {label} must fail"
        );
    }
}

#[tokio::test]
async fn lifecycle_check_install_version_conflict_site_theme_and_delete() {
    let h = setup().await;

    // Install with reserved layout/blocks + 2 images (animated WebP + EXIF JPEG)
    let mut t1 = sample_theme_value("old-bookshop", "1.0.0");
    t1["layout"] = json!({"compact": true});
    t1["blocks"] = json!(["recent"]);
    t1["light"]["background"] = json!("assets/day.webp");
    t1["dark"]["background"] = json!("assets/night.jpg");

    let z1 = build_raw_zip(&[
        RawZipEntry::file("theme.json", serde_json::to_vec(&t1).unwrap()),
        RawZipEntry::file("assets/day.webp", ANIMATED_WEBP_4X4.to_vec()),
        RawZipEntry::file(
            "assets/night.jpg",
            make_jpeg_with_exif("SECRET_EXIF_MARKER"),
        ),
    ]);

    // Check does not persist
    let (ct, mp) = multipart_upload("file", "bookshop.zip", "application/zip", &z1, &[]);
    let chk = read_json(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(chk["action"], "install");
    assert!(chk["existingVersion"].is_null());
    assert_eq!(chk["ignoredFields"], json!(["layout", "blocks"]));
    assert_eq!(chk["images"].as_array().unwrap().len(), 2);
    assert!(!h.data_dir.join("themes/old-bookshop").exists());

    // Install with expectedVersion="" -> 201
    let (ct, mp) = multipart_upload(
        "file",
        "bookshop.zip",
        "application/zip",
        &z1,
        &[("expectedVersion", "")],
    );
    let ins = read_json(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(ins["action"], "install");

    // Re-install with stale expectedVersion="" -> 409
    let (ct, mp) = multipart_upload(
        "file",
        "bookshop.zip",
        "application/zip",
        &z1,
        &[("expectedVersion", "")],
    );
    assert_eq!(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes",
            Some(ADMIN_KEY),
            Some(&ct),
            mp
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // Check reinstall, upgrade, downgrade
    let (ct, mp) = multipart_upload("file", "bookshop.zip", "application/zip", &z1, &[]);
    let chk_re = read_json(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(chk_re["action"], "reinstall");
    assert_eq!(chk_re["existingVersion"], "1.0.0");

    let mut t2 = sample_theme_value("old-bookshop", "1.1.0");
    t2["light"]["background"] = json!("assets/day.webp");
    let z2 = build_raw_zip(&[
        RawZipEntry::file("theme.json", serde_json::to_vec(&t2).unwrap()),
        RawZipEntry::file("assets/day.webp", VALID_WEBP_4X4.to_vec()),
    ]);
    let (ct, mp) = multipart_upload("file", "bookshop2.zip", "application/zip", &z2, &[]);
    let chk_up = read_json(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(chk_up["action"], "replace");

    let (ct, mp) = multipart_upload(
        "file",
        "bookshop2.zip",
        "application/zip",
        &z2,
        &[("expectedVersion", "1.0.0")],
    );
    let up = read_json(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(up["action"], "replace");

    // Downgrade to 0.9.0
    let z0 = serde_json::to_vec(&sample_theme_value("old-bookshop", "0.9.0")).unwrap();
    let (ct, mp) = multipart_upload("file", "bookshop0.json", "application/json", &z0, &[]);
    let chk_down = read_json(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes/check",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(chk_down["action"], "downgrade");

    // Install z1 again to verify stored WebP images: static, metadata stripped, security headers, ETag 304
    let (ct, mp) = multipart_upload(
        "file",
        "bookshop.zip",
        "application/zip",
        &z1,
        &[("expectedVersion", "1.1.0")],
    );
    read_json(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await,
        StatusCode::OK,
    )
    .await;

    let list = read_json(
        send(
            &h.app,
            Method::GET,
            "/api/rr/v1/themes",
            Some(READER_KEY),
            None,
            Vec::new(),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    let item = &list["themes"][0];
    assert_eq!(item["available"], true);
    let light_url = item["light"]["backgroundUrl"].as_str().unwrap();
    let dark_url = item["dark"]["backgroundUrl"].as_str().unwrap();

    let light_resp = send(
        &h.app,
        Method::GET,
        light_url,
        Some(READER_KEY),
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(light_resp.status(), StatusCode::OK);
    assert_eq!(light_resp.headers()[header::CONTENT_TYPE], "image/webp");
    assert_eq!(
        light_resp.headers()[header::X_CONTENT_TYPE_OPTIONS],
        "nosniff"
    );
    assert_eq!(light_resp.headers()[header::CONTENT_DISPOSITION], "inline");
    assert!(
        light_resp.headers()[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("private")
    );
    let etag = light_resp.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    let light_bytes = light_resp.into_body().collect().await.unwrap().to_bytes();
    assert!(!light_bytes.windows(4).any(|w| w == b"ANIM" || w == b"ANMF"));

    let dark_resp = send(
        &h.app,
        Method::GET,
        dark_url,
        Some(READER_KEY),
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(dark_resp.status(), StatusCode::OK);
    let dark_bytes = dark_resp.into_body().collect().await.unwrap().to_bytes();
    assert!(!dark_bytes.windows(18).any(|w| w == b"SECRET_EXIF_MARKER"));

    // ETag 304 check
    let not_mod_req = Request::builder()
        .method(Method::GET)
        .uri(light_url)
        .header("X-API-Key", READER_KEY)
        .header(header::IF_NONE_MATCH, etag)
        .body(Body::empty())
        .unwrap();
    let not_mod = h.app.clone().oneshot(not_mod_req).await.unwrap();
    assert_eq!(not_mod.status(), StatusCode::NOT_MODIFIED);

    // Site default pointing to old-bookshop -> GET /themes/site returns colors without metadata/images
    assert_eq!(
        send_json(
            &h.app,
            Method::PATCH,
            "/api/v1/client-settings/global",
            Some(ADMIN_KEY),
            json!({"rr.appearance": {"value": json!({"style": "old-bookshop"}).to_string(), "allowUnauthorized": true}}),
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    let site_theme = read_json(
        send(
            &h.app,
            Method::GET,
            "/api/rr/v1/themes/site",
            None,
            None,
            Vec::new(),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(site_theme["id"], "old-bookshop");
    assert!(site_theme.get("name").is_none());
    assert!(site_theme.get("author").is_none());
    assert!(site_theme.get("description").is_none());
    assert!(site_theme.get("version").is_none());
    assert!(site_theme["light"].get("background").is_none());
    assert!(site_theme["light"].get("backgroundUrl").is_none());

    // Reader 1 sets user appearance to old-bookshop -> delete counts affectedUsers=1 and wasSiteDefault=true
    assert_eq!(
        send_json(
            &h.app,
            Method::PATCH,
            "/api/rr/v1/preferences",
            Some(READER_KEY),
            json!({"appearance": {"style": "old-bookshop"}}),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let del = read_json(
        send(
            &h.app,
            Method::DELETE,
            "/api/rr/v1/themes/old-bookshop",
            Some(ADMIN_KEY),
            None,
            Vec::new(),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(del["affectedUsers"], 1);
    assert_eq!(del["wasSiteDefault"], true);

    // User's stored preference style remains untouched so re-import restores it
    let prefs = read_json(
        send(
            &h.app,
            Method::GET,
            "/api/rr/v1/preferences",
            Some(READER_KEY),
            None,
            Vec::new(),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(prefs["appearance"]["style"], "old-bookshop");

    // Deleted -> /themes/site returns 204
    assert_eq!(
        send(
            &h.app,
            Method::GET,
            "/api/rr/v1/themes/site",
            None,
            None,
            Vec::new()
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn installed_limit_20_concurrent_same_id_and_spec_upgrade_unavailable() {
    let h = setup().await;

    for i in 1..=20 {
        let payload =
            serde_json::to_vec(&sample_theme_value(&format!("pack-{i:02}"), "1.0.0")).unwrap();
        let (ct, mp) = multipart_upload("file", "p.json", "application/json", &payload, &[]);
        let resp = send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED, "pack-{i:02}");
    }

    // 21st new pack rejected
    let p21 = serde_json::to_vec(&sample_theme_value("pack-21", "1.0.0")).unwrap();
    let (ct, mp) = multipart_upload("file", "p21.json", "application/json", &p21, &[]);
    assert_eq!(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes",
            Some(ADMIN_KEY),
            Some(&ct),
            mp
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // Replacing existing pack-01 still succeeds
    let p1_up = serde_json::to_vec(&sample_theme_value("pack-01", "1.1.0")).unwrap();
    let (ct, mp) = multipart_upload("file", "p1.json", "application/json", &p1_up, &[]);
    assert_eq!(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes",
            Some(ADMIN_KEY),
            Some(&ct),
            mp
        )
        .await
        .status(),
        StatusCode::OK
    );

    // Concurrent same-id installs serialize cleanly without corruption
    let mut handles = Vec::new();
    for v in ["2.0.0", "2.1.0", "2.2.0", "2.3.0"] {
        let app = h.app.clone();
        let bytes = serde_json::to_vec(&sample_theme_value("pack-01", v)).unwrap();
        handles.push(tokio::spawn(async move {
            let (ct, mp) = multipart_upload("file", "p1.json", "application/json", &bytes, &[]);
            send(
                &app,
                Method::POST,
                "/api/rr/v1/themes",
                Some(ADMIN_KEY),
                Some(&ct),
                mp,
            )
            .await
        }));
    }
    for handle in handles {
        let resp = handle.await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    // Simulate spec-upgrade leaving an incompatible pack on disk -> kept on disk, marked unavailable, site returns 204
    let legacy_dir = h.data_dir.join("themes/legacy-broken");
    std::fs::create_dir_all(&legacy_dir).unwrap();
    let mut broken = sample_theme_value("legacy-broken", "1.0.0");
    broken["light"]["colors"]["text"] = json!("#777777");
    std::fs::write(
        legacy_dir.join("theme.json"),
        serde_json::to_vec(&broken).unwrap(),
    )
    .unwrap();

    assert_eq!(
        send_json(
            &h.app,
            Method::PATCH,
            "/api/v1/client-settings/global",
            Some(ADMIN_KEY),
            json!({"rr.appearance": {"value": json!({"style": "legacy-broken"}).to_string(), "allowUnauthorized": true}}),
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(
            &h.app,
            Method::GET,
            "/api/rr/v1/themes/site",
            None,
            None,
            Vec::new()
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );

    let list = read_json(
        send(
            &h.app,
            Method::GET,
            "/api/rr/v1/themes",
            Some(READER_KEY),
            None,
            Vec::new(),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    let legacy = list["themes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == "legacy-broken")
        .expect("unavailable pack must still be listed");
    assert_eq!(legacy["available"], false);
    assert!(!legacy["unavailableReason"].as_str().unwrap().is_empty());
    assert!(legacy_dir.join("theme.json").exists());
}

#[tokio::test]
async fn background_upload_reencoding_and_user_deletion_cleanup() {
    let h = setup().await;

    // Bad backgrounds: >5 MiB, SVG, GIF, oversized pixels, corrupt
    let too_big = vec![0u8; 5 * 1024 * 1024 + 1];
    let (ct, mp) = multipart_upload("file", "big.png", "image/png", &too_big, &[]);
    assert_eq!(
        send(
            &h.app,
            Method::PUT,
            "/api/rr/v1/appearance/background",
            Some(READER_KEY),
            Some(&ct),
            mp
        )
        .await
        .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );

    for (name, bytes) in [
        ("bad.svg", b"<svg></svg>".to_vec()),
        ("bad.gif", VALID_GIF_4X4.to_vec()),
        ("bad-px.png", make_png(5000, 4000, None)),
        ("corrupt.png", b"\x89PNG\r\n\x1a\nBAD".to_vec()),
    ] {
        let (ct, mp) = multipart_upload("file", name, "application/octet-stream", &bytes, &[]);
        assert_eq!(
            send(
                &h.app,
                Method::PUT,
                "/api/rr/v1/appearance/background",
                Some(READER_KEY),
                Some(&ct),
                mp
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST,
            "{name}"
        );
    }

    // Valid APNG + metadata + site background + replacement removes old file
    let apng = make_apng(16, 12);
    let (ct, mp) = multipart_upload("file", "anim.png", "image/png", &apng, &[]);
    let first = read_json(
        send(
            &h.app,
            Method::PUT,
            "/api/rr/v1/appearance/background",
            Some(READER_KEY),
            Some(&ct),
            mp,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    let first_hash = first["hash"].as_str().unwrap().to_owned();

    let png_meta = make_png(20, 20, Some("STRIP_ME_PNG_TEXT"));
    let (ct, mp) = multipart_upload("file", "meta.png", "image/png", &png_meta, &[]);
    let second = read_json(
        send(
            &h.app,
            Method::PUT,
            "/api/rr/v1/appearance/background",
            Some(READER_KEY),
            Some(&ct),
            mp,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    let second_hash = second["hash"].as_str().unwrap().to_owned();
    assert_ne!(first_hash, second_hash);

    let user1_dir = h.data_dir.join("appearance/users/reader1");
    let entries: Vec<_> = std::fs::read_dir(&user1_dir).unwrap().collect();
    assert_eq!(
        entries.len(),
        1,
        "old background file should be deleted on replace"
    );

    let got = send(
        &h.app,
        Method::GET,
        "/api/rr/v1/appearance/background",
        Some(READER_KEY),
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(got.status(), StatusCode::OK);
    let got_bytes = got.into_body().collect().await.unwrap().to_bytes();
    assert!(!got_bytes.windows(17).any(|w| w == b"STRIP_ME_PNG_TEXT"));

    // Upload background for reader2 as well, then delete reader1 via rr admin route and reader2 via compat route
    let (ct, mp) = multipart_upload("file", "r2.webp", "image/webp", ANIMATED_WEBP_4X4, &[]);
    read_json(
        send(
            &h.app,
            Method::PUT,
            "/api/rr/v1/appearance/background",
            Some(READER2_KEY),
            Some(&ct),
            mp,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert!(h.data_dir.join("appearance/users/reader2").exists());

    assert_eq!(
        send(
            &h.app,
            Method::DELETE,
            "/api/rr/v1/admin/users/reader1",
            Some(ADMIN_KEY),
            None,
            Vec::new()
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert!(!h.data_dir.join("appearance/users/reader1").exists());

    assert_eq!(
        send(
            &h.app,
            Method::DELETE,
            "/api/v2/users/reader2",
            Some(ADMIN_KEY),
            None,
            Vec::new()
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert!(!h.data_dir.join("appearance/users/reader2").exists());

    // Site background upload, read by non-admin, delete by admin
    let (ct, mp) = multipart_upload("file", "site.jpg", "image/jpeg", VALID_JPEG_4X4, &[]);
    read_json(
        send(
            &h.app,
            Method::PUT,
            "/api/rr/v1/appearance/site-background",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    let site_bg = send(
        &h.app,
        Method::GET,
        "/api/rr/v1/appearance/site-background",
        Some(ADMIN_KEY),
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(site_bg.status(), StatusCode::OK);
    assert_eq!(site_bg.headers()[header::CONTENT_TYPE], "image/webp");
    assert_eq!(
        send(
            &h.app,
            Method::DELETE,
            "/api/rr/v1/appearance/site-background",
            Some(ADMIN_KEY),
            None,
            Vec::new()
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(
            &h.app,
            Method::GET,
            "/api/rr/v1/appearance/site-background",
            Some(ADMIN_KEY),
            None,
            Vec::new()
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn sixteen_megapixel_png_install_scales_to_2560_and_reports_rss() {
    let h = setup().await;
    let png_16m = make_png(4000, 4000, None);
    assert!(
        png_16m.len() < 5 * 1024 * 1024,
        "4000x4000 compressed png = {} bytes",
        png_16m.len()
    );

    let mut theme = sample_theme_value("megapixel-test", "1.0.0");
    theme["light"]["background"] = json!("assets/hero.png");
    let zip = build_raw_zip(&[
        RawZipEntry::file("theme.json", serde_json::to_vec(&theme).unwrap()),
        RawZipEntry::file("assets/hero.png", png_16m),
    ]);

    let rss_before = komga_archive::sys::process_rss_bytes().unwrap_or(0);
    let (ct, mp) = multipart_upload("file", "16m.zip", "application/zip", &zip, &[]);
    let ins = read_json(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let rss_after = komga_archive::sys::process_rss_bytes().unwrap_or(0);
    println!(
        "m9_themes_16mp_rss_bytes: before={} after={} delta_mib={:.2}",
        rss_before,
        rss_after,
        (rss_after as f64 - rss_before as f64) / (1024.0 * 1024.0)
    );

    let bg_url = ins["theme"]["light"]["backgroundUrl"].as_str().unwrap();
    let img_resp = send(
        &h.app,
        Method::GET,
        bg_url,
        Some(ADMIN_KEY),
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(img_resp.status(), StatusCode::OK);
    let webp = img_resp.into_body().collect().await.unwrap().to_bytes();
    let header = komga_archive::probe_image_reader(webp.as_ref())
        .unwrap()
        .unwrap();
    assert_eq!(header.image.media_type, "image/webp");
    assert_eq!(header.width, Some(2560));
    assert_eq!(header.height, Some(2560));
}

#[tokio::test]
async fn failed_replace_keeps_existing_pack_and_startup_cleans_temp_dirs() {
    let h = setup().await;

    let mut t1 = sample_theme_value("safe-pack", "1.0.0");
    t1["light"]["background"] = json!("assets/bg.png");
    let z1 = build_raw_zip(&[
        RawZipEntry::file("theme.json", serde_json::to_vec(&t1).unwrap()),
        RawZipEntry::file("assets/bg.png", make_png(8, 8, None)),
    ]);
    let (ct, mp) = multipart_upload("file", "safe.zip", "application/zip", &z1, &[]);
    let ins = read_json(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let orig_url = ins["theme"]["light"]["backgroundUrl"]
        .as_str()
        .unwrap()
        .to_owned();

    // Attempt replacement with invalid image / bad pack -> 400, existing pack & image stay intact
    let mut bad_t2 = sample_theme_value("safe-pack", "2.0.0");
    bad_t2["light"]["background"] = json!("assets/bg.png");
    let bad_z2 = build_raw_zip(&[
        RawZipEntry::file("theme.json", serde_json::to_vec(&bad_t2).unwrap()),
        RawZipEntry::file("assets/bg.png", b"NOT_AN_IMAGE".to_vec()),
    ]);
    let (ct, mp) = multipart_upload("file", "bad.zip", "application/zip", &bad_z2, &[]);
    assert_eq!(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes",
            Some(ADMIN_KEY),
            Some(&ct),
            mp
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let list = read_json(
        send(
            &h.app,
            Method::GET,
            "/api/rr/v1/themes",
            Some(READER_KEY),
            None,
            Vec::new(),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(list["themes"].as_array().unwrap().len(), 1);
    assert_eq!(list["themes"][0]["version"], "1.0.0");
    assert_eq!(
        send(
            &h.app,
            Method::GET,
            &orig_url,
            Some(READER_KEY),
            None,
            Vec::new()
        )
        .await
        .status(),
        StatusCode::OK
    );

    // Leftover .tmp-* directory is cleaned up on AppState/ThemeService startup
    let leftover_tmp = h.data_dir.join("themes/.tmp-safe-pack-deadbeef");
    std::fs::create_dir_all(&leftover_tmp).unwrap();
    assert!(leftover_tmp.exists());

    let mut cfg = AppConfig::default();
    cfg.storage.data_dir = h.data_dir.clone();
    cfg.storage.cache_dir = h.data_dir.join("../cache");
    let _restarted = AppState::new(cfg, h.pools.clone());
    assert!(!leftover_tmp.exists());
}

#[tokio::test]
async fn list_themes_reports_pack_size_admin_usage_and_background_urls() {
    let h = setup().await;

    // 1. 初始无包、无背景图：userBackgroundUrl / siteBackgroundUrl 均为 null
    let init_list = read_json(
        send(
            &h.app,
            Method::GET,
            "/api/rr/v1/themes",
            Some(ADMIN_KEY),
            None,
            Vec::new(),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert!(init_list["userBackgroundUrl"].is_null());
    assert!(init_list["siteBackgroundUrl"].is_null());

    // 2. 装一个带图的主题包并上传全站图 + reader1 个人图
    let mut theme = sample_theme_value("meta-pack", "1.2.3");
    theme["light"]["background"] = json!("assets/day.png");
    let zip = build_raw_zip(&[
        RawZipEntry::file("theme.json", serde_json::to_vec(&theme).unwrap()),
        RawZipEntry::file("assets/day.png", make_png(8, 8, None)),
    ]);
    let (ct, mp) = multipart_upload("file", "meta.zip", "application/zip", &zip, &[]);
    assert_eq!(
        send(
            &h.app,
            Method::POST,
            "/api/rr/v1/themes",
            Some(ADMIN_KEY),
            Some(&ct),
            mp,
        )
        .await
        .status(),
        StatusCode::CREATED
    );

    let (site_ct, site_mp) =
        multipart_upload("file", "site.png", "image/png", &make_png(8, 8, None), &[]);
    let put_site = read_json(
        send(
            &h.app,
            Method::PUT,
            "/api/rr/v1/appearance/site-background",
            Some(ADMIN_KEY),
            Some(&site_ct),
            site_mp,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    let site_bg_url = put_site["url"].as_str().unwrap().to_owned();

    let (r1_ct, r1_mp) =
        multipart_upload("file", "r1.png", "image/png", &make_png(12, 12, None), &[]);
    let put_r1 = read_json(
        send(
            &h.app,
            Method::PUT,
            "/api/rr/v1/appearance/background",
            Some(READER_KEY),
            Some(&r1_ct),
            r1_mp,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    let r1_bg_url = put_r1["url"].as_str().unwrap().to_owned();

    // reader1 和 reader2 启用 meta-pack（共 2 个账号在用）
    for key in [READER_KEY, READER2_KEY] {
        assert_eq!(
            send_json(
                &h.app,
                Method::PATCH,
                "/api/rr/v1/preferences",
                Some(key),
                json!({ "appearance": { "style": "meta-pack" } }),
            )
            .await
            .status(),
            StatusCode::OK
        );
    }

    // 3. 管理员请求列表：带 sizeBytes、usedByCount=2、siteBackgroundUrl，且 userBackgroundUrl=null
    let admin_list = read_json(
        send(
            &h.app,
            Method::GET,
            "/api/rr/v1/themes",
            Some(ADMIN_KEY),
            None,
            Vec::new(),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert!(admin_list["userBackgroundUrl"].is_null());
    assert_eq!(admin_list["siteBackgroundUrl"], site_bg_url);
    let admin_pack = admin_list["themes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == "meta-pack")
        .unwrap();
    assert!(admin_pack["sizeBytes"].as_u64().unwrap() > 0);
    assert_eq!(admin_pack["usedByCount"], 2);

    // 4. reader1 请求列表：带 sizeBytes、userBackgroundUrl 与 siteBackgroundUrl，不含 usedByCount
    let r1_list = read_json(
        send(
            &h.app,
            Method::GET,
            "/api/rr/v1/themes",
            Some(READER_KEY),
            None,
            Vec::new(),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(r1_list["userBackgroundUrl"], r1_bg_url);
    assert_eq!(r1_list["siteBackgroundUrl"], site_bg_url);
    let r1_pack = r1_list["themes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == "meta-pack")
        .unwrap();
    assert!(r1_pack["sizeBytes"].as_u64().unwrap() > 0);
    assert!(r1_pack.get("usedByCount").is_none());

    // 5. reader2 请求列表：userBackgroundUrl 为 null（与 reader1 隔离）
    let r2_list = read_json(
        send(
            &h.app,
            Method::GET,
            "/api/rr/v1/themes",
            Some(READER2_KEY),
            None,
            Vec::new(),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert!(r2_list["userBackgroundUrl"].is_null());
    assert_eq!(r2_list["siteBackgroundUrl"], site_bg_url);
}
