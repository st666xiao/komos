use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::format::{
    MAX_THEME_JSON_BYTES, SemVer, ThemePack, is_builtin_theme_id, is_valid_theme_id,
    sanitize_actual, validate_theme_json_bytes,
};

#[derive(Clone, Debug)]
pub struct InstalledAvailable {
    pub theme: ThemePack,
    pub version_parsed: SemVer,
    pub light_hash: Option<String>,
    pub dark_hash: Option<String>,
    pub size_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct InstalledUnavailable {
    pub id: String,
    pub name_hint: Option<String>,
    pub version_hint: Option<String>,
    pub reason: String,
}

#[derive(Clone, Debug)]
pub enum InstalledTheme {
    Available(Box<InstalledAvailable>),
    Unavailable(InstalledUnavailable),
}

impl InstalledTheme {
    pub fn id(&self) -> &str {
        match self {
            Self::Available(a) => &a.theme.id,
            Self::Unavailable(u) => &u.id,
        }
    }

    pub fn version_str(&self) -> Option<&str> {
        match self {
            Self::Available(a) => Some(&a.theme.version),
            Self::Unavailable(u) => u.version_hint.as_deref(),
        }
    }

    pub fn version_parsed(&self) -> Option<SemVer> {
        match self {
            Self::Available(a) => Some(a.version_parsed),
            Self::Unavailable(u) => u.version_hint.as_deref().and_then(SemVer::parse),
        }
    }
}

#[derive(Clone, Debug)]
pub struct StoredBackground {
    pub hash: String,
    pub size_bytes: usize,
}

pub fn themes_root(data_dir: &Path) -> PathBuf {
    data_dir.join("themes")
}

pub fn user_bg_dir(data_dir: &Path, user_id: &str) -> PathBuf {
    data_dir.join("appearance").join("users").join(user_id)
}

pub fn site_bg_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("appearance").join("site")
}

pub fn is_safe_user_id(user_id: &str) -> bool {
    !user_id.is_empty()
        && !user_id.starts_with('.')
        && !user_id.contains('/')
        && !user_id.contains('\\')
        && !user_id.contains('\0')
        && !user_id.contains("..")
        && !user_id.chars().any(char::is_control)
}

pub fn sha256_hex32(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(&digest[..16])
}

pub fn ensure_no_symlink_in_chain(root: &Path, target: &Path) -> io::Result<()> {
    let mut current = root.to_path_buf();
    if let Ok(meta) = fs::symlink_metadata(&current)
        && meta.file_type().is_symlink()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "symlink directory is not allowed",
        ));
    }
    let rel = target
        .strip_prefix(root)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path escapes root directory"))?;
    for comp in rel.components() {
        current.push(comp);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "symlink path is not allowed",
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn ensure_dir_no_symlink(root: &Path, dir: &Path) -> io::Result<()> {
    ensure_no_symlink_in_chain(root, dir)?;
    fs::create_dir_all(dir)?;
    ensure_no_symlink_in_chain(root, dir)
}

fn random_suffix() -> String {
    let n: u64 = rand::random();
    format!("{n:016x}")
}

fn is_valid_hex32(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn verify_regular_non_symlink(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected regular non-symlink file",
        ));
    }
    Ok(meta)
}

fn extract_hints(raw_json: &[u8]) -> (Option<String>, Option<String>) {
    let Ok(val) = serde_json::from_slice::<Value>(raw_json) else {
        return (None, None);
    };
    let name_hint = val
        .get("name")
        .and_then(Value::as_str)
        .map(sanitize_actual)
        .filter(|s| !s.is_empty());
    let version_hint = val
        .get("version")
        .and_then(Value::as_str)
        .map(sanitize_actual)
        .filter(|s| !s.is_empty());
    (name_hint, version_hint)
}

