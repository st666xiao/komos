use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::io::{Cursor, Read};

pub const MAX_THEME_UPLOAD_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_THEME_JSON_BYTES: usize = 64 * 1024;
pub const MAX_JSON_DEPTH: usize = 6;
pub const MAX_ZIP_ENTRIES: usize = 4;
pub const MAX_ZIP_DECOMPRESSED_BYTES: u64 = 12 * 1024 * 1024;
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_IMAGE_AXIS: u32 = 8192;
pub const MAX_IMAGE_PIXELS: u64 = 16_000_000;
pub const MAX_INSTALLED_THEMES: usize = 20;
pub const MAX_ISSUES: usize = 20;
pub const SUPPORTED_SPEC: u64 = 1;

pub const BUILTIN_THEME_IDS: &[&str] = &["genkou", "plain", "slate"];
pub const RESERVED_IGNORED_KEYS: [&str; 2] = ["layout", "blocks"];

pub const COLOR_KEYS: [&str; 13] = [
    "paper",
    "raised",
    "raised-2",
    "ink",
    "text",
    "dim",
    "faint",
    "hanko",
    "on-hanko",
    "gold",
    "ok",
    "warn",
    "error-text",
];

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ValidationIssue {
    pub path: String,
    pub expected: String,
    pub actual: String,
}

