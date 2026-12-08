use futures_util::future::BoxFuture;
use std::collections::HashMap;
use std::sync::Mutex;
use thiserror::Error;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Area {
    Storage,
    Secrets,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DataError {
    #[error("plugin data access denied")]
    Denied,
    #[error("plugin data limit exceeded")]
    Limit,
    #[error("{0}")]
    Other(String),
}

/// Backends enforce the 64-key and 256 KiB quotas atomically per plugin and area.
pub trait PluginData: Send + Sync {
    fn get<'a>(
        &'a self,
        plugin_id: &'a str,
        area: Area,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, DataError>>;

    fn set<'a>(
        &'a self,
        plugin_id: &'a str,
        area: Area,
        key: &'a str,
        value: &'a str,
    ) -> BoxFuture<'a, Result<(), DataError>>;

    fn remove<'a>(
        &'a self,
        plugin_id: &'a str,
        area: Area,
        key: &'a str,
    ) -> BoxFuture<'a, Result<(), DataError>>;

    fn store_cookies<'a>(
        &'a self,
        _plugin_id: &'a str,
        _cookies: &'a [u8],
    ) -> BoxFuture<'a, Result<(), DataError>> {
        Box::pin(async { Ok(()) })
    }
}

type Values = HashMap<String, String>;

#[derive(Default)]
pub struct MemoryData {
    areas: Mutex<HashMap<(String, Area), Values>>,
}

pub fn check_key(key: &str) -> Result<(), DataError> {
    if key.is_empty() || key.len() > 128 || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(DataError::Limit);
    }
    Ok(())
}

pub fn check_value(value: &str) -> Result<(), DataError> {
    if value.len() > 16 * 1024 {
        return Err(DataError::Limit);
    }
    Ok(())
}

impl PluginData for MemoryData {
    fn get<'a>(
        &'a self,
        plugin_id: &'a str,
        area: Area,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, DataError>> {
        Box::pin(async move {
            check_key(key)?;
            let areas = self.areas.lock().map_err(storage_lock_error)?;
            Ok(areas
                .get(&(plugin_id.into(), area))
                .and_then(|values| values.get(key))
                .cloned())
        })
    }

    fn set<'a>(
        &'a self,
        plugin_id: &'a str,
        area: Area,
        key: &'a str,
        value: &'a str,
    ) -> BoxFuture<'a, Result<(), DataError>> {
        Box::pin(async move {
            check_key(key)?;
            check_value(value)?;
            let mut areas = self.areas.lock().map_err(storage_lock_error)?;
            let values = areas.entry((plugin_id.into(), area)).or_default();
            if !values.contains_key(key) && values.len() >= 64 {
                return Err(DataError::Limit);
            }
            let others = values
                .iter()
                .filter(|(name, _)| *name != key)
                .map(|(name, value)| name.len() + value.len())
                .sum::<usize>();
            if others + key.len() + value.len() > 256 * 1024 {
                return Err(DataError::Limit);
            }
            values.insert(key.into(), value.into());
            Ok(())
        })
    }

    fn remove<'a>(
        &'a self,
        plugin_id: &'a str,
        area: Area,
        key: &'a str,
    ) -> BoxFuture<'a, Result<(), DataError>> {
        Box::pin(async move {
            check_key(key)?;
            let mut areas = self.areas.lock().map_err(storage_lock_error)?;
            let scope = (plugin_id.into(), area);
            if let Some(values) = areas.get_mut(&scope) {
                values.remove(key);
                if values.is_empty() {
                    areas.remove(&scope);
                }
            }
            Ok(())
        })
    }
}

fn storage_lock_error<T>(_: std::sync::PoisonError<T>) -> DataError {
    DataError::Other("memory data lock poisoned".into())
}