fn resolve_theme_asset_hash(
    pack_dir: &Path,
    rel_bg: Option<&str>,
) -> Result<Option<String>, String> {
    let Some(rel) = rel_bg else {
        return Ok(None);
    };
    let Some(file_name) = rel.strip_prefix("assets/") else {
        return Err("背景图路径不合法".to_owned());
    };
    if file_name.contains('/') || file_name.contains('\\') || file_name.contains("..") {
        return Err("背景图路径不合法".to_owned());
    }
    let asset_path = pack_dir.join("assets").join(file_name);
    ensure_no_symlink_in_chain(pack_dir, &asset_path)
        .map_err(|_| "主题背景图不允许符号链接".to_owned())?;
    verify_regular_non_symlink(&asset_path).map_err(|_| format!("缺少背景图文件 {rel}"))?;

    if let Some(stem) = file_name.strip_suffix(".webp")
        && is_valid_hex32(stem)
    {
        return Ok(Some(stem.to_owned()));
    }
    let bytes = fs::read(&asset_path).map_err(|_| format!("无法读取背景图文件 {rel}"))?;
    Ok(Some(sha256_hex32(&bytes)))
}

pub fn load_installed_pack(data_dir: &Path, id: &str) -> Option<InstalledTheme> {
    if !is_valid_theme_id(id) || is_builtin_theme_id(id) {
        return None;
    }
    let root = themes_root(data_dir);
    let pack_dir = root.join(id);
    let Ok(dir_meta) = fs::symlink_metadata(&pack_dir) else {
        return None;
    };
    if dir_meta.file_type().is_symlink() {
        return Some(InstalledTheme::Unavailable(InstalledUnavailable {
            id: id.to_owned(),
            name_hint: None,
            version_hint: None,
            reason: "主题目录不允许是符号链接".to_owned(),
        }));
    }
    if !dir_meta.is_dir() {
        return None;
    }

    let json_path = pack_dir.join("theme.json");
    if ensure_no_symlink_in_chain(&pack_dir, &json_path).is_err() {
        return Some(InstalledTheme::Unavailable(InstalledUnavailable {
            id: id.to_owned(),
            name_hint: None,
            version_hint: None,
            reason: "theme.json 不允许是符号链接".to_owned(),
        }));
    }
    let json_meta = match verify_regular_non_symlink(&json_path) {
        Ok(m) => m,
        Err(_) => {
            return Some(InstalledTheme::Unavailable(InstalledUnavailable {
                id: id.to_owned(),
                name_hint: None,
                version_hint: None,
                reason: "缺少 theme.json".to_owned(),
            }));
        }
    };
    if json_meta.len() > MAX_THEME_JSON_BYTES as u64 {
        return Some(InstalledTheme::Unavailable(InstalledUnavailable {
            id: id.to_owned(),
            name_hint: None,
            version_hint: None,
            reason: "theme.json 超过 64 KiB 上限".to_owned(),
        }));
    }

    let raw_json = match fs::read(&json_path) {
        Ok(b) => b,
        Err(_) => {
            return Some(InstalledTheme::Unavailable(InstalledUnavailable {
                id: id.to_owned(),
                name_hint: None,
                version_hint: None,
                reason: "无法读取 theme.json".to_owned(),
            }));
        }
    };
    let (name_hint, version_hint) = extract_hints(&raw_json);

    let (theme, version_parsed, _) = match validate_theme_json_bytes(&raw_json) {
        Ok(v) => v,
        Err(err) => {
            let reason = err
                .issues
                .first()
                .map(|i| format!("{}: {} ({})", i.path, i.expected, i.actual))
                .unwrap_or(err.message);
            return Some(InstalledTheme::Unavailable(InstalledUnavailable {
                id: id.to_owned(),
                name_hint,
                version_hint,
                reason,
            }));
        }
    };

    if theme.id != id {
        return Some(InstalledTheme::Unavailable(InstalledUnavailable {
            id: id.to_owned(),
            name_hint: Some(theme.name),
            version_hint: Some(theme.version),
            reason: "theme.json 中的 id 与目录名不一致".to_owned(),
        }));
    }

    let light_hash = match resolve_theme_asset_hash(&pack_dir, theme.light.background.as_deref()) {
        Ok(h) => h,
        Err(reason) => {
            return Some(InstalledTheme::Unavailable(InstalledUnavailable {
                id: id.to_owned(),
                name_hint: Some(theme.name),
                version_hint: Some(theme.version),
                reason,
            }));
        }
    };
    let dark_hash = match resolve_theme_asset_hash(&pack_dir, theme.dark.background.as_deref()) {
        Ok(h) => h,
        Err(reason) => {
            return Some(InstalledTheme::Unavailable(InstalledUnavailable {
                id: id.to_owned(),
                name_hint: Some(theme.name),
                version_hint: Some(theme.version),
                reason,
            }));
        }
    };

    let mut size_bytes = json_meta.len();
    let mut asset_paths = std::collections::BTreeSet::new();
    if let Some(bg) = theme.light.background.as_deref() {
        asset_paths.insert(bg);
    }
    if let Some(bg) = theme.dark.background.as_deref() {
        asset_paths.insert(bg);
    }
    for rel in asset_paths {
        if let Some(file_name) = rel.strip_prefix("assets/")
            && let Ok(meta) = fs::symlink_metadata(pack_dir.join("assets").join(file_name))
        {
            size_bytes = size_bytes.saturating_add(meta.len());
        }
    }

    Some(InstalledTheme::Available(Box::new(InstalledAvailable {
        theme,
        version_parsed,
        light_hash,
        dark_hash,
        size_bytes,
    })))
}

