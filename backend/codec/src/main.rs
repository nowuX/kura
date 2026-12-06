//! `codec`: the worker that claims jobs from `api` and builds thumbnails,
//! previews and ThumbHashes.

use std::{path::Path, process::ExitCode};

use anyhow::Context;
use codec::{
    cli::{Command, USAGE},
    decoder,
    worker::Worker,
};
use common::{config::CodecConfig, logging, shutdown::stop_signal};
use tokio::sync::watch;

fn main() -> ExitCode {
    let command = Command::parse(std::env::args_os().skip(1));
    if let Ok(Command::Decode {
        format,
        max_image_pixels,
        path,
    }) = &command
    {
        // Its standard output is the result: nothing may be logged there.
        return decoder::run(*format, *max_image_pixels, path);
    }
    let _logging = logging::init();
    let worked = match &command {
        Ok(Command::Work { config }) => work(config),
        Ok(Command::Decode { .. }) => Ok(()),
        Err(error) => {
            tracing::error!("{error}; {USAGE}");
            return ExitCode::from(2);
        }
    };
    match worked {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn work(config: &Path) -> anyhow::Result<()> {
    let config = CodecConfig::load(config)
        .with_context(|| format!("invalid configuration: {}", config.display()))?;
    let program = std::env::current_exe().context("finding this program")?;
    // One thread is enough: the work happens in the children.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting the async runtime")?;
    runtime.block_on(async {
        let stop = watch::Sender::new(false);
        let worker = Worker::new(&config, program);
        let working = worker.run(stop.subscribe());
        let stopping = async {
            stop_signal().await;
            tracing::info!("stopping: releasing the jobs in progress");
            stop.send_replace(true);
        };
        tokio::join!(working, stopping);
    });
    Ok(())
}
