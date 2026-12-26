//! The server and the API key: `config.toml`, or the environment variables
//! that take its place (design/cli.md, "Credentials").

use std::{
    env, fmt, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    str::FromStr,
};

use serde::{Deserialize, Serialize};
use url::{Host, Url};

const URL_VARIABLE: &str = "KURA_URL";
const KEY_VARIABLE: &str = "KURA_API_KEY";
const FOLDER: &str = "kura-cli";
const FILE: &str = "config.toml";

/// Why the credentials cannot be read or changed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("not signed in: run `kura-cli login <url>`")]
    NotSignedIn,
    #[error(
        "{set} is set without {missing}: they go together, so a key never goes to another server. Set both, or neither"
    )]
    OneVariable {
        set: &'static str,
        missing: &'static str,
    },
    #[error(
        "{URL_VARIABLE} and {KEY_VARIABLE} are set, and every command uses them instead of the stored key: unset both first"
    )]
    FromEnvironment,
    #[error("{0} is not valid text")]
    NotText(&'static str),
    #[error("{URL_VARIABLE}: {0}")]
    EnvironmentUrl(ParseUrlError),
    #[error("{KEY_VARIABLE}: {0}")]
    EnvironmentKey(ParseKeyError),
    #[error("no folder for the configuration: {0} is not set")]
    NoFolder(&'static str),
    #[error("cannot {action} {}: {source}", path.display())]
    File {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    /// Never with the text of the file, which has the key.
    #[error("{} is not valid: {reason}. Fix it, or delete it and sign in again", path.display())]
    Malformed { path: PathBuf, reason: String },
}

/// The address of a server: `http` or `https`, a host and a port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub(crate) struct ServerUrl(Url);

/// Why a text is not a [`ServerUrl`]. Never repeats it: it may carry a password.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ParseUrlError {
    #[error("the address must start with https:// or http://, such as https://photos.example.com")]
    Invalid,
    #[error(
        "the address cannot carry a user name or a password: `kura-cli login` asks for them, or for a key with --key"
    )]
    Credentials,
    #[error(
        "the address must end after its host and port, such as https://photos.example.com or http://192.168.1.10:8080"
    )]
    Path,
}

impl ServerUrl {
    /// The address of `path`, which starts with `/`.
    pub(crate) fn join(&self, path: &str) -> String {
        format!("{self}{path}")
    }

    pub(crate) fn is_https(&self) -> bool {
        self.0.scheme() == "https"
    }

    /// Whether it is this same machine.
    pub(crate) fn is_loopback(&self) -> bool {
        match self.0.host() {
            Some(Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        }
    }
}

impl fmt::Display for ServerUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.origin().ascii_serialization())
    }
}

impl FromStr for ServerUrl {
    type Err = ParseUrlError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let url = Url::parse(text.trim()).map_err(|_| ParseUrlError::Invalid)?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(ParseUrlError::Invalid);
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(ParseUrlError::Credentials);
        }
        if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
            return Err(ParseUrlError::Path);
        }
        Ok(Self(url))
    }
}

impl TryFrom<String> for ServerUrl {
    type Error = ParseUrlError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<ServerUrl> for String {
    fn from(url: ServerUrl) -> Self {
        url.to_string()
    }
}

/// An API key. `Debug` never shows it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub(crate) struct ApiKey(String);

/// Why a text is not an [`ApiKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("that is not an API key: copy it whole from the web")]
pub(crate) struct ParseKeyError;

impl ApiKey {
    /// The key itself, to send or store it.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

impl FromStr for ApiKey {
    type Err = ParseKeyError;

    /// Takes any text that fits in a header; the server knows its own keys.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(ParseKeyError);
        }
        Ok(Self(text.to_owned()))
    }
}

impl TryFrom<String> for ApiKey {
    type Error = ParseKeyError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<ApiKey> for String {
    fn from(key: ApiKey) -> Self {
        key.0
    }
}

/// Where a key comes from, which decides what to do when a server refuses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeySource {
    File,
    Environment,
    /// Created or pasted in this run.
    Login,
}

