use std::{
    fs,
    ops::RangeInclusive,
    path::{Path, PathBuf},
};

use serde::Deserialize;

use super::{
    ConfigError, WorkerToken,
    api::{DEFAULT_DATA_DIR, DEFAULT_WORKER_SOCKET},
    value,
};

/// `codec`'s `kura.toml`, validated. `max_image_pixels` and the job deadline
/// come from `api` with each job, so they are not here.
#[derive(Debug, Clone)]
pub struct CodecConfig {
    /// `api`'s worker API socket.
    pub api_socket: PathBuf,
    /// The `codec` worker token, read from `token_file`.
    pub token: WorkerToken,
    /// Root of the `/data` layout (`codec` reads only `library/`).
    pub data_dir: PathBuf,
    /// Jobs run at once; never more than the 64 slots a claim may ask for.
    pub concurrency: u32,
}

const CONCURRENCY: RangeInclusive<u32> = 1..=64;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CodecFile {
    api_socket: Option<PathBuf>,
    token_file: PathBuf,
    data_dir: Option<PathBuf>,
    concurrency: Option<u32>,
}

impl CodecConfig {
    /// Reads and validates `codec`'s `kura.toml`, including its token file.
    ///
    /// # Errors
    ///
    /// Any unreadable file, malformed TOML, unknown key or invalid value; the
    /// error names the key.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        Self::parse(&text)
    }

    fn parse(text: &str) -> Result<Self, ConfigError> {
        let file: CodecFile = toml::from_str(text)?;

        let api_socket = file
            .api_socket
            .unwrap_or_else(|| DEFAULT_WORKER_SOCKET.into());
        value::path("api_socket", &api_socket)?;
        let data_dir = file.data_dir.unwrap_or_else(|| DEFAULT_DATA_DIR.into());
        value::path("data_dir", &data_dir)?;

        Ok(Self {
            api_socket,
            token: WorkerToken::read("token_file", &file.token_file)?,
            data_dir,
            concurrency: file.concurrency.map_or_else(
                || Ok(default_concurrency()),
                |v| value::in_range("concurrency", v, &CONCURRENCY),
            )?,
        })
    }
}

/// One slot per physical core, within the allowed range.
fn default_concurrency() -> u32 {
    let cores = u32::try_from(num_cpus::get_physical()).unwrap_or(u32::MAX);
    cores.clamp(*CONCURRENCY.start(), *CONCURRENCY.end())
}
