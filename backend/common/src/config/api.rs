use std::{
    fs,
    net::{IpAddr, SocketAddr, SocketAddrV4},
    ops::RangeInclusive,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use url::{Host, Url};

use super::{ConfigError, Limits, WorkerToken, limits::LimitsFile, profile_c, value};

/// `api`'s `kura.toml`, validated.
#[derive(Debug, Clone)]
pub struct ApiConfig {
    /// The origin browsers use; cookies and the allowed `Origin` derive from it.
    pub public_url: PublicUrl,
    /// The address on the home network, only in Profile C.
    pub lan_url: Option<PublicUrl>,
    /// Public HTTP address, IPv4 only.
    pub listen: SocketAddrV4,
    /// Every proxy on the path to `api`, whose `X-Forwarded-*` headers are trusted.
    pub trusted_proxies: Vec<IpAddr>,
    /// Root of the `/data` layout.
    pub data_dir: PathBuf,
    /// The SPA build `api` serves.
    pub web_dir: PathBuf,
    /// `max_upload_size`, `min_free_space` and `max_image_pixels`.
    pub upload_limits: UploadLimits,
    /// The `[limits]` table.
    pub limits: Limits,
    /// Days an asset stays in the trash before the daily purge deletes it.
    pub trash_retention_days: u32,
    /// The `[workers]` table.
    pub workers: ApiWorkers,
}

/// An `http` or `https` origin (`https://photos.example.com`): scheme, host
/// and port only, serialized as browsers send it in `Origin`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicUrl {
    origin: String,
    host: Host,
    https: bool,
}

impl PublicUrl {
    /// Checks an `http` or `https` origin, as `public_url` in `kura.toml`.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Invalid`] naming `public_url`.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        origin("public_url", text)
    }

    /// The origin, with no trailing slash and the host in ASCII
    /// (`https://photos.example.com`, `http://localhost:8080`).
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.origin
    }

    /// Whether it is served over HTTPS, which decides the cookie settings.
    #[must_use]
    pub fn is_https(&self) -> bool {
        self.https
    }

    /// Whether an instance at this address runs as Profile C: plain HTTP on a
    /// network, so not on loopback.
    #[must_use]
    pub fn is_profile_c(&self) -> bool {
        let loopback = match &self.host {
            Host::Domain(name) => name == "localhost" || name.ends_with(".localhost"),
            Host::Ipv4(ip) => ip.is_loopback(),
            Host::Ipv6(ip) => ip.is_loopback(),
        };
        !self.https && !loopback
    }

    /// Whether a request's `Host` header names this `http://` address: the
    /// same host, in any case, and port, where `:80` equals none.
    #[must_use]
    pub fn matches_host(&self, header: &str) -> bool {
        // An origin never writes the default port.
        let own = self.origin.trim_start_matches("http://");
        let header = if own.contains(':') {
            header
        } else {
            header.strip_suffix(":80").unwrap_or(header)
        };
        header.eq_ignore_ascii_case(own)
    }

    pub(super) fn host(&self) -> &Host {
        &self.host
    }
}

/// What bounds an upload and the room it leaves on the data disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadLimits {
    /// Largest upload, in bytes.
    pub max_upload_size: u64,
    /// Free bytes an upload must leave on the data disk.
    pub min_free_space: u64,
    /// Most pixels an image or a video frame may decode to.
    pub max_image_pixels: u64,
}

/// Measured on the reference hardware (design/configuration.md).
impl Default for UploadLimits {
    fn default() -> Self {
        Self {
            max_upload_size: 10 << 30,
            min_free_space: 2 << 30,
            max_image_pixels: 200_000_000,
        }
    }
}

const MAX_UPLOAD_SIZE: RangeInclusive<u64> = (1 << 20)..=(1 << 40);
const MIN_FREE_SPACE: RangeInclusive<u64> = 0..=(1 << 40);
const MAX_IMAGE_PIXELS: RangeInclusive<u32> = 1_000_000..=1_000_000_000;

/// `trash_retention_days` when `kura.toml` leaves it out (design/configuration.md).
pub const DEFAULT_TRASH_RETENTION_DAYS: u32 = 30;
const TRASH_RETENTION_DAYS: RangeInclusive<u32> = 1..=3650;

/// The worker API side of `api`'s configuration.
#[derive(Debug, Clone)]
pub struct ApiWorkers {
    /// Unix socket the worker API listens on.
    pub socket: PathBuf,
    /// The token `codec` must present, read from `[workers.codec] token_file`.
    pub codec_token: WorkerToken,
}