/// A key and the only server it is sent to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Credentials {
    pub(crate) url: ServerUrl,
    pub(crate) key: ApiKey,
}

impl Credentials {
    /// The ones every command but `login` and `logout` uses: the environment's,
    /// or else the stored ones.
    pub(crate) fn in_use() -> Result<(Self, KeySource), Error> {
        if let Some(credentials) =
            from_environment(variable(URL_VARIABLE)?, variable(KEY_VARIABLE)?)?
        {
            return Ok((credentials, KeySource::Environment));
        }
        let stored = Store::open()?.load()?.ok_or(Error::NotSignedIn)?;
        Ok((stored, KeySource::File))
    }
}

fn variable(name: &'static str) -> Result<Option<String>, Error> {
    match env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => Err(Error::NotText(name)),
    }
}

/// An empty variable counts as set, so a missing secret of a CI never makes a
/// command use the stored key.
fn from_environment(
    url: Option<String>,
    key: Option<String>,
) -> Result<Option<Credentials>, Error> {
    let (set, missing) = match (url, key) {
        (None, None) => return Ok(None),
        (Some(url), Some(key)) => {
            return Ok(Some(Credentials {
                url: url.parse().map_err(Error::EnvironmentUrl)?,
                key: key.parse().map_err(Error::EnvironmentKey)?,
            }));
        }
        (Some(_), None) => (URL_VARIABLE, KEY_VARIABLE),
        (None, Some(_)) => (KEY_VARIABLE, URL_VARIABLE),
    };
    Err(Error::OneVariable { set, missing })
}

/// The file with the stored credentials.
#[derive(Debug)]
pub(crate) struct Store {
    path: PathBuf,
}

impl Store {
    /// The file of this user.
    ///
    /// # Errors
    ///
    /// When the system names no folder for it.
    pub(crate) fn open() -> Result<Self, Error> {
        Ok(Self {
            path: config_dir()?.join(FOLDER).join(FILE),
        })
    }

    /// [`Store::open`], to change what every command uses: refused while the
    /// environment decides it.
    ///
    /// # Errors
    ///
    /// Also when either variable is set.
    pub(crate) fn open_to_change() -> Result<Self, Error> {
        match from_environment(variable(URL_VARIABLE)?, variable(KEY_VARIABLE)?)? {
            Some(_) => Err(Error::FromEnvironment),
            None => Self::open(),
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The stored credentials, if any.
    ///
    /// # Errors
    ///
    /// When the file cannot be read or is not valid.
    pub(crate) fn load(&self) -> Result<Option<Credentials>, Error> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(self.failed("read", error)),
        };
        toml::from_str(&text)
            .map(Some)
            .map_err(|error| Error::Malformed {
                path: self.path.clone(),
                reason: error.message().to_owned(),
            })
    }

    /// Replaces the stored credentials, whole or not at all.
    ///
    /// # Errors
    ///
    /// When the file cannot be written.
    pub(crate) fn save(&self, credentials: &Credentials) -> Result<(), Error> {
        let write = || {
            let text = toml::to_string(credentials).map_err(io::Error::other)?;
            if let Some(folder) = self.path.parent() {
                fs::create_dir_all(folder)?;
            }
            let temporary = self.path.with_extension("tmp");
            // Left by a run that was cut off, maybe with another mode.
            remove(&temporary)?;
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options.open(&temporary)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            fs::rename(&temporary, &self.path)
        };
        write().map_err(|error| self.failed("write", error))
    }

    /// Deletes the stored credentials.
    ///
    /// # Errors
    ///
    /// When the file cannot be deleted.
    pub(crate) fn delete(&self) -> Result<(), Error> {
        remove(&self.path).map_err(|error| self.failed("delete", error))
    }

