use std::io;
use std::path::{Path, PathBuf};

use komga_plugin::manifest::{Version, Wasm, valid_id};
use tempfile::TempDir;
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
};

use super::PluginError;

const WASM_FILE: &str = "plugin.wasm";
const COMPILED: &str = "compiled";

pub(super) struct Files {
    root: PathBuf,
}

pub(super) struct Swap {
    live: PathBuf,
    backup: Option<PathBuf>,
}

impl Files {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join("plugins"),
        }
    }

    pub fn compiled(&self) -> PathBuf {
        self.root.join(COMPILED)
    }

    pub async fn stage(&self, bytes: &[u8]) -> Result<TempDir, PluginError> {
        if !directory(&self.root).await? {
            if let Some(parent) = self.root.parent() {
                fs::create_dir_all(parent).await.map_err(io_error)?;
            }
            create_directory(&self.root).await?;
            directory(&self.root).await?;
        }
        directory(&self.compiled()).await?;
        let staged = tempfile::Builder::new()
            .prefix(".tmp-")
            .tempdir_in(&self.root)
            .map_err(io_error)?;
        let mut file = fs::File::create(Self::stage_wasm(&staged))
            .await
            .map_err(io_error)?;
        file.write_all(bytes).await.map_err(io_error)?;
        file.sync_all().await.map_err(io_error)?;
        Ok(staged)
    }

    pub fn stage_wasm(staged: &TempDir) -> PathBuf {
        staged.path().join(WASM_FILE)
    }

    pub async fn check_id_path(&self, id: &str) -> Result<(), PluginError> {
        if directory(&self.root).await? {
            directory(&self.plugin_dir(id)?).await?;
        }
        Ok(())
    }

    pub async fn wasm_path(
        &self,
        id: &str,
        version: Version,
    ) -> Result<Option<PathBuf>, PluginError> {
        if !directory(&self.root).await? {
            return Ok(None);
        }
        let plugin = self.plugin_dir(id)?;
        if !directory(&plugin).await? {
            return Ok(None);
        }
        let revision = plugin.join(version.to_string());
        checked_wasm(&revision).await
    }

    pub async fn publish(
        &self,
        staged: &TempDir,
        id: &str,
        version: Version,
    ) -> Result<Swap, PluginError> {
        let plugin = self.plugin_dir(id)?;
        if !directory(&plugin).await? {
            create_directory(&plugin).await?;
        }
        let live = plugin.join(version.to_string());
        let backup = plugin.join(format!(".bak-{version}"));
        if metadata(&backup).await?.is_some() {
            return Err(unsafe_path());
        }
        let backup = if directory(&live).await? {
            checked_wasm(&live).await?;
            fs::rename(&live, &backup).await.map_err(io_error)?;
            Some(backup)
        } else {
            None
        };
        if let Err(error) = fs::rename(staged.path(), &live).await {
            if let Some(backup) = &backup
                && fs::rename(backup, &live).await.is_err()
            {
                tracing::warn!("plugin file rollback needs startup recovery");
            }
            return Err(io_error(error));
        }
        Ok(Swap { live, backup })
    }

    pub async fn remove(&self, id: &str) -> Result<Option<Swap>, PluginError> {
        if !directory(&self.root).await? {
            return Ok(None);
        }
        let live = self.plugin_dir(id)?;
        if !directory(&live).await? {
            return Ok(None);
        }
        let backup = self.root.join(format!(".rm-{id}"));
        if metadata(&backup).await?.is_some() {
            return Err(unsafe_path());
        }
        fs::rename(&live, &backup).await.map_err(io_error)?;
        Ok(Some(Swap {
            live,
            backup: Some(backup),
        }))
    }

    pub async fn recover(
        &self,
        id: &str,
        version: Version,
        wasm: &Wasm,
    ) -> Result<bool, PluginError> {
        if !directory(&self.root).await? {
            return Ok(false);
        }
        let plugin = self.plugin_dir(id)?;
        let trash = self.root.join(format!(".rm-{id}"));
        if !directory(&plugin).await? {
            if !directory(&trash).await? {
                return Ok(false);
            }
            fs::rename(trash, &plugin).await.map_err(io_error)?;
        }

        let live = plugin.join(version.to_string());
        let backup = plugin.join(format!(".bak-{version}"));
        if directory(&backup).await? {
            if !matches_wasm(&live, wasm).await? && matches_wasm(&backup, wasm).await? {
                remove_dir(&live).await?;
                fs::rename(backup, &live).await.map_err(io_error)?;
            } else if !matches_wasm(&live, wasm).await? {
                return Ok(false);
            }
        }
        self.prune_revisions(&plugin, version).await?;
        Ok(checked_wasm(&live).await?.is_some())
    }

    pub async fn cleanup(
        &self,
        installed: &std::collections::HashSet<&str>,
    ) -> Result<(), PluginError> {
        if !directory(&self.root).await? {
            return Ok(());
        }
        let mut entries = fs::read_dir(&self.root).await.map_err(io_error)?;
        while let Some(entry) = entries.next_entry().await.map_err(io_error)? {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let orphan = valid_id(name) && name != COMPILED && !installed.contains(name);
            let trash = name
                .strip_prefix(".rm-")
                .is_some_and(|id| !installed.contains(id));
            if (name.starts_with(".tmp-") || orphan || trash)
                && entry.file_type().await.map_err(io_error)?.is_dir()
            {
                remove_dir(&entry.path()).await?;
            }
        }
        Ok(())
    }

    pub async fn prune_old(&self, id: &str, version: Version) -> Result<(), PluginError> {
        self.prune_revisions(&self.plugin_dir(id)?, version).await
    }

    async fn prune_revisions(&self, plugin: &Path, version: Version) -> Result<(), PluginError> {
        let mut entries = fs::read_dir(plugin).await.map_err(io_error)?;
        let keep = version.to_string();
        while let Some(entry) = entries.next_entry().await.map_err(io_error)? {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let revision = name.strip_prefix(".bak-").unwrap_or(name);
            if name != keep
                && Version::parse(revision).is_some()
                && entry.file_type().await.map_err(io_error)?.is_dir()
            {
                remove_dir(&entry.path()).await?;
            }
        }
        Ok(())
    }

    pub async fn bytes(&self) -> Result<u64, PluginError> {
        let mut total = 0;
        let mut paths = vec![self.root.clone()];
        while let Some(path) = paths.pop() {
            if !directory(&path).await? {
                continue;
            }
            let mut listing = fs::read_dir(path).await.map_err(io_error)?;
            while let Some(entry) = listing.next_entry().await.map_err(io_error)? {
                let kind = entry.file_type().await.map_err(io_error)?;
                if kind.is_dir() {
                    paths.push(entry.path());
                } else if kind.is_file() {
                    total += entry.metadata().await.map_err(io_error)?.len();
                }
            }
        }
        Ok(total)
    }

    fn plugin_dir(&self, id: &str) -> Result<PathBuf, PluginError> {
        if !valid_id(id) || id == COMPILED {
            return Err(PluginError::bad(
                "plugin-id",
                "Plugin id is invalid or reserved",
            ));
        }
        Ok(self.root.join(id))
    }
}

