use std::{io, path::PathBuf};

/// Why a `kura.toml` was refused. Every variant names what to fix.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file itself could not be read.
    #[error("cannot read {}: {source}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// Malformed TOML, a wrong type, a missing or an unknown key; the message
    /// names the key and its line.
    #[error("{0}")]
    Syntax(String),
    /// A value outside what its key accepts.
    #[error("{key}: {reason}")]
    Invalid { key: String, reason: String },
}

impl From<toml::de::Error> for ConfigError {
    fn from(error: toml::de::Error) -> Self {
        Self::Syntax(error.to_string())
    }
}

impl ConfigError {
    pub(crate) fn invalid(key: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::Invalid {
            key: key.into(),
            reason: reason.into(),
        }
    }
}
