use anyhow::Context;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const FORMAT_VERSION: u8 = 0x01;

pub(crate) struct NovelCrypto {
    key_path: PathBuf,
    rng: SystemRandom,
    cached_key: Mutex<Option<[u8; KEY_LEN]>>,
}

impl NovelCrypto {
    pub(crate) fn new(key_path: PathBuf) -> Self {
        Self {
            key_path,
            rng: SystemRandom::new(),
            cached_key: Mutex::new(None),
        }
    }

    fn load_or_init_key(&self) -> anyhow::Result<[u8; KEY_LEN]> {
        let mut guard = self.cached_key.lock().unwrap();
        if let Some(key) = *guard {
            return Ok(key);
        }
        let key = if self.key_path.exists() {
            let bytes = std::fs::read(&self.key_path).with_context(|| {
                format!("failed to read novel key file {}", self.key_path.display())
            })?;
            anyhow::ensure!(
                bytes.len() == KEY_LEN,
                "invalid novel key length (expected {KEY_LEN} bytes)"
            );
            let mut arr = [0u8; KEY_LEN];
            arr.copy_from_slice(&bytes);
            arr
        } else {
            if let Some(parent) = self.key_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut arr = [0u8; KEY_LEN];
            self.rng
                .fill(&mut arr)
                .map_err(|_| anyhow::anyhow!("rng failure generating novel key"))?;
            write_secret_file(&self.key_path, &arr)?;
            arr
        };
        *guard = Some(key);
        Ok(key)
    }

    pub(crate) fn encrypt(&self, plaintext: &[u8]) -> anyhow::Result<Vec<u8>> {
        let key_bytes = self.load_or_init_key()?;
        let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes)
            .map_err(|_| anyhow::anyhow!("invalid AES-256-GCM key"))?;
        let key = LessSafeKey::new(unbound);

        let mut nonce_bytes = [0u8; NONCE_LEN];
        self.rng
            .fill(&mut nonce_bytes)
            .map_err(|_| anyhow::anyhow!("rng failure generating nonce"))?;
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);

        let mut in_out = plaintext.to_vec();
        key.seal_in_place_append_tag(nonce, Aad::empty(), &mut in_out)
            .map_err(|_| anyhow::anyhow!("AES-256-GCM seal failed"))?;

        let mut out = Vec::with_capacity(1 + NONCE_LEN + in_out.len());
        out.push(FORMAT_VERSION);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&in_out);
        Ok(out)
    }

    pub(crate) fn decrypt(&self, blob: &[u8]) -> anyhow::Result<Vec<u8>> {
        anyhow::ensure!(blob.len() > 1 + NONCE_LEN, "encrypted blob too short");
        anyhow::ensure!(
            blob[0] == FORMAT_VERSION,
            "unsupported encrypted blob version"
        );
        let key_bytes = self.load_or_init_key()?;
        let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes)
            .map_err(|_| anyhow::anyhow!("invalid AES-256-GCM key"))?;
        let key = LessSafeKey::new(unbound);

        let mut nonce_bytes = [0u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(&blob[1..1 + NONCE_LEN]);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);

        let mut in_out = blob[1 + NONCE_LEN..].to_vec();
        let plaintext = key
            .open_in_place(nonce, Aad::empty(), &mut in_out)
            .map_err(|_| anyhow::anyhow!("AES-256-GCM decryption failed"))?;
        Ok(plaintext.to_vec())
    }
}

fn write_secret_file(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(bytes)?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_key_file_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join("novel/secret.key");
        let crypto = NovelCrypto::new(key_path.clone());
        let secret = br#"{"user":"alice","pass":"s3cr3t!"}"#;
        let enc = crypto.encrypt(secret).unwrap();
        assert!(!String::from_utf8_lossy(&enc).contains("s3cr3t!"));

        // Re-open with a fresh instance using the persisted key file
        let crypto2 = NovelCrypto::new(key_path.clone());
        let dec = crypto2.decrypt(&enc).unwrap();
        assert_eq!(dec, secret);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
}
