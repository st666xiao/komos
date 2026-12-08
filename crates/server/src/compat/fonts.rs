use super::{epub::encode_path, missing};
use crate::{error::ApiError, state::AppState};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use komga_core::AppConfig;
use std::{collections::BTreeMap, fmt::Write, fs, path::PathBuf};
use tokio_util::io::ReaderStream;

pub(crate) struct Fonts(BTreeMap<String, Vec<Font>>);

#[derive(Clone)]
struct Font {
    name: String,
    extension: String,
    source: Source,
}

#[derive(Clone)]
enum Source {
    Embedded(&'static [u8]),
    File(PathBuf),
}

const EMBEDDED: &[(&str, &[u8])] = &[
    (
        "OpenDyslexic-Bold-Italic.woff",
        include_bytes!("../../assets/fonts/OpenDyslexic/OpenDyslexic-Bold-Italic.woff"),
    ),
    (
        "OpenDyslexic-Bold-Italic.woff2",
        include_bytes!("../../assets/fonts/OpenDyslexic/OpenDyslexic-Bold-Italic.woff2"),
    ),
    (
        "OpenDyslexic-Bold.woff",
        include_bytes!("../../assets/fonts/OpenDyslexic/OpenDyslexic-Bold.woff"),
    ),
    (
        "OpenDyslexic-Bold.woff2",
        include_bytes!("../../assets/fonts/OpenDyslexic/OpenDyslexic-Bold.woff2"),
    ),
    (
        "OpenDyslexic-Italic.woff",
        include_bytes!("../../assets/fonts/OpenDyslexic/OpenDyslexic-Italic.woff"),
    ),
    (
        "OpenDyslexic-Italic.woff2",
        include_bytes!("../../assets/fonts/OpenDyslexic/OpenDyslexic-Italic.woff2"),
    ),
    (
        "OpenDyslexic-Regular.woff",
        include_bytes!("../../assets/fonts/OpenDyslexic/OpenDyslexic-Regular.woff"),
    ),
    (
        "OpenDyslexic-Regular.woff2",
        include_bytes!("../../assets/fonts/OpenDyslexic/OpenDyslexic-Regular.woff2"),
    ),
];

impl Fonts {
    pub(crate) fn scan(config: &AppConfig) -> Self {
        let mut families = BTreeMap::new();
        families.insert(
            "OpenDyslexic".to_owned(),
            EMBEDDED
                .iter()
                .filter_map(|(name, bytes)| Font::new(name, Source::Embedded(bytes)))
                .collect(),
        );
        let default_dir = config.storage.data_dir.join("fonts");
        let dir = config
            .fonts
            .data_directory
            .as_deref()
            .unwrap_or(&default_dir);
        let Ok(dir) = dir.canonicalize() else {
            return Self(families);
        };
        let Ok(children) = fs::read_dir(dir) else {
            return Self(families);
        };
        for child in children.flatten() {
            let Ok(family) = child.file_name().into_string() else {
                continue;
            };
            if !safe_component(&family) || !child.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let Ok(entries) = fs::read_dir(child.path()) else {
                continue;
            };
            let mut files: Vec<_> = entries
                .flatten()
                .filter_map(|file| {
                    let name = file.file_name().into_string().ok()?;
                    let path = file.path();
                    if !file.file_type().ok()?.is_file() || fs::File::open(&path).is_err() {
                        return None;
                    }
                    Font::new(&name, Source::File(path))
                })
                .collect();
            // Directory order is not portable. Preserve grouping in filename order.
            files.sort_by(|a, b| a.name.cmp(&b.name));
            families.insert(family, files);
        }
        Self(families)
    }

    fn family(&self, name: &str) -> Result<&[Font], ApiError> {
        if !safe_component(name) {
            return Err(missing());
        }
        self.0.get(name).map(Vec::as_slice).ok_or_else(missing)
    }
}

fn safe_component(name: &str) -> bool {
    !name.contains('/') && komga_archive::epub::safe_name(name)
}

impl Font {
    fn new(name: &str, source: Source) -> Option<Self> {
        let extension = name.rsplit_once('.')?.1.to_ascii_lowercase();
        (safe_component(name) && matches!(extension.as_str(), "woff" | "woff2" | "ttf" | "otf"))
            .then(|| Self {
                name: name.to_owned(),
                extension,
                source,
            })
    }

