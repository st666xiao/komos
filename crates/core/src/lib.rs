pub mod config;
pub mod error;
pub mod events;
pub mod han;
pub mod model;
pub mod natural;
pub mod net_guard;
pub mod resources;
pub mod tsid;
mod worker;

pub use worker::{
    BackgroundLane, BackgroundWorkGuard, HeavyWorkGate, MemoryPressureGate, RssReader,
    parse_proc_statm_rss_bytes, read_proc_statm_rss_bytes_from, read_self_rss_bytes,
};

pub use config::{
    AppConfig, ArtConfig, ArtWindow, AuthConfig, BackupConfig, DatabaseConfig, LogConfig,
    ServerConfig, StorageConfig,
};
pub use error::{AppError, AppResult};
pub use model::{AuthUser, Role, UserSummary};
pub use natural::nfkc;
pub use resources::{
    DerivedResources, MemoryTargetSource, ResolvedResources, ResourceProfile, ResourcesConfig,
    SystemMemoryProbe, derive_resources,
};
pub use tsid::{CUSTOM_EPOCH_MS, TSID_ALPHABET, TSID_LEN, TsidGenerator};