const DEFAULT_LISTEN: SocketAddrV4 = SocketAddrV4::new(std::net::Ipv4Addr::UNSPECIFIED, 8080);
const DEFAULT_WEB_DIR: &str = "/usr/share/kura/web";
pub(super) const DEFAULT_DATA_DIR: &str = "/data";
pub(super) const DEFAULT_WORKER_SOCKET: &str = "/run/kura/workers.sock";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApiFile {
    public_url: String,
    lan_url: Option<String>,
    listen: Option<String>,
    trusted_proxies: Option<Vec<String>>,
    data_dir: Option<PathBuf>,
    web_dir: Option<PathBuf>,
    max_upload_size: Option<String>,
    min_free_space: Option<String>,
    max_image_pixels: Option<u32>,
    trash_retention_days: Option<u32>,
    #[serde(default)]
    limits: LimitsFile,
    workers: WorkersFile,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkersFile {
    socket: Option<PathBuf>,
    codec: CodecWorkerFile,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CodecWorkerFile {
    token_file: PathBuf,
}

impl ApiConfig {
    /// Reads and validates `api`'s `kura.toml`, including the worker token files
    /// it points to.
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
        let file: ApiFile = toml::from_str(text)?;

        let data_dir = file.data_dir.unwrap_or_else(|| DEFAULT_DATA_DIR.into());
        value::path("data_dir", &data_dir)?;
        let web_dir = file.web_dir.unwrap_or_else(|| DEFAULT_WEB_DIR.into());
        value::path("web_dir", &web_dir)?;
        let socket = file
            .workers
            .socket
            .unwrap_or_else(|| DEFAULT_WORKER_SOCKET.into());
        value::path("workers.socket", &socket)?;
        let defaults = UploadLimits::default();
        let size = |key, text: Option<String>, default, range| {
            text.map_or(Ok(default), |text| value::size(key, &text, range))
        };
        let upload_limits = UploadLimits {
            max_upload_size: size(
                "max_upload_size",
                file.max_upload_size,
                defaults.max_upload_size,
                &MAX_UPLOAD_SIZE,
            )?,
            min_free_space: size(
                "min_free_space",
                file.min_free_space,
                defaults.min_free_space,
                &MIN_FREE_SPACE,
            )?,
            max_image_pixels: file.max_image_pixels.map_or(
                Ok(defaults.max_image_pixels),
                |pixels| {
                    value::in_range("max_image_pixels", pixels, &MAX_IMAGE_PIXELS).map(u64::from)
                },
            )?,
        };

        let public_url = PublicUrl::parse(&file.public_url)?;
        let lan_url = file
            .lan_url
            .map(|text| origin("lan_url", &text))
            .transpose()?;
        let trusted_proxies = trusted_proxies(file.trusted_proxies.as_deref().unwrap_or_default())?;
        profile_c::check(&public_url, lan_url.as_ref(), &trusted_proxies)?;

        Ok(Self {
            public_url,
            lan_url,
            listen: file.listen.as_deref().map_or(Ok(DEFAULT_LISTEN), listen)?,
            trusted_proxies,
            data_dir,
            web_dir,
            upload_limits,
            limits: file.limits.validate()?,
            trash_retention_days: file
                .trash_retention_days
                .map_or(Ok(DEFAULT_TRASH_RETENTION_DAYS), |days| {
                    value::in_range("trash_retention_days", days, &TRASH_RETENTION_DAYS)
                })?,
            workers: ApiWorkers {
                socket,
                codec_token: WorkerToken::read(
                    "workers.codec.token_file",
                    &file.workers.codec.token_file,
                )?,
            },
        })
    }
}

/// An `http` or `https` origin: scheme, host and optional port, nothing else
/// (a trailing `/` is the same origin).
fn origin(key: &str, text: &str) -> Result<PublicUrl, ConfigError> {
    let invalid = |reason: &str| ConfigError::invalid(key, format!("{reason}, got {text:?}"));
    let url = Url::parse(text).map_err(|error| invalid(&format!("not a URL ({error})")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid("must start with http:// or https://"));
    }
    let origin_only = url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none();
    let host = url.host().filter(|_| origin_only).ok_or_else(|| {
        invalid("must be only a scheme, a host and an optional port (https://photos.example.com)")
    })?;
    Ok(PublicUrl {
        origin: url.origin().ascii_serialization(),
        host: host.to_owned(),
        https: url.scheme() == "https",
    })
}

fn listen(text: &str) -> Result<SocketAddrV4, ConfigError> {
    match text.parse::<SocketAddr>() {
        Ok(SocketAddr::V4(address)) => Ok(address),
        Ok(SocketAddr::V6(_)) => Err(ConfigError::invalid(
            "listen",
            format!("must be an IPv4 address: Kura does not serve over IPv6, got {text:?}"),
        )),
        Err(_) => Err(ConfigError::invalid(
            "listen",
            format!("must be an IPv4 address and port (0.0.0.0:8080), got {text:?}"),
        )),
    }
}

fn trusted_proxies(texts: &[String]) -> Result<Vec<IpAddr>, ConfigError> {
    texts
        .iter()
        .enumerate()
        .map(|(index, text)| {
            text.parse().map_err(|_| {
                ConfigError::invalid(
                    format!("trusted_proxies[{index}]"),
                    format!("must be an IP address, got {text:?}"),
                )
            })
        })
        .collect()
}