pub fn list_installed_packs(data_dir: &Path) -> io::Result<Vec<InstalledTheme>> {
    let root = themes_root(data_dir);
    let Ok(entries) = fs::read_dir(&root) else {
        return Ok(Vec::new());
    };
    if fs::symlink_metadata(&root)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "themes root cannot be a symlink",
        ));
    }

    let mut ids = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str() else {
            continue;
        };
        if id.starts_with('.') || !is_valid_theme_id(id) || is_builtin_theme_id(id) {
            continue;
        }
        ids.push(id.to_owned());
    }
    ids.sort();

    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(pack) = load_installed_pack(data_dir, &id) {
            out.push(pack);
        }
    }
    Ok(out)
}

pub fn count_installed_packs(data_dir: &Path, exclude_id: Option<&str>) -> io::Result<usize> {
    let root = themes_root(data_dir);
    let Ok(entries) = fs::read_dir(&root) else {
        return Ok(0);
    };
    let mut count = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str() else {
            continue;
        };
        if id.starts_with('.')
            || !is_valid_theme_id(id)
            || is_builtin_theme_id(id)
            || exclude_id.is_some_and(|ex| ex == id)
        {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(entry.path())
            && (meta.is_dir() || meta.file_type().is_symlink())
        {
            count += 1;
        }
    }
    Ok(count)
}

pub fn read_theme_background(
    data_dir: &Path,
    id: &str,
    mode: &str,
) -> io::Result<Option<(String, Vec<u8>)>> {
    let Some(InstalledTheme::Available(avail)) = load_installed_pack(data_dir, id) else {
        return Ok(None);
    };
    let (rel_opt, hash_opt) = match mode {
        "light" => (avail.theme.light.background.as_deref(), avail.light_hash),
        "dark" => (avail.theme.dark.background.as_deref(), avail.dark_hash),
        _ => return Ok(None),
    };
    let (Some(rel), Some(hash)) = (rel_opt, hash_opt) else {
        return Ok(None);
    };
    let pack_dir = themes_root(data_dir).join(id);
    let asset_path = pack_dir.join(rel);
    ensure_no_symlink_in_chain(&pack_dir, &asset_path)?;
    verify_regular_non_symlink(&asset_path)?;
    let bytes = fs::read(&asset_path)?;
    Ok(Some((hash, bytes)))
}

pub fn install_pack_atomic(
    data_dir: &Path,
    theme: &ThemePack,
    encoded_assets: &BTreeMap<String, Vec<u8>>,
) -> io::Result<ThemePack> {
    install_pack_atomic_with_hook(data_dir, theme, encoded_assets, || Ok(()))
}

