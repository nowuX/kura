//! `kura.toml` loading: each binary reads its own file once, at start, and
//! refuses to start on an unknown key or an invalid value, naming the key.

mod api;
mod codec;
mod error;
mod limits;
mod value;
mod worker_token;

pub use api::{ApiConfig, ApiWorkers, DEFAULT_TRASH_RETENTION_DAYS, PublicUrl, UploadLimits};
pub use codec::CodecConfig;
pub use error::ConfigError;
pub use limits::Limits;
pub use worker_token::WorkerToken;

/// Where `kura.toml` is read from unless `--config` says otherwise.
pub const DEFAULT_PATH: &str = "/etc/kura/kura.toml";