    fn characteristics(&self) -> (&'static str, &'static str) {
        let name = self.name.to_ascii_lowercase();
        let style = if name.contains("italic") {
            "italic"
        } else {
            "normal"
        };
        let weight = if name.contains("bold") {
            "bold"
        } else {
            "normal"
        };
        (style, weight)
    }
}

pub(super) async fn families(State(state): State<AppState>) -> Json<Vec<String>> {
    Json(state.fonts.0.keys().cloned().collect())
}

pub(super) fn resource_routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/fonts/resource/{family}/css", get(css))
        .route("/api/v1/fonts/resource/{family}/{file}", get(file))
}

async fn css(
    State(state): State<AppState>,
    Path(family): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !safe_component(&family) {
        return Err(super::bad_request("Invalid font family"));
    }
    if !super::webpub::accepts(&headers, "text/css") {
        return Ok(StatusCode::NOT_ACCEPTABLE.into_response());
    }
    let files = state.fonts.family(&family)?;
    let mut groups: Vec<((&str, &str), Vec<&Font>)> = Vec::new();
    for file in files {
        let style_weight = file.characteristics();
        if let Some((_, group)) = groups.iter_mut().find(|(key, _)| *key == style_weight) {
            group.push(file);
        } else {
            groups.push((style_weight, vec![file]));
        }
    }
    let escaped_family = css_quote(&family);
    let blocks = groups.into_iter().map(|((style, weight), group)| {
        let sources = group.into_iter().map(|font| {
            let format = match font.extension.as_str() {
                "ttf" => "truetype",
                "otf" => "opentype",
                extension => extension,
            };
            let name = css_quote(&encode_path(&font.name));
            format!("url('{name}') format('{format}')")
        }).collect::<Vec<_>>().join(",");
        format!("@font-face {{\n    font-family: '{escaped_family}';\n    src: {sources};\n    font-weight: {weight};\n    font-style: {style};\n}}\n")
    }).collect::<Vec<_>>();
    let out = download_headers(&format!("{family}.css"), "text/css")?;
    Ok((out, blocks.join("\n")).into_response())
}

fn css_quote(value: &str) -> String {
    let mut output = String::new();
    for c in value.chars() {
        if matches!(c, '\'' | '\\') {
            write!(output, "\\{:X} ", u32::from(c)).expect("writing CSS");
        } else {
            output.push(c);
        }
    }
    output
}

async fn file(
    State(state): State<AppState>,
    Path((family, filename)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    if !safe_component(&family) || !safe_component(&filename) {
        return Err(super::bad_request("Invalid font path"));
    }
    let font = state
        .fonts
        .family(&family)?
        .iter()
        .find(|font| font.name == filename)
        .ok_or_else(missing)?;
    let mut headers = download_headers(&font.name, &format!("font/{}", font.extension))?;
    let body = match &font.source {
        Source::Embedded(bytes) => {
            headers.insert(header::CONTENT_LENGTH, HeaderValue::from(bytes.len()));
            Body::from(*bytes)
        }
        Source::File(path) => {
            if tokio::fs::canonicalize(path).await.as_deref().ok() != Some(path.as_path()) {
                return Err(missing());
            }
            let file = tokio::fs::File::open(path).await.map_err(|_| missing())?;
            let meta = file.metadata().await.map_err(|_| missing())?;
            if !meta.is_file() {
                return Err(missing());
            }
            headers.insert(header::CONTENT_LENGTH, HeaderValue::from(meta.len()));
            Body::from_stream(ReaderStream::new(file))
        }
    };
    Ok((headers, body).into_response())
}

fn download_headers(name: &str, mime: &str) -> Result<HeaderMap, ApiError> {
    let mut headers = HeaderMap::new();
    let disposition = if name.is_ascii() {
        let quoted = name.replace('"', "\\\"");
        format!("attachment; filename=\"{quoted}\"")
    } else {
        super::webpub::inline_filename(name).replacen("inline", "attachment", 1)
    };
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition).map_err(|_| missing())?,
    );
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime).map_err(|_| missing())?,
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(headers)
}