fn install_pack_atomic_with_hook<F>(
    data_dir: &Path,
    theme: &ThemePack,
    encoded_assets: &BTreeMap<String, Vec<u8>>,
    before_replace_rename: F,
) -> io::Result<ThemePack>
where
    F: FnOnce() -> io::Result<()>,
{
    if !is_valid_theme_id(&theme.id) || is_builtin_theme_id(&theme.id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid theme id",
        ));
    }
    let root = themes_root(data_dir);
    ensure_dir_no_symlink(data_dir, &root)?;

    let mut normalized = theme.clone();
    let suffix = random_suffix();
    let tmp_dir = root.join(format!(".tmp-{}-{suffix}", theme.id));
    fs::create_dir(&tmp_dir)?;

    let write_res: io::Result<()> = (|| {
        let mut hash_by_orig_path: BTreeMap<&str, (String, &Vec<u8>)> = BTreeMap::new();
        for (orig_path, bytes) in encoded_assets {
            let hash = sha256_hex32(bytes);
            hash_by_orig_path.insert(orig_path.as_str(), (hash, bytes));
        }

        if let Some(orig) = theme.light.background.as_deref()
            && let Some((hash, _)) = hash_by_orig_path.get(orig)
        {
            normalized.light.background = Some(format!("assets/{hash}.webp"));
        }
        if let Some(orig) = theme.dark.background.as_deref()
            && let Some((hash, _)) = hash_by_orig_path.get(orig)
        {
            normalized.dark.background = Some(format!("assets/{hash}.webp"));
        }

        if !hash_by_orig_path.is_empty() {
            let assets_dir = tmp_dir.join("assets");
            fs::create_dir(&assets_dir)?;
            let mut written_hashes = std::collections::HashSet::new();
            for (hash, bytes) in hash_by_orig_path.values() {
                if written_hashes.insert(hash.clone()) {
                    fs::write(assets_dir.join(format!("{hash}.webp")), bytes)?;
                }
            }
        }

        let json_bytes =
            serde_json::to_vec_pretty(&normalized).map_err(|e| io::Error::other(e.to_string()))?;
        if json_bytes.len() > MAX_THEME_JSON_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "normalized theme.json exceeds 64 KiB",
            ));
        }
        fs::write(tmp_dir.join("theme.json"), &json_bytes)?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(err);
    }

    let target = root.join(&theme.id);
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if meta.file_type().is_symlink() {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "existing theme path is a symlink",
            ));
        }
        let bak_dir = root.join(format!(".bak-{}-{suffix}", theme.id));
        if let Err(err) = fs::rename(&target, &bak_dir) {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(err);
        }
        let step_b = before_replace_rename().and_then(|()| fs::rename(&tmp_dir, &target));
        if let Err(err) = step_b {
            let _ = fs::rename(&bak_dir, &target);
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(err);
        }
        if let Err(err) = fs::remove_dir_all(&bak_dir) {
            tracing::warn!(theme_id = %theme.id, error = %err, "failed to remove backup theme dir");
        }
    } else if let Err(err) = fs::rename(&tmp_dir, &target) {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(err);
    }

    Ok(normalized)
}

pub fn delete_pack_atomic(data_dir: &Path, id: &str) -> io::Result<bool> {
    if !is_valid_theme_id(id) || is_builtin_theme_id(id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid theme id",
        ));
    }
    let root = themes_root(data_dir);
    let target = root.join(id);
    let meta = match fs::symlink_metadata(&target) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if meta.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to delete symlink theme entry",
        ));
    }
    let rm_dir = root.join(format!(".rm-{id}-{}", random_suffix()));
    fs::rename(&target, &rm_dir)?;
    if let Err(err) = fs::remove_dir_all(&rm_dir) {
        tracing::warn!(theme_id = %id, error = %err, "failed to remove deleted theme staging dir");
    }
    Ok(true)
}

pub fn write_single_webp(
    data_dir: &Path,
    dir: &Path,
    webp_bytes: &[u8],
) -> io::Result<StoredBackground> {
    ensure_dir_no_symlink(data_dir, dir)?;
    let hash = sha256_hex32(webp_bytes);
    let tmp_path = dir.join(format!(".tmp-{}.webp", random_suffix()));
    let final_path = dir.join(format!("{hash}.webp"));
    fs::write(&tmp_path, webp_bytes)?;
    if let Err(err) = fs::rename(&tmp_path, &final_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if name_str == format!("{hash}.webp") {
                continue;
            }
            if name_str.ends_with(".webp") || name_str.starts_with(".tmp-") {
                let _ = fs::remove_file(path);
            }
        }
    }

    Ok(StoredBackground {
        hash,
        size_bytes: webp_bytes.len(),
    })
}

