use crate::SourceError;
use crate::crypto;
use crate::data::{self, Area, DataError, PluginData};
use crate::html::{self, Document};
use crate::manifest::{Kind, Manifest, Source};
use crate::network::{self, HttpCall};
use base64::Engine;
use hmac::{Hmac, Mac};
use ring::rand::{SecureRandom, SystemRandom};
use scraper::Html;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;
use tokio::time::Instant;
use wasmtime::ResourceLimiter;
use wasmtime::component::{Resource, ResourceTable};

wasmtime::component::bindgen!({
    path: "../../plugins/wit",
    world: "source-plugin",
    imports: { default: async | trappable },
    exports: { default: async },
    with: { "rr:source/host-html.document": crate::html::Document },
});

use rr::source::{
    host_crypto, host_encoding, host_env, host_html, host_http, host_secrets, host_storage, types,
};

pub(crate) struct State {
    manifest: Arc<Manifest>,
    http: HttpCall,
    data: Arc<dyn PluginData>,
    read_only: bool,
    table: ResourceTable,
    documents: usize,
    html_workers: Arc<Semaphore>,
    deadline: Instant,
    logs: usize,
    pub(crate) limits: Limits,
}

impl State {
    pub(crate) fn new(
        manifest: Arc<Manifest>,
        http: HttpCall,
        data: Arc<dyn PluginData>,
        html_workers: Arc<Semaphore>,
        deadline: Instant,
        memory: usize,
        read_only: bool,
    ) -> Self {
        Self {
            manifest,
            http,
            data,
            read_only,
            table: ResourceTable::new(),
            documents: 0,
            html_workers,
            deadline,
            logs: 0,
            limits: Limits {
                memory,
                tables: 100_000,
                memory_denied: false,
            },
        }
    }

    fn source(&self) -> wasmtime::Result<&Source> {
        let Kind::Source(source) = &self.manifest.kind else {
            return Err(wasmtime::Error::msg("expected a source manifest"));
        };
        Ok(source)
    }

    fn check_data(&self, area: Area, key: &str) -> Result<(), SourceError> {
        let source = self
            .source()
            .map_err(|_| SourceError::Other("expected a source manifest".into()))?;
        let allowed = match area {
            Area::Storage => source.storage,
            Area::Secrets => source.secrets,
        };
        if !allowed {
            return Err(SourceError::Denied("plugin data permission missing".into()));
        }
        data::check_key(key).map_err(data_error)
    }

    async fn get_data(&mut self, area: Area, key: &str) -> Result<Option<String>, SourceError> {
        self.check_data(area, key)?;
        let value = self
            .data
            .get(&self.manifest.id, area, key)
            .await
            .map_err(data_error)?;
        if let Some(value) = &value {
            data::check_value(value).map_err(data_error)?;
        }
        Ok(value)
    }

    async fn set_data(&mut self, area: Area, key: &str, value: &str) -> Result<(), SourceError> {
        if self.read_only {
            return Err(SourceError::Denied("plugin test cannot write data".into()));
        }
        self.check_data(area, key)?;
        data::check_value(value).map_err(data_error)?;
        self.data
            .set(&self.manifest.id, area, key, value)
            .await
            .map_err(data_error)
    }

    async fn remove_data(&mut self, area: Area, key: &str) -> Result<(), SourceError> {
        if self.read_only {
            return Err(SourceError::Denied("plugin test cannot write data".into()));
        }
        self.check_data(area, key)?;
        self.data
            .remove(&self.manifest.id, area, key)
            .await
            .map_err(data_error)
    }
}

pub(crate) struct Limits {
    memory: usize,
    tables: usize,
    pub(crate) memory_denied: bool,
}

impl ResourceLimiter for Limits {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let delta = desired.saturating_sub(current);
        if delta > self.memory || maximum.is_some_and(|maximum| desired > maximum) {
            self.memory_denied = true;
            return Err(wasmtime::Error::msg("linear memory limit exceeded"));
        }
        self.memory -= delta;
        Ok(true)
    }

    fn memory_grow_failed(&mut self, _error: wasmtime::Error) -> wasmtime::Result<()> {
        self.memory_denied = true;
        Err(wasmtime::Error::msg("linear memory growth failed"))
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let delta = desired.saturating_sub(current);
        if delta > self.tables || maximum.is_some_and(|maximum| desired > maximum) {
            return Err(wasmtime::Error::msg("table element limit exceeded"));
        }
        self.tables -= delta;
        Ok(true)
    }

    fn table_grow_failed(&mut self, _error: wasmtime::Error) -> wasmtime::Result<()> {
        Err(wasmtime::Error::msg("table growth failed"))
    }

    fn instances(&self) -> usize {
        64
    }
    fn memories(&self) -> usize {
        8
    }
    fn tables(&self) -> usize {
        64
    }
}

#[derive(Debug, thiserror::Error)]
#[error("plugin call deadline reached")]
pub(crate) struct Deadline;

