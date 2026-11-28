//! `api`: the public HTTP API, the single database writer, and the worker API
//! that `codec` claims jobs from.

use std::process::ExitCode;

use api::{
    app::{AppState, Settings},
    cli::{Args, Command, USAGE},
    repository::Repository,
    server,
};
use common::{config::ApiConfig, logging};

fn main() -> ExitCode {
    logging::init();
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
    match args.command {
        Command::Healthcheck => {
            if server::healthcheck(config.listen) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Command::Serve => match serve(&config) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                tracing::error!("{error:#}");
                ExitCode::FAILURE
            }
        },
    }
}

fn serve(config: &ApiConfig) -> anyhow::Result<()> {
    use anyhow::Context;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the async runtime")?;
    runtime.block_on(async {
        let repository = Repository::open(&config.data_dir).await?;
        let listener = tokio::net::TcpListener::bind(config.listen)
            .await
            .with_context(|| format!("listening on {}", config.listen))?;
        if !config.public_url.is_https() {
            tracing::warn!(
                public_url = config.public_url.as_str(),
                "public_url is plain HTTP: the session cookie has no Secure flag and no __Host- prefix"
            );
        }
        let settings = Settings {
            public_url: config.public_url.clone(),
            trusted_proxies: config.trusted_proxies.clone(),
            limits: config.limits.clone(),
        };
        let state = AppState::new(repository.clone(), settings);
        let result = server::run(listener, state, server::stop_signal()).await;
        repository.close().await;
        result
    })
}