fn find_single_webp_entry(data_dir: &Path, dir: &Path) -> io::Result<Option<(String, PathBuf)>> {
    if !dir.exists() {
        return Ok(None);
    }
    ensure_no_symlink_in_chain(data_dir, dir)?;
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(None);
    };
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with('.') {
            continue;
        }
        let Some(stem) = name_str.strip_suffix(".webp") else {
            continue;
        };
        let path = entry.path();
        if verify_regular_non_symlink(&path).is_ok() {
            let hash = if is_valid_hex32(stem) {
                stem.to_owned()
            } else {
                sha256_hex32(&fs::read(&path)?)
            };
            found.push((hash, path));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found.into_iter().next())
}

pub fn find_single_webp_hash(data_dir: &Path, dir: &Path) -> io::Result<Option<String>> {
    Ok(find_single_webp_entry(data_dir, dir)?.map(|(hash, _)| hash))
}

pub fn read_single_webp(data_dir: &Path, dir: &Path) -> io::Result<Option<(String, Vec<u8>)>> {
    let Some((hash, path)) = find_single_webp_entry(data_dir, dir)? else {
        return Ok(None);
    };
    let bytes = fs::read(&path)?;
    Ok(Some((hash, bytes)))
}

pub fn delete_single_webp_dir(data_dir: &Path, dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    ensure_no_symlink_in_chain(data_dir, dir)?;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if name_str.ends_with(".webp") || name_str.starts_with(".tmp-") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    let _ = fs::remove_dir(dir);
    Ok(())
}

pub(crate) async fn delete_user_background_best_effort(data_dir: &Path, user_id: &str) {
    if !is_safe_user_id(user_id) {
        tracing::warn!("skipping background cleanup for unsafe user id");
        return;
    }
    let root = data_dir.to_path_buf();
    let dir = user_bg_dir(data_dir, user_id);
    let uid = user_id.to_owned();
    let res = tokio::task::spawn_blocking(move || -> io::Result<()> {
        if !dir.exists() {
            return Ok(());
        }
        ensure_no_symlink_in_chain(&root, &dir)?;
        fs::remove_dir_all(&dir)
    })
    .await;
    match res {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            tracing::warn!(user_id = %uid, error = %err, "failed to clean user appearance background");
        }
        Err(err) => {
            tracing::warn!(user_id = %uid, error = %err, "failed to join user appearance background cleanup");
        }
    }
}

fn parse_bak_theme_id(name: &str) -> Option<&str> {
    let rest = name.strip_prefix(".bak-")?;
    let (id, suffix) = rest.rsplit_once('-')?;
    if suffix.len() == 16 && is_valid_theme_id(id) && !is_builtin_theme_id(id) {
        Some(id)
    } else {
        None
    }
}