type Fallible<T> = wasmtime::Result<Result<T, types::SourceError>>;

impl types::Host for State {}

impl host_http::Host for State {
    async fn fetch(&mut self, request: host_http::Request) -> Fallible<host_http::Response> {
        let Kind::Source(source) = &self.manifest.kind else {
            return Err(wasmtime::Error::msg("expected a source manifest"));
        };
        Ok(self.http.fetch(source, request).await.map_err(Into::into))
    }

    async fn fetch_text(
        &mut self,
        request: host_http::Request,
    ) -> Fallible<host_http::TextResponse> {
        Ok(self.fetch(request).await?.map(network::into_text))
    }
}

impl host_html::Host for State {}

impl host_html::HostDocument for State {
    async fn parse(&mut self, input: String) -> Fallible<Resource<Document>> {
        if input.len() > html::MAX_DOCUMENT_SIZE || self.documents >= 4 {
            return Ok(Err(types::SourceError::Limit(
                "HTML document limit exceeded".into(),
            )));
        }
        let doc = html::run(self.html_workers.clone(), move || {
            Ok(Arc::new(Mutex::new(Html::parse_document(&input))))
        })
        .await;
        let doc = match doc {
            Ok(doc) => doc,
            Err(error) => return Ok(Err(error.into())),
        };
        let resource = self.table.push(doc)?;
        self.documents += 1;
        Ok(Ok(resource))
    }

    async fn texts(&mut self, doc: Resource<Document>, css: String) -> Fallible<Vec<String>> {
        let doc = Arc::clone(self.table.get(&doc)?);
        Ok(html::select(self.html_workers.clone(), doc, move |doc| {
            html::texts(doc, &css)
        })
        .await
        .map_err(Into::into))
    }

    async fn attrs(
        &mut self,
        doc: Resource<Document>,
        css: String,
        name: String,
    ) -> Fallible<Vec<String>> {
        let doc = Arc::clone(self.table.get(&doc)?);
        Ok(html::select(self.html_workers.clone(), doc, move |doc| {
            html::attrs(doc, &css, &name)
        })
        .await
        .map_err(Into::into))
    }

    async fn rows(
        &mut self,
        doc: Resource<Document>,
        css: String,
        fields: Vec<host_html::Field>,
    ) -> Fallible<Vec<Vec<Option<String>>>> {
        let doc = Arc::clone(self.table.get(&doc)?);
        Ok(html::select(self.html_workers.clone(), doc, move |doc| {
            html::rows(doc, &css, &fields)
        })
        .await
        .map_err(Into::into))
    }

    async fn drop(&mut self, doc: Resource<Document>) -> wasmtime::Result<()> {
        self.table.delete(doc)?;
        self.documents -= 1;
        Ok(())
    }
}

impl host_crypto::Host for State {
    async fn md5(&mut self, data: Vec<u8>) -> wasmtime::Result<Vec<u8>> {
        crypto::check_input(data.len())?;
        Ok(md5::Md5::digest(data).to_vec())
    }

    async fn sha1(&mut self, data: Vec<u8>) -> wasmtime::Result<Vec<u8>> {
        crypto::check_input(data.len())?;
        Ok(sha1::Sha1::digest(data).to_vec())
    }

    async fn sha256(&mut self, data: Vec<u8>) -> wasmtime::Result<Vec<u8>> {
        crypto::check_input(data.len())?;
        Ok(Sha256::digest(data).to_vec())
    }

    async fn hmac_sha256(&mut self, key: Vec<u8>, data: Vec<u8>) -> wasmtime::Result<Vec<u8>> {
        crypto::check_input(key.len() + data.len())?;
        let mut hmac = Hmac::<Sha256>::new_from_slice(&key)
            .map_err(|_| wasmtime::Error::msg("invalid HMAC key"))?;
        hmac.update(&data);
        Ok(hmac.finalize().into_bytes().to_vec())
    }

    async fn aes_encrypt(
        &mut self,
        mode: host_crypto::BlockMode,
        key: Vec<u8>,
        iv: Vec<u8>,
        data: Vec<u8>,
    ) -> wasmtime::Result<Result<Vec<u8>, String>> {
        crypto::check_input(key.len() + iv.len() + data.len())?;
        Ok(crypto::aes(true, mode, &key, &iv, &data))
    }

    async fn aes_decrypt(
        &mut self,
        mode: host_crypto::BlockMode,
        key: Vec<u8>,
        iv: Vec<u8>,
        data: Vec<u8>,
    ) -> wasmtime::Result<Result<Vec<u8>, String>> {
        crypto::check_input(key.len() + iv.len() + data.len())?;
        Ok(crypto::aes(false, mode, &key, &iv, &data))
    }
}

impl host_encoding::Host for State {
    async fn base64_decode(&mut self, text: String) -> wasmtime::Result<Result<Vec<u8>, String>> {
        crypto::check_input(text.len())?;
        Ok(crypto::base64_decode(&text))
    }

