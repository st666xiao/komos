use sqlx::SqliteConnection;
use std::{
    fs,
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

#[derive(sqlx::FromRow)]
pub struct CustomThumbnail {
    pub id: String,
    pub owner_kind: String,
    pub owner_id: String,
    #[sqlx(rename = "type")]
    pub thumbnail_type: String,
    pub selected: bool,
    pub media_type: String,
    pub file_size: i64,
    pub width: i64,
    pub height: i64,
    pub created_at: String,
    pub updated_at: String,
}

impl CustomThumbnail {
    pub async fn insert(&self, db: &mut SqliteConnection) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO custom_thumbnail
             (id,owner_kind,owner_id,type,selected,media_type,file_size,width,height,created_at,updated_at)
             VALUES (?,?,?,?,?,?,?,?,?,?,?)",
        )
        .bind(&self.id)
        .bind(&self.owner_kind)
        .bind(&self.owner_id)
        .bind(&self.thumbnail_type)
        .bind(self.selected)
        .bind(&self.media_type)
        .bind(self.file_size)
        .bind(self.width)
        .bind(self.height)
        .bind(&self.created_at)
        .bind(&self.updated_at)
        .execute(db)
        .await?;
        Ok(())
    }

    pub fn path(&self, data_dir: &Path) -> io::Result<PathBuf> {
        for part in [&self.owner_kind, &self.owner_id, &self.id] {
            if !matches!(Path::new(part).components().next(), Some(Component::Normal(value)) if value == part.as_str())
                || part.contains(['\\', '\0'])
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid thumbnail ID or owner",
                ));
            }
        }
        let ext = match self.media_type.as_str() {
            "image/avif" => "avif",
            "image/bmp" | "image/x-ms-bmp" => "bmp",
            "image/gif" => "gif",
            "image/heic" => "heic",
            "image/heif" => "heif",
            "image/jpeg" => "jpg",
            "image/jxl" => "jxl",
            "image/png" => "png",
            "image/qoi" => "qoi",
            "image/tiff" => "tiff",
            "image/vnd.adobe.photoshop" => "psd",
            "image/vnd.microsoft.icon" | "image/x-icon" => "ico",
            "image/webp" => "webp",
            "image/x-portable-anymap" => "pnm",
            _ => "bin",
        };
        Ok(data_dir
            .join("thumbnails")
            .join(&self.owner_kind)
            .join(&self.owner_id)
            .join(format!("{}.{ext}", self.id)))
    }

    /// Publish a complete file with no overwrite. A retry can reuse identical bytes
    /// left by an interrupted import. The caller keeps a new file after committing its row.
    pub fn write(&self, data_dir: &Path, bytes: &[u8]) -> io::Result<PendingThumbnail> {
        let path = self.path(data_dir)?;
        let parent = path.parent().expect("thumbnail has an owner directory");
        fs::create_dir_all(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        match temp.persist_noclobber(&path) {
            Ok(_) => Ok(PendingThumbnail(Some(path))),
            Err(error)
                if error.error.kind() == io::ErrorKind::AlreadyExists
                    && fs::read(&path)? == bytes =>
            {
                Ok(PendingThumbnail(None))
            }
            Err(error) => Err(error.error),
        }
    }
}

pub struct PendingThumbnail(Option<PathBuf>);

impl PendingThumbnail {
    pub fn keep(mut self) {
        self.0.take();
    }
}

impl Drop for PendingThumbnail {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}