fn cleanup_temp_files_in_dir(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(name_str) = name.to_str()
            && name_str.starts_with(".tmp-")
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

pub fn cleanup_temp_dirs(data_dir: &Path) {
    let root = themes_root(data_dir);
    if let Ok(meta) = fs::symlink_metadata(&root)
        && !meta.file_type().is_symlink()
        && let Ok(entries) = fs::read_dir(&root)
    {
        let mut backups: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            let path = entry.path();
            if name_str.starts_with(".tmp-") || name_str.starts_with(".rm-") {
                let _ = fs::remove_dir_all(&path);
            } else if let Some(id) = parse_bak_theme_id(name_str) {
                backups.push((id.to_owned(), path));
            }
        }
        for (id, bak_path) in backups {
            let target = root.join(&id);
            if !target.exists() {
                let _ = fs::rename(&bak_path, &target);
            } else {
                let _ = fs::remove_dir_all(&bak_path);
            }
        }
    }

    cleanup_temp_files_in_dir(&site_bg_dir(data_dir));
    let users_dir = data_dir.join("appearance").join("users");
    if let Ok(entries) = fs::read_dir(&users_dir) {
        for entry in entries.flatten() {
            if entry.path().is_dir() {
                cleanup_temp_files_in_dir(&entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_pack(id: &str, version: &str) -> ThemePack {
        let raw = include_str!("../../../../web/src/themes/slate.json");
        let mut v: Value = serde_json::from_str(raw).unwrap();
        v["id"] = serde_json::json!(id);
        v["name"] = serde_json::json!(format!("主题 {id}"));
        v["version"] = serde_json::json!(version);
        let bytes = serde_json::to_vec(&v).unwrap();
        validate_theme_json_bytes(&bytes).unwrap().0
    }

    #[test]
    fn atomic_install_replace_rollback_and_startup_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();

        let mut p1 = sample_pack("old-bookshop", "1.0.0");
        p1.light.background = Some("assets/day.png".into());
        let mut assets1 = BTreeMap::new();
        assets1.insert("assets/day.png".to_owned(), b"WEBP_OLD".to_vec());

        let stored1 = install_pack_atomic(data_dir, &p1, &assets1).unwrap();
        assert!(
            stored1
                .light
                .background
                .as_deref()
                .unwrap()
                .ends_with(".webp")
        );

        // Failed replacement during step B restores old pack intact
        let mut p2 = sample_pack("old-bookshop", "2.0.0");
        p2.light.background = Some("assets/new.png".into());
        let mut assets2 = BTreeMap::new();
        assets2.insert("assets/new.png".to_owned(), b"WEBP_NEW".to_vec());

        let err = install_pack_atomic_with_hook(data_dir, &p2, &assets2, || {
            Err(io::Error::other("simulated rename failure"))
        });
        assert!(err.is_err());

        let loaded = load_installed_pack(data_dir, "old-bookshop").unwrap();
        match loaded {
            InstalledTheme::Available(a) => {
                assert_eq!(a.theme.version, "1.0.0");
                let (_, bytes) = read_theme_background(data_dir, "old-bookshop", "light")
                    .unwrap()
                    .unwrap();
                assert_eq!(bytes, b"WEBP_OLD");
            }
            InstalledTheme::Unavailable(u) => panic!("unexpected unavailable: {u:?}"),
        }

        // Startup cleanup removes .tmp-/.rm- and recovers/cleans .bak-
        let root = themes_root(data_dir);
        fs::create_dir_all(root.join(".tmp-stale-1234")).unwrap();
        fs::create_dir_all(root.join(".rm-stale-1234")).unwrap();
        fs::create_dir_all(root.join(".bak-old-bookshop-0123456789abcdef")).unwrap();
        cleanup_temp_dirs(data_dir);
        assert!(!root.join(".tmp-stale-1234").exists());
        assert!(!root.join(".rm-stale-1234").exists());
        assert!(!root.join(".bak-old-bookshop-0123456789abcdef").exists());

        // Orphaned .bak- with missing target recovers target
        fs::create_dir_all(root.join(".bak-recovered-0123456789abcdef")).unwrap();
        cleanup_temp_dirs(data_dir);
        assert!(root.join("recovered").exists());
    }

    #[test]
    fn rejects_symlink_and_replaces_single_webp() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();

        let bg_dir = user_bg_dir(data_dir, "u1");
        let b1 = write_single_webp(data_dir, &bg_dir, b"first-webp").unwrap();
        let b2 = write_single_webp(data_dir, &bg_dir, b"second-webp").unwrap();
        assert_ne!(b1.hash, b2.hash);
        let files: Vec<_> = fs::read_dir(&bg_dir).unwrap().collect();
        assert_eq!(files.len(), 1);
        let (read_hash, read_bytes) = read_single_webp(data_dir, &bg_dir).unwrap().unwrap();
        assert_eq!(read_hash, b2.hash);
        assert_eq!(read_bytes, b"second-webp");

        #[cfg(unix)]
        {
            let root = themes_root(data_dir);
            fs::create_dir_all(&root).unwrap();
            let outside = dir.path().join("outside");
            fs::create_dir_all(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, root.join("evil-link")).unwrap();
            let loaded = load_installed_pack(data_dir, "evil-link").unwrap();
            assert!(matches!(loaded, InstalledTheme::Unavailable(_)));
            assert!(delete_pack_atomic(data_dir, "evil-link").is_err());
        }
    }
}