impl ValidationIssue {
    pub fn new(
        path: impl Into<String>,
        expected: impl Into<String>,
        actual: impl AsRef<str>,
    ) -> Self {
        Self {
            // Paths can contain attacker-chosen keys or zip names.
            path: sanitize_actual(&path.into()),
            expected: expected.into(),
            actual: sanitize_actual(actual.as_ref()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ValidationError {
    pub code: &'static str,
    pub message: String,
    pub issues: Vec<ValidationIssue>,
}

impl ValidationError {
    pub fn new(
        code: &'static str,
        message: impl Into<String>,
        mut issues: Vec<ValidationIssue>,
    ) -> Self {
        issues.truncate(MAX_ISSUES);
        Self {
            code,
            message: message.into(),
            issues,
        }
    }

    pub fn single(
        code: &'static str,
        message: impl Into<String>,
        path: impl Into<String>,
        expected: impl Into<String>,
        actual: impl AsRef<str>,
    ) -> Self {
        Self::new(
            code,
            message,
            vec![ValidationIssue::new(path, expected, actual)],
        )
    }
}

pub fn sanitize_actual(raw: &str) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut truncated = false;
    for ch in raw.chars() {
        if ch.is_control() {
            continue;
        }
        if count >= 60 {
            truncated = true;
            break;
        }
        out.push(ch);
        count += 1;
    }
    if truncated {
        out.push_str("...");
    }
    out
}

fn summarize_json_value(val: &Value) -> String {
    match val {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => sanitize_actual(s),
        Value::Array(a) => format!("[array len={}]", a.len()),
        Value::Object(o) => format!("{{object keys={}}}", o.len()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemVer(pub u16, pub u16, pub u16);

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let mut parts = raw.split('.');
        let a = parse_ver_part(parts.next()?)?;
        let b = parse_ver_part(parts.next()?)?;
        let c = parse_ver_part(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self(a, b, c))
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

fn parse_ver_part(s: &str) -> Option<u16> {
    if s.is_empty() || s.len() > 4 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if s.len() > 1 && s.starts_with('0') {
        return None;
    }
    let val: u16 = s.parse().ok()?;
    if val <= 9999 { Some(val) } else { None }
}

pub fn is_valid_theme_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (2..=39).contains(&bytes.len())
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub fn is_builtin_theme_id(id: &str) -> bool {
    BUILTIN_THEME_IDS.contains(&id)
}

pub fn is_valid_asset_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("assets/") else {
        return false;
    };
    let Some((stem, ext)) = rest.rsplit_once('.') else {
        return false;
    };
    if !matches!(ext, "png" | "jpg" | "jpeg" | "webp") {
        return false;
    }
    !stem.is_empty()
        && stem.len() <= 40
        && stem
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ThemeScheme {
    pub colors: BTreeMap<String, String>,
    pub line_alpha: f64,
    pub grid: bool,
    pub shadow: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ThemePack {
    pub spec: u64,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub light: ThemeScheme,
    pub dark: ThemeScheme,
    pub heading_font: String,
    pub poster_radius: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub button: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub density: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ExtractedUpload {
    pub theme_json: Vec<u8>,
    pub assets: BTreeMap<String, Vec<u8>>,
    pub is_zip: bool,
}

#[derive(Clone, Debug)]
pub struct ImageHeaderInfo {
    pub media_type: &'static str,
    pub width: u32,
    pub height: u32,
    pub byte_len: usize,
}

#[derive(Clone, Debug)]
pub struct ValidatedPackage {
    pub theme: ThemePack,
    pub version_parsed: SemVer,
    pub ignored_fields: Vec<String>,
    pub referenced_assets: BTreeMap<String, Vec<u8>>,
    pub asset_headers: BTreeMap<String, ImageHeaderInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RgbColor {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

pub fn parse_hex_rgb(hex: &str) -> Option<(RgbColor, String)> {
    let bytes = hex.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' || !bytes[1..].iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let r = u8::from_str_radix(&hex[1..3], 16).ok()?;
    let g = u8::from_str_radix(&hex[3..5], 16).ok()?;
    let b = u8::from_str_radix(&hex[5..7], 16).ok()?;
    Some((
        RgbColor {
            r: f64::from(r),
            g: f64::from(g),
            b: f64::from(b),
        },
        hex.to_ascii_lowercase(),
    ))
}

pub fn relative_luminance(rgb: RgbColor) -> f64 {
    let channel = |c: f64| {
        let s = c / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(rgb.r) + 0.7152 * channel(rgb.g) + 0.0722 * channel(rgb.b)
}

pub fn contrast_ratio(fg: RgbColor, bg: RgbColor) -> f64 {
    let l1 = relative_luminance(fg);
    let l2 = relative_luminance(bg);
    let light = l1.max(l2);
    let dark = l1.min(l2);
    (light + 0.05) / (dark + 0.05)
}

pub fn blend_rgb(backdrop: RgbColor, overlay: RgbColor, alpha: f64) -> RgbColor {
    let inv = 1.0 - alpha;
    RgbColor {
        r: overlay.r * alpha + backdrop.r * inv,
        g: overlay.g * alpha + backdrop.g * inv,
        b: overlay.b * alpha + backdrop.b * inv,
    }
}

struct StrictJsonSeed {
    depth: usize,
}

impl<'de> DeserializeSeed<'de> for StrictJsonSeed {
    type Value = Value;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        if self.depth > MAX_JSON_DEPTH {
            return Err(de::Error::custom(format!(
                "JSON 嵌套深度超过上限 {MAX_JSON_DEPTH}"
            )));
        }
        deserializer.deserialize_any(StrictJsonVisitor { depth: self.depth })
    }
}

struct StrictJsonVisitor {
    depth: usize,
}

impl<'de> Visitor<'de> for StrictJsonVisitor {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a valid JSON value within depth limit and without duplicate keys")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
        Ok(Value::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
        Ok(Value::Number(v.into()))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
        Ok(Value::Number(v.into()))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        serde_json::Number::from_f64(v)
            .map(Value::Number)
            .ok_or_else(|| de::Error::custom("不支持非有限浮点数"))
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
        Ok(Value::String(v.to_owned()))
    }

    fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
        Ok(Value::String(v))
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut out = Vec::new();
        while let Some(item) = seq.next_element_seed(StrictJsonSeed {
            depth: self.depth + 1,
        })? {
            out.push(item);
        }
        Ok(Value::Array(out))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut out = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if out.contains_key(&key) {
                return Err(de::Error::custom(format!("存在重复 JSON 键: {key}")));
            }
            let val = map.next_value_seed(StrictJsonSeed {
                depth: self.depth + 1,
            })?;
            out.insert(key, val);
        }
        Ok(Value::Object(out))
    }
}

pub fn parse_strict_json(raw: &[u8]) -> Result<Value, ValidationError> {
    if raw.len() > MAX_THEME_JSON_BYTES {
        return Err(ValidationError::single(
            "invalid_theme_pack",
            "theme.json 超过 64 KiB 上限",
            "theme.json",
            format!("<= {MAX_THEME_JSON_BYTES} 字节"),
            format!("{} 字节", raw.len()),
        ));
    }
    let text = std::str::from_utf8(raw).map_err(|_| {
        ValidationError::single(
            "invalid_theme_pack",
            "theme.json 不是合法的 UTF-8",
            "theme.json",
            "合法 UTF-8 JSON",
            "非 UTF-8 字节序列",
        )
    })?;
    let mut de = serde_json::Deserializer::from_str(text);
    let value = StrictJsonSeed { depth: 1 }
        .deserialize(&mut de)
        .map_err(|e| {
            ValidationError::single(
                "invalid_theme_pack",
                "theme.json 解析失败",
                "theme.json",
                "合法 JSON（嵌套 <= 6 层且无重复键）",
                e.to_string(),
            )
        })?;
    de.end().map_err(|e| {
        ValidationError::single(
            "invalid_theme_pack",
            "theme.json 尾部存在多余内容",
            "theme.json",
            "单一完整 JSON 文档",
            e.to_string(),
        )
    })?;
    Ok(value)
}

fn is_zip_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
        || bytes.starts_with(b"PK\x05\x06")
        || bytes.starts_with(b"PK\x07\x08")
}

fn looks_like_json_object(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .copied()
        .find(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        == Some(b'{')
}

pub fn extract_upload(bytes: &[u8]) -> Result<ExtractedUpload, ValidationError> {
    if bytes.is_empty() {
        return Err(ValidationError::single(
            "invalid_theme_pack",
            "上传文件为空",
            "file",
            "非空 .json 或 .zip 主题包",
            "0 字节",
        ));
    }
    if bytes.len() > MAX_THEME_UPLOAD_BYTES {
        return Err(ValidationError::single(
            "invalid_theme_pack",
            "上传文件超过 8 MiB 上限",
            "file",
            format!("<= {MAX_THEME_UPLOAD_BYTES} 字节"),
            format!("{} 字节", bytes.len()),
        ));
    }

    if is_zip_magic(bytes) {
        return extract_zip(bytes);
    }

    if looks_like_json_object(bytes) {
        if bytes.len() > MAX_THEME_JSON_BYTES {
            return Err(ValidationError::single(
                "invalid_theme_pack",
                "theme.json 超过 64 KiB 上限",
                "theme.json",
                format!("<= {MAX_THEME_JSON_BYTES} 字节"),
                format!("{} 字节", bytes.len()),
            ));
        }
        return Ok(ExtractedUpload {
            theme_json: bytes.to_vec(),
            assets: BTreeMap::new(),
            is_zip: false,
        });
    }

    Err(ValidationError::single(
        "invalid_theme_pack",
        "文件头既不是 ZIP 也不是 JSON 对象",
        "file",
        "JSON 对象或 ZIP 压缩包",
        "不支持的文件头",
    ))
}

fn has_unsafe_zip_path(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with('/')
        || name.contains('\\')
        || name.contains('\0')
        || name.chars().any(char::is_control)
    {
        return true;
    }
    for seg in name.split('/') {
        if seg == ".." || seg == "." {
            return true;
        }
    }
    false
}

fn declared_zip_entries(bytes: &[u8]) -> Option<usize> {
    let at = bytes.windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let total = bytes.get(at + 10..at + 12)?;
    Some(usize::from(u16::from_le_bytes([total[0], total[1]])))
}

fn extract_zip(bytes: &[u8]) -> Result<ExtractedUpload, ValidationError> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| {
        ValidationError::single(
            "invalid_theme_pack",
            "无法解析 ZIP 压缩包",
            "zip",
            "合法的 ZIP 文件",
            e.to_string(),
        )
    })?;

    let count = archive.len();
    // The zip reader keys entries by name, so exact duplicates collapse; compare with the
    // count declared in the end-of-central-directory record to reject them.
    if declared_zip_entries(bytes) != Some(count) {
        return Err(ValidationError::single(
            "invalid_theme_pack",
            "ZIP 条目重名或目录记录不一致",
            "zip",
            "条目名称唯一且与目录记录的数量一致",
            count.to_string(),
        ));
    }
    if count == 0 || count > MAX_ZIP_ENTRIES {
        return Err(ValidationError::single(
            "invalid_theme_pack",
            "ZIP 条目数量超出规范限制",
            "zip",
            format!("1..={MAX_ZIP_ENTRIES} 个条目"),
            count.to_string(),
        ));
    }

    let mut issues: Vec<ValidationIssue> = Vec::new();
    let mut seen_lower: HashSet<String> = HashSet::with_capacity(count);
    let mut total_decompressed: u64 = 0;
    let mut theme_json: Option<Vec<u8>> = None;
    let mut assets: BTreeMap<String, Vec<u8>> = BTreeMap::new();

    for idx in 0..count {
        if issues.len() >= MAX_ISSUES {
            break;
        }

        let (name, declared_size, is_encrypted, is_symlink) = {
            let raw = match archive.by_index_raw(idx) {
                Ok(entry) => entry,
                Err(e) => {
                    issues.push(ValidationIssue::new(
                        format!("zip[{idx}]"),
                        "可读取的 ZIP 条目头",
                        e.to_string(),
                    ));
                    continue;
                }
            };
            let name_str = match std::str::from_utf8(raw.name_raw()) {
                Ok(s) => s.to_owned(),
                Err(_) => {
                    issues.push(ValidationIssue::new(
                        format!("zip[{idx}]"),
                        "UTF-8 文件名",
                        "非 UTF-8 字节",
                    ));
                    continue;
                }
            };
            let is_symlink = raw
                .unix_mode()
                .is_some_and(|mode| (mode & 0o17_0000) == 0o12_0000);
            (name_str, raw.size(), raw.encrypted(), is_symlink)
        };

        let mut entry_bad = false;
        if is_encrypted {
            issues.push(ValidationIssue::new(&name, "未加密条目", "条目已加密"));
            entry_bad = true;
        }
        if is_symlink {
            issues.push(ValidationIssue::new(
                &name,
                "普通文件或目录",
                "符号链接条目",
            ));
            entry_bad = true;
        }
        if has_unsafe_zip_path(&name) {
            issues.push(ValidationIssue::new(
                &name,
                "安全的相对路径（无 ..、绝对路径、反斜杠）",
                &name,
            ));
            entry_bad = true;
        }
        if !seen_lower.insert(name.to_ascii_lowercase()) {
            issues.push(ValidationIssue::new(
                &name,
                "条目名称唯一（忽略大小写）",
                &name,
            ));
            entry_bad = true;
        }

        enum EntryKind {
            ThemeJson,
            AssetsDir,
            AssetFile,
        }

        let kind = if name == "theme.json" {
            Some(EntryKind::ThemeJson)
        } else if name == "assets/" {
            Some(EntryKind::AssetsDir)
        } else if is_valid_asset_path(&name) {
            Some(EntryKind::AssetFile)
        } else {
            issues.push(ValidationIssue::new(
                &name,
                "仅允许 theme.json、assets/ 或 assets/<小写文件名>.(png|jpg|jpeg|webp)",
                &name,
            ));
            entry_bad = true;
            None
        };

        if entry_bad {
            continue;
        }
        let Some(kind) = kind else {
            continue;
        };

        let entry_cap: u64 = match kind {
            EntryKind::ThemeJson => MAX_THEME_JSON_BYTES as u64,
            EntryKind::AssetsDir => 0,
            EntryKind::AssetFile => MAX_IMAGE_BYTES as u64,
        };

        let mut entry = match archive.by_index(idx) {
            Ok(e) => e,
            Err(e) => {
                issues.push(ValidationIssue::new(
                    &name,
                    "可正常解压的 ZIP 条目",
                    e.to_string(),
                ));
                continue;
            }
        };

        let mut data = Vec::new();
        let mut limited = (&mut entry).take(entry_cap + 1);
        if let Err(e) = limited.read_to_end(&mut data) {
            issues.push(ValidationIssue::new(
                &name,
                "完整的压缩数据流",
                e.to_string(),
            ));
            continue;
        }
        let actual_len = data.len() as u64;
        if actual_len > entry_cap {
            issues.push(ValidationIssue::new(
                &name,
                format!("<= {entry_cap} 字节"),
                format!(">= {actual_len} 字节"),
            ));
            continue;
        }
        total_decompressed = total_decompressed.saturating_add(actual_len);
        if total_decompressed > MAX_ZIP_DECOMPRESSED_BYTES {
            issues.push(ValidationIssue::new(
                "zip",
                format!("解压后总计 <= {MAX_ZIP_DECOMPRESSED_BYTES} 字节"),
                format!("{total_decompressed} 字节"),
            ));
            break;
        }
        if actual_len != declared_size {
            issues.push(ValidationIssue::new(
                &name,
                format!("ZIP 头声明大小与实际一致 ({actual_len} 字节)"),
                format!("头声明 {declared_size} 字节"),
            ));
            continue;
        }

        match kind {
            EntryKind::ThemeJson => theme_json = Some(data),
            EntryKind::AssetsDir => {}
            EntryKind::AssetFile => {
                assets.insert(name, data);
            }
        }
    }

    if !issues.is_empty() {
        return Err(ValidationError::new(
            "invalid_theme_pack",
            "主题 ZIP 包校验失败",
            issues,
        ));
    }

    let Some(theme_json) = theme_json else {
        return Err(ValidationError::single(
            "invalid_theme_pack",
            "ZIP 根目录缺少 theme.json",
            "theme.json",
            "根目录存在 theme.json",
            "缺失",
        ));
    };

    Ok(ExtractedUpload {
        theme_json,
        assets,
        is_zip: true,
    })
}

fn validate_text_field(
    raw: Option<&Value>,
    path: &str,
    required: bool,
    min_chars: usize,
    max_chars: usize,
    reject_blank: bool,
    issues: &mut Vec<ValidationIssue>,
) -> Option<String> {
    let Some(val) = raw else {
        if required {
            issues.push(ValidationIssue::new(path, "必填字符串", "缺失"));
        }
        return None;
    };
    let Some(s) = val.as_str() else {
        issues.push(ValidationIssue::new(
            path,
            "字符串",
            summarize_json_value(val),
        ));
        return None;
    };
    let char_len = s.chars().count();
    let has_ctrl = s.chars().any(char::is_control);
    let blank_err = reject_blank && s.trim().is_empty();
    if has_ctrl || blank_err || char_len < min_chars || char_len > max_chars {
        issues.push(ValidationIssue::new(
            path,
            format!("{min_chars}–{max_chars} 字且不含控制字符"),
            s,
        ));
        return None;
    }
    Some(s.to_owned())
}

fn validate_scheme(
    raw: Option<&Value>,
    path: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Option<ThemeScheme> {
    let Some(val) = raw else {
        issues.push(ValidationIssue::new(path, "必填对象", "缺失"));
        return None;
    };
    let Some(obj) = val.as_object() else {
        issues.push(ValidationIssue::new(
            path,
            "JSON 对象",
            summarize_json_value(val),
        ));
        return None;
    };

    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "colors" | "lineAlpha" | "grid" | "shadow" | "background"
        ) {
            issues.push(ValidationIssue::new(
                format!("{path}.{key}"),
                "已知字段 (colors, lineAlpha, grid, shadow, background)",
                key,
            ));
        }
    }

    let mut colors = BTreeMap::new();
    let mut colors_ok = true;
    match obj.get("colors") {
        None => {
            issues.push(ValidationIssue::new(
                format!("{path}.colors"),
                "必填对象",
                "缺失",
            ));
            colors_ok = false;
        }
        Some(c_val) => {
            if let Some(c_obj) = c_val.as_object() {
                for key in c_obj.keys() {
                    if !COLOR_KEYS.contains(&key.as_str()) {
                        issues.push(ValidationIssue::new(
                            format!("{path}.colors.{key}"),
                            "§3 允许的 13 个颜色变量之一",
                            key,
                        ));
                    }
                }
                for key in COLOR_KEYS {
                    match c_obj.get(key) {
                        None => {
                            issues.push(ValidationIssue::new(
                                format!("{path}.colors.{key}"),
                                "#rrggbb 颜色值",
                                "缺失",
                            ));
                            colors_ok = false;
                        }
                        Some(v) => {
                            if let Some(s) = v.as_str()
                                && let Some((_, normalized)) = parse_hex_rgb(s)
                            {
                                colors.insert(key.to_owned(), normalized);
                            } else {
                                issues.push(ValidationIssue::new(
                                    format!("{path}.colors.{key}"),
                                    "#rrggbb 十六进制颜色",
                                    summarize_json_value(v),
                                ));
                                colors_ok = false;
                            }
                        }
                    }
                }
            } else {
                issues.push(ValidationIssue::new(
                    format!("{path}.colors"),
                    "JSON 对象",
                    summarize_json_value(c_val),
                ));
                colors_ok = false;
            }
        }
    }

    let mut line_alpha = 0.12_f64;
    if let Some(v) = obj.get("lineAlpha") {
        match v.as_f64() {
            Some(n) if n.is_finite() && (0.08..=0.30).contains(&n) => {
                line_alpha = (n * 1000.0).round() / 1000.0;
            }
            _ => {
                issues.push(ValidationIssue::new(
                    format!("{path}.lineAlpha"),
                    "0.08 到 0.30 之间的数字",
                    summarize_json_value(v),
                ));
            }
        }
    }

    let mut grid = true;
    if let Some(v) = obj.get("grid") {
        match v.as_bool() {
            Some(b) => grid = b,
            None => {
                issues.push(ValidationIssue::new(
                    format!("{path}.grid"),
                    "布尔值",
                    summarize_json_value(v),
                ));
            }
        }
    }

    let mut shadow = "hard".to_owned();
    if let Some(v) = obj.get("shadow") {
        match v.as_str() {
            Some(s) if matches!(s, "hard" | "hard-sm" | "none") => {
                shadow = s.to_owned();
            }
            _ => {
                issues.push(ValidationIssue::new(
                    format!("{path}.shadow"),
                    "hard / hard-sm / none",
                    summarize_json_value(v),
                ));
            }
        }
    }

    let mut background = None;
    if let Some(v) = obj.get("background") {
        match v.as_str() {
            Some(s) if is_valid_asset_path(s) => background = Some(s.to_owned()),
            _ => {
                issues.push(ValidationIssue::new(
                    format!("{path}.background"),
                    "assets/<小写文件名>.(png|jpg|jpeg|webp)",
                    summarize_json_value(v),
                ));
            }
        }
    }

    if !colors_ok {
        return None;
    }

    Some(ThemeScheme {
        colors,
        line_alpha,
        grid,
        shadow,
        background,
    })
}

#[derive(Clone, Copy, Debug)]
pub struct ContrastSummary {
    pub min_sheet_text: f64,
    pub min_sheet_dim: f64,
}

const CONTRAST_RULES: &[(&[&str], &[&str], f64)] = &[
    (&["text"], &["paper", "raised", "raised-2"], 7.0),
    (&["dim"], &["paper", "raised", "raised-2"], 4.5),
    (&["ink", "error-text"], &["paper", "raised"], 4.5),
    (&["hanko"], &["paper", "raised"], 3.5),
    (&["on-hanko"], &["hanko"], 3.5),
    (&["faint", "gold", "ok", "warn"], &["paper", "raised"], 3.0),
];

const PURE_BLACK: RgbColor = RgbColor {
    r: 0.0,
    g: 0.0,
    b: 0.0,
};
const PURE_WHITE: RgbColor = RgbColor {
    r: 255.0,
    g: 255.0,
    b: 255.0,
};

pub fn check_theme_contrast(
    theme: &ThemePack,
    issues: &mut Vec<ValidationIssue>,
) -> ContrastSummary {
    let mut min_sheet_text = f64::INFINITY;
    let mut min_sheet_dim = f64::INFINITY;

    for (mode_key, scheme) in [("light", &theme.light), ("dark", &theme.dark)] {
        let mut parsed: BTreeMap<&str, RgbColor> = BTreeMap::new();
        for key in COLOR_KEYS {
            if let Some(hex) = scheme.colors.get(key)
                && let Some((rgb, _)) = parse_hex_rgb(hex)
            {
                parsed.insert(key, rgb);
            } else {
                issues.push(ValidationIssue::new(
                    format!("{mode_key}.colors.{key}"),
                    "#rrggbb",
                    scheme.colors.get(key).map(String::as_str).unwrap_or("缺失"),
                ));
                return ContrastSummary {
                    min_sheet_text: 0.0,
                    min_sheet_dim: 0.0,
                };
            }
        }

        for &(fgs, bgs, min_ratio) in CONTRAST_RULES {
            for &fg in fgs {
                let fg_rgb = parsed[fg];
                let mut lowest = f64::INFINITY;
                let mut lowest_bg = bgs[0];
                for &bg in bgs {
                    let ratio = contrast_ratio(fg_rgb, parsed[bg]);
                    if ratio < lowest {
                        lowest = ratio;
                        lowest_bg = bg;
                    }
                }
                if lowest < min_ratio {
                    issues.push(ValidationIssue::new(
                        format!("{mode_key}.colors.{fg}"),
                        format!("对 {lowest_bg} 对比度 >= {min_ratio:.1}"),
                        format!("{lowest:.2}"),
                    ));
                }
            }
        }

        let paper = parsed["paper"];
        let over_black = blend_rgb(PURE_BLACK, paper, 0.9);
        let over_white = blend_rgb(PURE_WHITE, paper, 0.9);
        let text_sheet = contrast_ratio(parsed["text"], over_black)
            .min(contrast_ratio(parsed["text"], over_white));
        let dim_sheet = contrast_ratio(parsed["dim"], over_black)
            .min(contrast_ratio(parsed["dim"], over_white));
        min_sheet_text = min_sheet_text.min(text_sheet);
        min_sheet_dim = min_sheet_dim.min(dim_sheet);
        if text_sheet < 7.0 {
            issues.push(ValidationIssue::new(
                format!("{mode_key}.colors.text"),
                "90% 内容纸最坏对比度 >= 7.0",
                format!("{text_sheet:.2}"),
            ));
        }
        if dim_sheet < 4.5 {
            issues.push(ValidationIssue::new(
                format!("{mode_key}.colors.dim"),
                "90% 内容纸最坏对比度 >= 4.5",
                format!("{dim_sheet:.2}"),
            ));
        }
    }

    ContrastSummary {
        min_sheet_text,
        min_sheet_dim,
    }
}

pub fn validate_theme_json_bytes(
    raw_json: &[u8],
) -> Result<(ThemePack, SemVer, Vec<String>), ValidationError> {
    let root = parse_strict_json(raw_json)?;
    let Some(obj) = root.as_object() else {
        return Err(ValidationError::single(
            "invalid_theme_pack",
            "主题文件根节点必须是 JSON 对象",
            "$",
            "JSON 对象",
            summarize_json_value(&root),
        ));
    };

    // §5 Step 3: inspect spec first
    let mut issues: Vec<ValidationIssue> = Vec::new();
    match obj.get("spec") {
        None => {
            issues.push(ValidationIssue::new("spec", "1", "缺失"));
        }
        Some(spec_val) => {
            if let Some(spec_num) = spec_val.as_u64() {
                if spec_num > SUPPORTED_SPEC {
                    return Err(ValidationError::single(
                        "unsupported_spec",
                        format!(
                            "主题包需要规范版本 {spec_num}，当前服务器仅支持规范版本 {SUPPORTED_SPEC}"
                        ),
                        "spec",
                        SUPPORTED_SPEC.to_string(),
                        spec_num.to_string(),
                    ));
                }
                if spec_num != SUPPORTED_SPEC {
                    issues.push(ValidationIssue::new(
                        "spec",
                        SUPPORTED_SPEC.to_string(),
                        spec_num.to_string(),
                    ));
                }
            } else {
                issues.push(ValidationIssue::new(
                    "spec",
                    SUPPORTED_SPEC.to_string(),
                    summarize_json_value(spec_val),
                ));
            }
        }
    }

    // §5 Step 4: unknown fields & reserved fields
    let mut ignored_fields = Vec::new();
    for reserved in RESERVED_IGNORED_KEYS {
        if obj.contains_key(reserved) {
            ignored_fields.push(reserved.to_owned());
        }
    }

    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "spec"
                | "id"
                | "name"
                | "version"
                | "author"
                | "description"
                | "light"
                | "dark"
                | "headingFont"
                | "posterRadius"
                | "button"
                | "density"
                | "layout"
                | "blocks"
        ) {
            issues.push(ValidationIssue::new(key, "规范 1 已知字段", key));
        }
    }

    // §5 Step 5: types, ranges, built-in ID check
    let id = match obj.get("id") {
        None => {
            issues.push(ValidationIssue::new("id", "必填主题 ID", "缺失"));
            None
        }
        Some(v) => match v.as_str() {
            Some(s) if is_valid_theme_id(s) => {
                if is_builtin_theme_id(s) {
                    issues.push(ValidationIssue::new(
                        "id",
                        "不能与内置风格 (genkou, plain, slate) 重名",
                        s,
                    ));
                    None
                } else {
                    Some(s.to_owned())
                }
            }
            _ => {
                issues.push(ValidationIssue::new(
                    "id",
                    "2–39 位小写字母/数字/连字符，以字母或数字开头",
                    summarize_json_value(v),
                ));
                None
            }
        },
    };

    let name = validate_text_field(obj.get("name"), "name", true, 1, 40, true, &mut issues);

    let (version, version_parsed) = match obj.get("version") {
        None => {
            issues.push(ValidationIssue::new("version", "主.次.修 (0–9999)", "缺失"));
            (None, None)
        }
        Some(v) => match v.as_str().and_then(|s| SemVer::parse(s).map(|sv| (s, sv))) {
            Some((s, sv)) => (Some(s.to_owned()), Some(sv)),
            None => {
                issues.push(ValidationIssue::new(
                    "version",
                    "主.次.修，每段 0–9999（无前导零）",
                    summarize_json_value(v),
                ));
                (None, None)
            }
        },
    };

    let author = validate_text_field(
        obj.get("author"),
        "author",
        false,
        0,
        60,
        false,
        &mut issues,
    );
    let description = validate_text_field(
        obj.get("description"),
        "description",
        false,
        0,
        200,
        false,
        &mut issues,
    );

    let mut heading_font = "serif".to_owned();
    if let Some(v) = obj.get("headingFont") {
        match v.as_str() {
            Some(s) if matches!(s, "serif" | "sans") => heading_font = s.to_owned(),
            _ => issues.push(ValidationIssue::new(
                "headingFont",
                "serif 或 sans",
                summarize_json_value(v),
            )),
        }
    }

    let mut poster_radius: u8 = 3;
    if let Some(v) = obj.get("posterRadius") {
        match v.as_u64() {
            Some(n) if n <= 8 => poster_radius = n as u8,
            _ => issues.push(ValidationIssue::new(
                "posterRadius",
                "0 到 8 之间的整数",
                summarize_json_value(v),
            )),
        }
    }

    let mut button = None;
    if let Some(v) = obj.get("button") {
        match v.as_str() {
            Some(s) if matches!(s, "ink" | "thin" | "round") => button = Some(s.to_owned()),
            _ => issues.push(ValidationIssue::new(
                "button",
                "ink / thin / round",
                summarize_json_value(v),
            )),
        }
    }

    let mut density = None;
    if let Some(v) = obj.get("density") {
        match v.as_str() {
            Some(s) if matches!(s, "tight" | "std" | "loose") => density = Some(s.to_owned()),
            _ => issues.push(ValidationIssue::new(
                "density",
                "tight / std / loose",
                summarize_json_value(v),
            )),
        }
    }

    let light = validate_scheme(obj.get("light"), "light", &mut issues);
    let dark = validate_scheme(obj.get("dark"), "dark", &mut issues);

    // §5 Step 6: contrast checks (run as soon as both schemes have valid 13 colors)
    if let (Some(l), Some(d)) = (&light, &dark) {
        let candidate = ThemePack {
            spec: SUPPORTED_SPEC,
            id: id.clone().unwrap_or_else(|| "candidate".to_owned()),
            name: name.clone().unwrap_or_else(|| "candidate".to_owned()),
            version: version.clone().unwrap_or_else(|| "1.0.0".to_owned()),
            author: author.clone(),
            description: description.clone(),
            light: l.clone(),
            dark: d.clone(),
            heading_font: heading_font.clone(),
            poster_radius,
            button: button.clone(),
            density: density.clone(),
        };
        check_theme_contrast(&candidate, &mut issues);
    }

    if !issues.is_empty() {
        return Err(ValidationError::new(
            "invalid_theme_pack",
            "主题包字段或对比度校验未通过",
            issues,
        ));
    }

    let theme = ThemePack {
        spec: SUPPORTED_SPEC,
        id: id.expect("checked"),
        name: name.expect("checked"),
        version: version.expect("checked"),
        author,
        description,
        light: light.expect("checked"),
        dark: dark.expect("checked"),
        heading_font,
        poster_radius,
        button,
        density,
    };

    Ok((theme, version_parsed.expect("checked"), ignored_fields))
}

fn expected_media_type_for_ext(path: &str) -> Option<&'static str> {
    let ext = path.rsplit('.').next()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

pub fn validate_image_header(
    path: &str,
    bytes: &[u8],
    require_ext_match: bool,
) -> Result<ImageHeaderInfo, ValidationIssue> {
    if bytes.is_empty() {
        return Err(ValidationIssue::new(path, "非空图片文件", "0 字节"));
    }
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(ValidationIssue::new(
            path,
            format!("<= {MAX_IMAGE_BYTES} 字节"),
            format!("{} 字节", bytes.len()),
        ));
    }

    let probed = komga_archive::probe_image_reader(bytes)
        .map_err(|e| ValidationIssue::new(path, "合法的图片文件", e.to_string()))?
        .ok_or_else(|| ValidationIssue::new(path, "PNG / JPEG / WebP 图片", "无法识别的文件头"))?;

    let media_type = probed.image.media_type;
    if !matches!(media_type, "image/png" | "image/jpeg" | "image/webp") {
        return Err(ValidationIssue::new(
            path,
            "仅支持 PNG、JPEG、WebP",
            media_type,
        ));
    }

    if require_ext_match
        && let Some(expected_mt) = expected_media_type_for_ext(path)
        && expected_mt != media_type
    {
        return Err(ValidationIssue::new(
            path,
            format!("扩展名与文件头一致 ({expected_mt})"),
            media_type,
        ));
    }

    let (width, height) = probed
        .width
        .zip(probed.height)
        .ok_or_else(|| ValidationIssue::new(path, "可解析的图片宽高", "缺失尺寸"))?;

    if width == 0
        || height == 0
        || width > MAX_IMAGE_AXIS
        || height > MAX_IMAGE_AXIS
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        return Err(ValidationIssue::new(
            path,
            format!("宽高 <= {MAX_IMAGE_AXIS} 且总像素 <= {MAX_IMAGE_PIXELS}"),
            format!("{width}x{height}"),
        ));
    }

    Ok(ImageHeaderInfo {
        media_type,
        width,
        height,
        byte_len: bytes.len(),
    })
}

pub fn validate_upload_package(bytes: &[u8]) -> Result<ValidatedPackage, ValidationError> {
    let extracted = extract_upload(bytes)?;
    let (theme, version_parsed, ignored_fields) = validate_theme_json_bytes(&extracted.theme_json)?;

    let mut issues: Vec<ValidationIssue> = Vec::new();
    let mut referenced_paths: Vec<(&str, &str)> = Vec::new();
    if let Some(bg) = theme.light.background.as_deref() {
        referenced_paths.push(("light.background", bg));
    }
    if let Some(bg) = theme.dark.background.as_deref() {
        referenced_paths.push(("dark.background", bg));
    }

    if !extracted.is_zip && !referenced_paths.is_empty() {
        for (field, path) in &referenced_paths {
            issues.push(ValidationIssue::new(
                *field,
                "纯 JSON 包不能引用背景图片（请打包为 ZIP）",
                *path,
            ));
        }
        return Err(ValidationError::new(
            "invalid_theme_pack",
            "纯 JSON 主题包不允许引用背景图",
            issues,
        ));
    }

    let mut used_assets: HashSet<&str> = HashSet::new();
    let mut referenced_assets: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut asset_headers: BTreeMap<String, ImageHeaderInfo> = BTreeMap::new();

    for (field, rel_path) in referenced_paths {
        used_assets.insert(rel_path);
        let Some(img_bytes) = extracted.assets.get(rel_path) else {
            issues.push(ValidationIssue::new(
                field,
                format!("ZIP 中存在 {rel_path}"),
                "包内缺少该图片",
            ));
            continue;
        };
        if !referenced_assets.contains_key(rel_path) {
            match validate_image_header(rel_path, img_bytes, true) {
                Ok(info) => {
                    asset_headers.insert(rel_path.to_owned(), info);
                    referenced_assets.insert(rel_path.to_owned(), img_bytes.clone());
                }
                Err(issue) => issues.push(issue),
            }
        }
    }

    for asset_path in extracted.assets.keys() {
        if !used_assets.contains(asset_path.as_str()) {
            issues.push(ValidationIssue::new(
                asset_path,
                "ZIP 中的图片必须被 light.background 或 dark.background 引用",
                "未被引用",
            ));
        }
    }

    if !issues.is_empty() {
        return Err(ValidationError::new(
            "invalid_theme_pack",
            "主题包图片校验未通过",
            issues,
        ));
    }

    Ok(ValidatedPackage {
        theme,
        version_parsed,
        ignored_fields,
        referenced_assets,
        asset_headers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use serde_json::json;
    use std::io::Write;

    fn sample_theme() -> Value {
        let mut val: Value =
            serde_json::from_str(include_str!("../../../../web/src/themes/slate.json")).unwrap();
        let obj = val.as_object_mut().unwrap();
        obj.insert("id".into(), json!("sample-pack"));
        obj.insert("name".into(), json!("示例主题"));
        obj.insert("version".into(), json!("1.0.0"));
        val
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

    type ZipTestEntry<'a> = (&'a str, &'a [u8], bool, u16, u32, Option<u32>);

    fn build_zip(entries: &[ZipTestEntry<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, data, deflate, flags, mode, uncomp_override) in entries {
            let local_off = out.len() as u32;
            let crc = crc32(data);
            let payload = if deflate {
                let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
                enc.write_all(data).unwrap();
                enc.finish().unwrap()
            } else {
                data.to_vec()
            };
            let method: u16 = if deflate { 8 } else { 0 };
            let comp_size = payload.len() as u32;
            let uncomp_size = uncomp_override.unwrap_or(data.len() as u32);
            let name_bytes = name.as_bytes();
            let name_len = name_bytes.len() as u16;

            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&flags.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&comp_size.to_le_bytes());
            out.extend_from_slice(&uncomp_size.to_le_bytes());
            out.extend_from_slice(&name_len.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&payload);

            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&((3u16 << 8) | 20u16).to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&flags.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&comp_size.to_le_bytes());
            cd.extend_from_slice(&uncomp_size.to_le_bytes());
            cd.extend_from_slice(&name_len.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&(mode << 16).to_le_bytes());
            cd.extend_from_slice(&local_off.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }
        let cd_off = out.len() as u32;
        let cd_len = cd.len() as u32;
        out.extend_from_slice(&cd);
        let count = entries.len() as u16;
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_len.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn png_header_only(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::from([137_u8, 80, 78, 71, 13, 10, 26, 10]);
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        let push = |buf: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]| {
            buf.extend_from_slice(&(data.len() as u32).to_be_bytes());
            buf.extend_from_slice(tag);
            buf.extend_from_slice(data);
            let mut c = Vec::from(tag.as_slice());
            c.extend_from_slice(data);
            buf.extend_from_slice(&crc32(&c).to_be_bytes());
        };
        push(&mut out, b"IHDR", &ihdr);
        push(
            &mut out,
            b"IDAT",
            &[0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01],
        );
        push(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn shared_contrast_fixture_matches_frontend_exactly() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/m9_themes/contrast_cases.json"
        ))
        .unwrap();

        for pair in fixture["pairs"].as_array().unwrap() {
            let label = pair["label"].as_str().unwrap();
            let (fg, _) = parse_hex_rgb(pair["fg"].as_str().unwrap()).unwrap();
            let (bg, _) = parse_hex_rgb(pair["bg"].as_str().unwrap()).unwrap();
            let ratio = contrast_ratio(fg, bg);
            let expected = pair["ratio"].as_f64().unwrap();
            assert!(
                (ratio - expected).abs() < 1e-6,
                "{label}: {ratio} != {expected}"
            );
            if let Some(exp_black) = pair["sheet90OverBlack"].as_f64() {
                let got = contrast_ratio(fg, blend_rgb(PURE_BLACK, bg, 0.9));
                assert!((got - exp_black).abs() < 1e-6, "{label} overBlack");
            }
            if let Some(exp_white) = pair["sheet90OverWhite"].as_f64() {
                let got = contrast_ratio(fg, blend_rgb(PURE_WHITE, bg, 0.9));
                assert!((got - exp_white).abs() < 1e-6, "{label} overWhite");
            }
        }

        for item in fixture["packs"].as_array().unwrap() {
            let name = item["name"].as_str().unwrap();
            let expected_ok = item["ok"].as_bool().unwrap();
            let exp_text = item["minSheetText"].as_f64().unwrap();
            let exp_dim = item["minSheetDim"].as_f64().unwrap();

            let raw = serde_json::to_vec(&item["theme"]).unwrap();
            let res = validate_theme_json_bytes(&raw);
            assert_eq!(res.is_ok(), expected_ok, "pack {name} mismatch: {res:?}");

            let theme: ThemePack = {
                let v = &item["theme"];
                let light_c = v["light"]["colors"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
                    .collect();
                let dark_c = v["dark"]["colors"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
                    .collect();
                ThemePack {
                    spec: 1,
                    id: v["id"].as_str().unwrap().to_owned(),
                    name: v["name"].as_str().unwrap().to_owned(),
                    version: v["version"].as_str().unwrap().to_owned(),
                    author: None,
                    description: None,
                    light: ThemeScheme {
                        colors: light_c,
                        line_alpha: 0.12,
                        grid: true,
                        shadow: "hard".into(),
                        background: None,
                    },
                    dark: ThemeScheme {
                        colors: dark_c,
                        line_alpha: 0.12,
                        grid: true,
                        shadow: "hard".into(),
                        background: None,
                    },
                    heading_font: "serif".into(),
                    poster_radius: 3,
                    button: None,
                    density: None,
                }
            };
            let mut contrast_issues = Vec::new();
            let summary = check_theme_contrast(&theme, &mut contrast_issues);
            assert!(
                (summary.min_sheet_text - exp_text).abs() < 1e-6,
                "{name}: text {} != {exp_text}",
                summary.min_sheet_text
            );
            assert!(
                (summary.min_sheet_dim - exp_dim).abs() < 1e-6,
                "{name}: dim {} != {exp_dim}",
                summary.min_sheet_dim
            );
        }
    }

    #[test]
    fn validates_every_schema_and_security_rule() {
        // Reserved layout & blocks preserved in deterministic order
        let mut reserved = sample_theme();
        reserved["blocks"] = json!(["a"]);
        reserved["layout"] = json!({"x": 1});
        let parsed = validate_upload_package(&serde_json::to_vec(&reserved).unwrap()).unwrap();
        assert_eq!(parsed.ignored_fields, vec!["layout", "blocks"]);

        // Bad scalar / enum / color / version / id rules
        let mut cases: Vec<(&str, Value)> = Vec::new();
        for bad_id in ["a", "-abc", "Abc", "genkou", "plain", "slate"] {
            let mut t = sample_theme();
            t["id"] = json!(bad_id);
            cases.push(("bad-id", t));
        }
        for bad_ver in ["01.0.0", "1.0", "10000.0.0", "1.0.0-alpha"] {
            let mut t = sample_theme();
            t["version"] = json!(bad_ver);
            cases.push(("bad-ver", t));
        }
        for (field, val) in [
            ("name", json!("")),
            ("name", json!("   ")),
            ("name", json!("a\nb")),
            ("name", json!("x".repeat(41))),
            ("author", json!("a\x00b")),
            ("author", json!("x".repeat(61))),
            ("description", json!("x".repeat(201))),
            ("headingFont", json!("mono")),
            ("posterRadius", json!(9)),
            ("posterRadius", json!(2.5)),
            ("button", json!("flat")),
            ("density", json!("wide")),
        ] {
            let mut t = sample_theme();
            t[field] = val;
            cases.push((field, t));
        }
        {
            let mut t = sample_theme();
            t["light"]["lineAlpha"] = json!(0.05);
            cases.push(("lineAlpha-low", t));
        }
        {
            let mut t = sample_theme();
            t["dark"]["lineAlpha"] = json!(0.31);
            cases.push(("lineAlpha-high", t));
        }
        {
            let mut t = sample_theme();
            t["light"]["shadow"] = json!("soft");
            cases.push(("shadow", t));
        }
        {
            let mut t = sample_theme();
            t["light"]["grid"] = json!("yes");
            cases.push(("grid", t));
        }
        {
            let mut t = sample_theme();
            t["light"]["colors"]["paper"] = json!("red");
            cases.push(("color-name", t));
        }
        {
            let mut t = sample_theme();
            t["light"]["colors"]["paper"] = json!("var(--paper)");
            cases.push(("color-var", t));
        }
        {
            let mut t = sample_theme();
            t["light"]["colors"].as_object_mut().unwrap().remove("warn");
            cases.push(("missing-color", t));
        }
        {
            let mut t = sample_theme();
            t["light"]["colors"]["--line"] = json!("#000000");
            cases.push(("forbidden-derived-var", t));
        }
        {
            let mut t = sample_theme();
            t.as_object_mut().unwrap().remove("dark");
            cases.push(("missing-dark", t));
        }
        {
            let mut t = sample_theme();
            t["unknownTop"] = json!(1);
            cases.push(("unknown-top", t));
        }

        for (label, val) in cases {
            let bytes = serde_json::to_vec(&val).unwrap();
            assert!(
                validate_upload_package(&bytes).is_err(),
                "expected {label} to fail"
            );
        }

        // Duplicate key, >6 depth, spec=2, invalid UTF-8
        assert!(validate_upload_package(br#"{"spec":1,"spec":1}"#).is_err());
        let mut deep = sample_theme();
        deep["layout"] = json!({"a": {"b": {"c": {"d": {"e": 1}}}}});
        assert!(validate_upload_package(&serde_json::to_vec(&deep).unwrap()).is_err());
        let mut s2 = sample_theme();
        s2["spec"] = json!(2);
        let s2_err = validate_upload_package(&serde_json::to_vec(&s2).unwrap()).unwrap_err();
        assert_eq!(s2_err.code, "unsupported_spec");
        assert!(validate_upload_package(&[b'{', 0xff, b'}']).is_err());

        // Image header validation: oversized pixels/axis, ext mismatch, SVG
        let over_px = png_header_only(4001, 4001);
        assert!(validate_image_header("assets/bg.png", &over_px, true).is_err());
        let over_axis = png_header_only(8193, 2);
        assert!(validate_image_header("assets/bg.png", &over_axis, true).is_err());
        let ok_png = png_header_only(100, 100);
        assert!(validate_image_header("assets/bg.jpg", &ok_png, true).is_err());
        assert!(validate_image_header("assets/bg.png", &ok_png, true).is_ok());

        // ZIP security: symlink, encrypted, lying size, unreferenced, duplicate case
        let tj = serde_json::to_vec(&sample_theme()).unwrap();
        let sym_zip = build_zip(&[
            ("theme.json", &tj, false, 0, 0o100644, None),
            ("assets/a.png", b"/etc/passwd", false, 0, 0o120777, None),
        ]);
        assert!(validate_upload_package(&sym_zip).is_err());

        let enc_zip = build_zip(&[("theme.json", &tj, false, 0x0001, 0o100644, None)]);
        assert!(validate_upload_package(&enc_zip).is_err());

        let lie_zip = build_zip(&[("theme.json", &tj, true, 0, 0o100644, Some(5))]);
        assert!(validate_upload_package(&lie_zip).is_err());

        let dup_zip = build_zip(&[
            ("theme.json", &tj, false, 0, 0o100644, None),
            ("Theme.json", &tj, false, 0, 0o100644, None),
        ]);
        assert!(validate_upload_package(&dup_zip).is_err());
    }
}
