//! `login`, `logout` and `status` (design/cli.md, "Commands").

use std::io;

use common::{
    api::{LoginRequest, TokenKind},
    text::replace_control_or_bidi,
};

use crate::{
    client::{self, Client},
    credentials::{self, ApiKey, Credentials, KeySource, ServerUrl, Store},
    output, watch,
};

/// The most characters a key's name may have.
const KEY_NAME_CHARACTERS: usize = 255;

/// Why a command failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("cannot start: {0}")]
    Runtime(io::Error),
    #[error("{0}. In a script, set KURA_URL and KURA_API_KEY instead of signing in")]
    NoTerminal(io::Error),
    #[error("cannot write the output: {0}")]
    Output(#[from] io::Error),
    #[error(transparent)]
    Credentials(#[from] credentials::Error),
    #[error(transparent)]
    Client(#[from] client::Error),
    #[error(transparent)]
    Watch(#[from] watch::Error),
    #[error("the upload stopped: {0}")]
    Stopped(String),
    #[error(transparent)]
    Key(#[from] credentials::ParseKeyError),
    #[error(
        "{error}. Nothing was deleted: try again, or delete the key in the web and {path} by hand"
    )]
    NotRevoked { error: client::Error, path: String },
}

/// Signs in with a user name and password for a key named after this machine.
pub(crate) async fn login(url: ServerUrl) -> Result<(), Error> {
    let store = Store::open_to_change()?;
    let previous = store.load()?;
    warn_in_clear(&url);
    let client = Client::new(url.clone())?;
    let user = output::ask("User name").map_err(Error::NoTerminal)?;
    let password = output::ask_secret("Password").map_err(Error::NoTerminal)?;
    let login = LoginRequest {
        user,
        password,
        kind: TokenKind::ApiKey,
        name: Some(machine_name()),
    };
    let key: ApiKey = client.login(&login).await?.secret.parse()?;
    let credentials = Credentials { url, key };
    if let Err(error) = store.save(&credentials) {
        // Nobody would know of it.
        revoke(&credentials, KeySource::Login, "the new key").await;
        return Err(error.into());
    }
    replaced(previous, &credentials).await;
    signed_in(&credentials.url, &login.user)
}

/// Signs in with a key created in the web.
pub(crate) async fn login_with_key(url: ServerUrl) -> Result<(), Error> {
    let store = Store::open_to_change()?;
    let previous = store.load()?;
    warn_in_clear(&url);
    let key = output::ask_secret("API key").map_err(Error::NoTerminal)?;
    let credentials = Credentials {
        url,
        key: key.parse()?,
    };
    let me = Client::with_key(&credentials, KeySource::Login)?
        .me()
        .await?;
    store.save(&credentials)?;
    replaced(previous, &credentials).await;
    signed_in(&credentials.url, &me.name)
}

/// Revokes the stored key, then deletes it from this machine.
pub(crate) async fn logout() -> Result<(), Error> {
    let store = Store::open_to_change()?;
    let credentials = store.load()?.ok_or(credentials::Error::NotSignedIn)?;
    let client = Client::with_key(&credentials, KeySource::File)?;
    match client.logout().await {
        // With the second, the key was already gone.
        Ok(()) | Err(client::Error::KeyRefused { .. }) => {}
        Err(error) => {
            return Err(Error::NotRevoked {
                error,
                path: store.path().display().to_string(),
            });
        }
    }
    store.delete()?;
    output::line(format!("Signed out of {}", credentials.url))?;
    Ok(())
}

/// Shows the server and who is signed in.
pub(crate) async fn status() -> Result<(), Error> {
    let (credentials, source) = Credentials::in_use()?;
    let client = Client::with_key(&credentials, source)?;
    let server = client.server().await?;
    let me = client.me().await?;
    let owner = if me.is_owner { " (owner)" } else { "" };
    output::line(format!("Server:  {}", client.url()))?;
    output::line(format!("Version: {}", server.version))?;
    output::line(format!("User:    {}{owner}", me.name))?;
    warn_older(&server.version);
    Ok(())
}

fn signed_in(url: &ServerUrl, user: &str) -> Result<(), Error> {
    output::line(format!("Signed in to {url} as {}", user.trim()))?;
    Ok(())
}

fn warn_in_clear(url: &ServerUrl) {
    if !url.is_https() && !url.is_loopback() {
        output::warning(
            "http:// is not encrypted: unless you reach the server over Tailscale or another VPN, anyone on the network can read the password, the key and the photos",
        );
    }
}

/// Revokes the key that `current` replaced in the file, so this machine keeps
/// one.
async fn replaced(previous: Option<Credentials>, current: &Credentials) {
    if let Some(previous) = previous
        && previous.key != current.key
    {
        revoke(&previous, KeySource::File, "the previous key").await;
    }
}

/// Revokes a key nothing uses any more, or says that it is still there.
async fn revoke(credentials: &Credentials, source: KeySource, what: &str) {
    let revoked = async { Client::with_key(credentials, source)?.logout().await }.await;
    match revoked {
        Ok(()) | Err(client::Error::KeyRefused { .. }) => {}
        Err(error) => output::warning(format!(
            "{what} could not be revoked: {error}. Delete it in the web of {}, under Devices and keys",
            credentials.url
        )),
    }
}

/// This machine's name, as the server takes the name of a key.
fn machine_name() -> String {
    key_name(&gethostname::gethostname().to_string_lossy())
}

fn key_name(host: &str) -> String {
    let name: String = host
        .trim()
        .chars()
        .map(replace_control_or_bidi)
        .take(KEY_NAME_CHARACTERS)
        .collect();
    if name.is_empty() {
        "kura-cli".to_owned()
    } else {
        name
    }
}

/// Warns when the server is older than this binary: it may lack something the
/// CLI uses.
pub(crate) fn warn_older(server: &str) {
    let own = env!("CARGO_PKG_VERSION");
    if is_older(server, own) {
        output::warning(format!(
            "the server is older than this kura-cli ({own}), so something may not work: update the server"
        ));
    }
}

fn is_older(server: &str, own: &str) -> bool {
    let parts = |version: &str| -> Option<Vec<u32>> {
        version.split('.').map(|part| part.parse().ok()).collect()
    };
    matches!((parts(server), parts(own)), (Some(server), Some(own)) if server < own)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_name_is_one_the_server_takes() {
        for (host, name) in [
            ("nas", "nas"),
            (" nas\n", "nas"),
            ("n\x1bas\u{202e}", "n_as_"),
            ("", "kura-cli"),
        ] {
            assert_eq!(key_name(host), name, "{host:?}");
        }
        assert_eq!(key_name(&"ñ".repeat(300)).chars().count(), 255);
    }

    #[test]
    fn only_an_older_server_gets_a_warning() {
        for (server, own, older) in [
            ("0.5.1", "0.6.0", true),
            ("0.9.0", "0.10.0", true),
            ("0.6.0", "0.6.0", false),
            ("1.0.0", "0.6.0", false),
            ("next", "0.6.0", false),
        ] {
            assert_eq!(is_older(server, own), older, "{server} {own}");
        }
    }
}