    fn failed(&self, action: &'static str, source: io::Error) -> Error {
        Error::File {
            action,
            path: self.path.clone(),
            source,
        }
    }
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The platform's folder for configuration.
fn config_dir() -> Result<PathBuf, Error> {
    let folder = |name: &'static str| {
        env::var_os(name)
            .map(PathBuf::from)
            // As the XDG specification says of a relative path.
            .filter(|path| path.is_absolute())
            .ok_or(Error::NoFolder(name))
    };
    if cfg!(windows) {
        folder("APPDATA")
    } else if cfg!(target_os = "macos") {
        Ok(folder("HOME")?.join("Library/Application Support"))
    } else {
        folder("XDG_CONFIG_HOME").or_else(|_| Ok(folder("HOME")?.join(".config")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_only_a_scheme_a_host_and_a_port() {
        for (text, shown) in [
            ("https://photos.example.com", "https://photos.example.com"),
            (
                " HTTPS://Photos.example.com:443/ ",
                "https://photos.example.com",
            ),
            ("http://192.168.1.10:8080", "http://192.168.1.10:8080"),
            ("http://[::1]:8080", "http://[::1]:8080"),
        ] {
            let url: ServerUrl = text.parse().expect("an address");
            assert_eq!(url.to_string(), shown, "{text}");
            assert_eq!(url.join("/api"), format!("{shown}/api"), "{text}");
        }
        for (text, error) in [
            ("", ParseUrlError::Invalid),
            ("photos.example.com", ParseUrlError::Invalid),
            ("192.168.1.10:8080", ParseUrlError::Invalid),
            ("localhost:8080", ParseUrlError::Invalid),
            ("ftp://photos.example.com", ParseUrlError::Invalid),
            ("https://", ParseUrlError::Invalid),
            (
                "https://ana:hunter2@photos.example.com",
                ParseUrlError::Credentials,
            ),
            ("https://ana@photos.example.com", ParseUrlError::Credentials),
            ("https://photos.example.com/login", ParseUrlError::Path),
            ("https://photos.example.com/?a", ParseUrlError::Path),
            ("https://photos.example.com/#a", ParseUrlError::Path),
        ] {
            assert_eq!(text.parse::<ServerUrl>(), Err(error), "{text}");
        }
    }

    #[test]
    fn only_this_machine_is_loopback() {
        for (text, loopback) in [
            ("http://localhost:8080", true),
            ("http://kura.localhost", true),
            ("http://127.0.0.2", true),
            ("http://[::1]", true),
            ("http://192.168.1.10", false),
            ("http://localhost.example.com", false),
        ] {
            let url: ServerUrl = text.parse().expect("an address");
            assert_eq!(url.is_loopback(), loopback, "{text}");
        }
    }

    #[test]
    fn a_key_fits_in_a_header_and_debug_hides_it() {
        let key: ApiKey = " 0123abcdef\n".parse().expect("a key");
        assert_eq!(key.expose(), "0123abcdef");
        assert!(!format!("{key:?}").contains("0123"), "{key:?}");
        for text in ["", "  ", "two words", "a\nb", "ñ"] {
            assert_eq!(text.parse::<ApiKey>(), Err(ParseKeyError), "{text:?}");
        }
    }

    #[test]
    fn the_variables_go_together() {
        let url = || Some("https://photos.example.com".to_owned());
        let key = || Some("0123".to_owned());
        assert!(matches!(from_environment(None, None), Ok(None)));
        let both = from_environment(url(), key()).expect("both").expect("set");
        assert_eq!(both.key.expose(), "0123");
        for (url, key, shown) in [
            (url(), None, "KURA_URL is set without KURA_API_KEY"),
            (None, key(), "KURA_API_KEY is set without KURA_URL"),
            (None, Some(String::new()), "KURA_API_KEY is set without"),
            (url(), Some(String::new()), "KURA_API_KEY: "),
            (Some(String::new()), key(), "KURA_URL: "),
        ] {
            let error = from_environment(url, key).expect_err("refused").to_string();
            assert!(error.starts_with(shown), "{error}");
        }
    }
}