impl Swap {
    pub async fn rollback(self) {
        let result = async {
            remove_dir(&self.live).await?;
            if let Some(backup) = self.backup {
                fs::rename(backup, self.live).await.map_err(io_error)?;
            }
            Ok::<_, PluginError>(())
        }
        .await;
        if result.is_err() {
            tracing::warn!("plugin file rollback needs startup recovery");
        }
    }

    pub async fn finalize(self) {
        if let Some(backup) = self.backup
            && remove_dir(&backup).await.is_err()
        {
            tracing::warn!("plugin backup could not be removed");
        }
    }
}

async fn matches_wasm(revision: &Path, expected: &Wasm) -> Result<bool, PluginError> {
    let Some(path) = checked_wasm(revision).await? else {
        return Ok(false);
    };
    let mut bytes = Vec::new();
    fs::File::open(path)
        .await
        .map_err(io_error)?
        .take(expected.size + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(io_error)?;
    Ok(expected.verify(&bytes).is_ok())
}

async fn checked_wasm(revision: &Path) -> Result<Option<PathBuf>, PluginError> {
    if !directory(revision).await? {
        return Ok(None);
    }
    let path = revision.join(WASM_FILE);
    match metadata(&path).await? {
        Some(meta) if meta.is_file() => Ok(Some(path)),
        Some(_) => Err(unsafe_path()),
        None => Ok(None),
    }
}

async fn remove_dir(path: &Path) -> Result<(), PluginError> {
    if directory(path).await? {
        fs::remove_dir_all(path).await.map_err(io_error)?;
    }
    Ok(())
}

async fn directory(path: &Path) -> Result<bool, PluginError> {
    let Some(meta) = metadata(path).await? else {
        return Ok(false);
    };
    if !meta.is_dir() {
        return Err(unsafe_path());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o022 != 0 {
            return Err(unsafe_path());
        }
    }
    Ok(true)
}

async fn create_directory(path: &Path) -> Result<(), PluginError> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(path).await.map_err(io_error)
}

async fn metadata(path: &Path) -> Result<Option<std::fs::Metadata>, PluginError> {
    match fs::symlink_metadata(path).await {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(error)),
    }
}

fn unsafe_path() -> PluginError {
    PluginError::conflict(
        "unsafe-plugin-path",
        "Plugin path is not a regular file or directory",
    )
}

fn io_error(_: io::Error) -> PluginError {
    PluginError::internal()
}
