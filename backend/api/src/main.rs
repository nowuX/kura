//! `api`: the public HTTP API, the single database writer, and the worker API
//! that `codec` claims jobs from.

use std::{
    io::{self, BufRead},
    process::ExitCode,
    time::Duration,
};

use anyhow::Context;
use api::{
    accounts::{
        password::{self, Hasher},
        setup_code::SetupCode,
    },
    app::{AppState, Settings},
    background,
    cli::{Args, Command, USAGE},
    ingest,
    repository::Repository,
    server, workers,
};
use common::{config::ApiConfig, logging, shutdown::stop_signal, storage::Store};

/// How long a stop waits for uploads being finalized, after the drain and
/// still inside Docker's 10 s grace period.
const FINISH_UPLOADS: Duration = Duration::from_secs(2);

fn main() -> ExitCode {
    let _logging = logging::init();
    let args = match Args::parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(error) => {
            tracing::error!("{error}; {USAGE}");
            return ExitCode::from(2);
        }
    };
    let config = match ApiConfig::load(&args.config) {
        Ok(config) => config,
        Err(error) => {
            tracing::error!(path = %args.config.display(), "invalid configuration: {error}");
            return ExitCode::FAILURE;
        }
    };
    let result = match args.command {
        Command::Healthcheck => {
            return if server::healthcheck(config.listen) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        Command::Serve => serve(&config),
        Command::ResetOwnerPassword => reset_owner_password(&config),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the async runtime")
}

fn serve(config: &ApiConfig) -> anyhow::Result<()> {
    runtime()?.block_on(async {
        let repository = Repository::open(&config.data_dir).await?;
        let listener = tokio::net::TcpListener::bind(config.listen)
            .await
            .with_context(|| format!("listening on {}", config.listen))?;
        let store = Store::new(config.data_dir.clone());
        ingest::empty_staging(&store)
            .await
            .context("emptying staging/")?;
        let worker_socket = workers::bind(&config.workers.socket).with_context(|| {
            format!("listening on {}", config.workers.socket.display())
        })?;
        if !config.public_url.is_https() {
            tracing::warn!(
                public_url = config.public_url.as_str(),
                "public_url is plain HTTP: the session cookie has no Secure flag and no __Host- prefix"
            );
        }
        if !config.web_dir.join("index.html").is_file() {
            tracing::warn!(web_dir = %config.web_dir.display(), "web_dir holds no SPA build: the web is not served");
        }
        // The one exception to "logs never contain secrets": only someone with
        // access to the server reads it, and it stops working once the owner exists.
        let setup_code = if repository.has_users().await? {
            None
        } else {
            let code = SetupCode::generate();
            for line in code.notice(&config.public_url) {
                tracing::info!("{line}");
            }
            Some(code)
        };
        let settings = Settings {
            public_url: config.public_url.clone(),
            lan_url: config.lan_url.clone(),
            trusted_proxies: config.trusted_proxies.clone(),
            upload_limits: config.upload_limits,
            limits: config.limits.clone(),
            trash_retention_days: config.trash_retention_days,
            web_dir: config.web_dir.clone(),
        };
        let state = AppState::new(repository.clone(), store, settings, setup_code);
        let passes = tokio::spawn(background::run(state.clone()));
        let worker_api = tokio::spawn(server::run_workers(
            worker_socket,
            workers::router(state.clone(), &config.workers.codec_token),
            state.stopping(),
        ));
        let result = server::run(listener, state.clone(), stop_signal()).await;
        // Already so after a signal; this is for serving having failed.
        state.stop();
        for (task, ended) in [
            ("background loop", passes.await),
            ("worker API", worker_api.await),
        ] {
            if let Err(error) = ended {
                tracing::error!(%error, "the {task} failed");
            }
        }
        // Uploads whose client went away finalize on their own.
        let uploads = tokio::time::timeout(FINISH_UPLOADS, state.finish_uploads()).await;
        if uploads.is_err() {
            tracing::warn!("uploads still being stored; stopping anyway");
        }
        repository.close().await;
        result
    })
}

/// `api reset-owner-password`: reads a new password from standard input, sets
/// it and revokes every session and API key of the owner. It writes while
/// `api` runs, which SQLite allows with locking.
fn reset_owner_password(config: &ApiConfig) -> anyhow::Result<()> {
    let new_password = read_password().context("reading the new password")?;
    password::check_new(&new_password, "password")
        .map_err(|error| anyhow::anyhow!("{}", error.message()))?;
    runtime()?.block_on(async {
        let hash = Hasher::default().hash(&new_password).await?;
        let repository = Repository::open_for_recovery(&config.data_dir).await?;
        let result = repository.reset_owner_password(&hash).await;
        repository.close().await;
        result?;
        tracing::info!(
            "the owner's password was changed; every session and API key of the owner was revoked"
        );
        // They live in the memory of the running api, out of this process's reach.
        tracing::info!("sign-in waits and locks are not cleared: restart api to clear them");
        Ok(())
    })
}

/// One line from standard input, without its line ending; never trimmed
/// otherwise. On a terminal it asks for it and does not echo it.
#[expect(clippy::print_stderr, reason = "an interactive prompt on the terminal")]
fn read_password() -> io::Result<String> {
    let stdin = io::stdin();
    let silent = if rustix::termios::isatty(&stdin) {
        let guard = EchoOff::new()?;
        eprint!("New owner password (15 to 128 characters): ");
        Some(guard)
    } else {
        None
    };
    let mut line = String::new();
    let read = stdin.lock().read_line(&mut line);
    if silent.is_some() {
        eprintln!();
    }
    drop(silent);
    read?;
    Ok(without_line_ending(&line).to_owned())
}

/// The line without its final `\n` or `\r\n`; nothing else is removed.
fn without_line_ending(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

/// Turns terminal echo off until dropped, whatever ends the read.
struct EchoOff(rustix::termios::Termios);

impl EchoOff {
    fn new() -> io::Result<Self> {
        use rustix::termios::{self, LocalModes, OptionalActions};

        let stdin = io::stdin();
        let original = termios::tcgetattr(&stdin)?;
        let mut silent = original.clone();
        silent.local_modes.remove(LocalModes::ECHO);
        termios::tcsetattr(&stdin, OptionalActions::Now, &silent)?;
        Ok(Self(original))
    }
}

impl Drop for EchoOff {
    fn drop(&mut self) {
        let stdin = io::stdin();
        let _ = rustix::termios::tcsetattr(&stdin, rustix::termios::OptionalActions::Now, &self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::without_line_ending;

    #[test]
    fn only_the_line_ending_is_removed() {
        assert_eq!(without_line_ending("secret\n"), "secret");
        assert_eq!(without_line_ending("secret\r\n"), "secret");
        assert_eq!(
            without_line_ending("  spaced secret  \n"),
            "  spaced secret  "
        );
        assert_eq!(without_line_ending("no ending"), "no ending");
        assert_eq!(without_line_ending(""), "");
        assert_eq!(without_line_ending("\n"), "");
    }
}