    async fn base64_encode(&mut self, bytes: Vec<u8>) -> wasmtime::Result<String> {
        crypto::check_input(bytes.len())?;
        Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    async fn hex_decode(&mut self, text: String) -> wasmtime::Result<Result<Vec<u8>, String>> {
        crypto::check_input(text.len())?;
        Ok(hex::decode(text).map_err(|_| "invalid hexadecimal".into()))
    }

    async fn hex_encode(&mut self, bytes: Vec<u8>) -> wasmtime::Result<String> {
        crypto::check_input(bytes.len())?;
        Ok(hex::encode(bytes))
    }

    async fn decode_text(
        &mut self,
        bytes: Vec<u8>,
        charset: String,
    ) -> wasmtime::Result<Result<String, String>> {
        crypto::check_input(bytes.len() + charset.len())?;
        Ok(crypto::charset(&charset).map(|encoding| encoding.decode(&bytes).0.into_owned()))
    }

    async fn encode_text(
        &mut self,
        text: String,
        charset: String,
    ) -> wasmtime::Result<Result<Vec<u8>, String>> {
        crypto::check_input(text.len() + charset.len())?;
        Ok(crypto::charset(&charset).map(|encoding| encoding.encode(&text).0.into_owned()))
    }

    async fn url_encode(&mut self, text: String) -> wasmtime::Result<String> {
        crypto::check_input(text.len())?;
        Ok(crypto::url_encode(&text))
    }

    async fn url_decode(&mut self, text: String) -> wasmtime::Result<String> {
        crypto::check_input(text.len())?;
        crypto::url_decode(&text).map_err(wasmtime::Error::msg)
    }
}

impl host_env::Host for State {
    async fn log(&mut self, level: host_env::Level, message: String) -> wasmtime::Result<()> {
        if self.logs >= 100 {
            return Ok(());
        }
        self.logs += 1;
        let bytes = message.len();
        let plugin_id = &self.manifest.id;
        match level {
            host_env::Level::Debug => {
                tracing::debug!(target: "plugin", plugin_id, bytes, "plugin log")
            }
            host_env::Level::Info => {
                tracing::info!(target: "plugin", plugin_id, bytes, "plugin log")
            }
            host_env::Level::Warn => {
                tracing::warn!(target: "plugin", plugin_id, bytes, "plugin log")
            }
            host_env::Level::Error => {
                tracing::error!(target: "plugin", plugin_id, bytes, "plugin log")
            }
        }
        Ok(())
    }

    async fn sleep(&mut self, milliseconds: u32) -> wasmtime::Result<()> {
        let wake = Instant::now() + Duration::from_millis(milliseconds.into());
        tokio::time::sleep_until(wake.min(self.deadline)).await;
        if wake >= self.deadline {
            return Err(wasmtime::Error::new(Deadline));
        }
        Ok(())
    }

    async fn now(&mut self) -> wasmtime::Result<u64> {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Ok(elapsed.as_millis().try_into().unwrap_or(u64::MAX))
    }

    async fn random(&mut self, len: u32) -> wasmtime::Result<Vec<u8>> {
        if len > 1024 {
            return Err(wasmtime::Error::msg("random byte limit exceeded"));
        }
        let mut bytes = vec![0; len as usize];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| wasmtime::Error::msg("random generator failed"))?;
        Ok(bytes)
    }
}

macro_rules! data_host {
    ($interface:ident, $area:expr) => {
        impl $interface::Host for State {
            async fn get(&mut self, key: String) -> Fallible<Option<String>> {
                Ok(self.get_data($area, &key).await.map_err(Into::into))
            }

            async fn set(&mut self, key: String, value: String) -> Fallible<()> {
                Ok(self.set_data($area, &key, &value).await.map_err(Into::into))
            }

            async fn remove(&mut self, key: String) -> Fallible<()> {
                Ok(self.remove_data($area, &key).await.map_err(Into::into))
            }
        }
    };
}

data_host!(host_storage, Area::Storage);
data_host!(host_secrets, Area::Secrets);

fn data_error(error: DataError) -> SourceError {
    match error {
        DataError::Denied => SourceError::Denied("plugin data access denied".into()),
        DataError::Limit => SourceError::Limit("plugin data quota exceeded".into()),
        DataError::Other(_) => SourceError::Other("plugin data backend failed".into()),
    }
}

macro_rules! source_errors {
    ($($variant:ident),+) => {
        impl From<SourceError> for types::SourceError {
            fn from(error: SourceError) -> Self {
                match error {
                    $(SourceError::$variant(message) => Self::$variant(message)),+
                }
            }
        }

        impl From<types::SourceError> for SourceError {
            fn from(error: types::SourceError) -> Self {
                match error {
                    $(types::SourceError::$variant(message) => {
                        Self::$variant(message.chars().filter(|c| !c.is_control()).take(1000).collect())
                    }),+
                }
            }
        }
    }
}

source_errors!(
    Network,
    Denied,
    Parse,
    Limit,
    NotFound,
    LoginRequired,
    Other
);
