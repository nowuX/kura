//! Running the public port, stopping it on `SIGTERM`, and the healthcheck client.

use std::{
    future::Future,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream},
    time::Duration,
};

use anyhow::Context;
use axum::Router;
use tokio::{
    net::{TcpListener, UnixListener},
    sync::{oneshot, watch},
};

use crate::app::{AppState, router};

/// How long requests in flight may finish after a stop signal, well inside
/// Docker's 10 s grace period.
const DRAIN: Duration = Duration::from_secs(5);
/// How long the worker API keeps accepting releases after a stop signal.
const RELEASE_GRACE: Duration = Duration::from_secs(3);
/// How long its requests in flight may finish after that.
const WORKER_DRAIN: Duration = Duration::from_secs(1);
/// How long the healthcheck waits for an answer.
const HEALTHCHECK_TIMEOUT: Duration = Duration::from_secs(3);

/// Serves the public port on `listener` until `stop` completes. Then
/// `/health` answers `503`, the port stops accepting connections, and requests
/// in flight get [`DRAIN`] to finish before it returns.
///
/// # Errors
///
/// When serving fails.
pub async fn run(
    listener: TcpListener,
    state: AppState,
    stop: impl Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    let address = listener
        .local_addr()
        .context("reading the listen address")?;
    tracing::info!(%address, "listening");
    let (stopping, stopped) = oneshot::channel::<()>();
    let signal_state = state.clone();
    let server = axum::serve(
        listener,
        router(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        stop.await;
        signal_state.stop();
        tracing::info!("stopping: no new connections, finishing requests in flight");
        let _ = stopping.send(());
    });
    let drain_deadline = async move {
        if stopped.await.is_ok() {
            tokio::time::sleep(DRAIN).await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    tokio::select! {
        result = server => result.context("serving the public port"),
        () = drain_deadline => {
            tracing::warn!("requests still running after the drain period; stopping anyway");
            Ok(())
        }
    }
}

/// Serves the worker API on `listener`. Once `stop` turns `true` it keeps
/// accepting requests for [`RELEASE_GRACE`], so stopping workers can release
/// their jobs, and then stops.
pub async fn run_workers(listener: UnixListener, router: Router, stop: watch::Receiver<bool>) {
    let grace = |mut stop: watch::Receiver<bool>, length| async move {
        // An error means the sender is gone: the instance is over too.
        let _ = stop.wait_for(|stopping| *stopping).await;
        tokio::time::sleep(length).await;
    };
    let server =
        axum::serve(listener, router).with_graceful_shutdown(grace(stop.clone(), RELEASE_GRACE));
    tokio::select! {
        result = server => {
            if let Err(error) = result {
                tracing::error!(%error, "serving the worker API failed");
            }
        }
        () = grace(stop, RELEASE_GRACE + WORKER_DRAIN) => {
            tracing::warn!("worker requests still running; stopping anyway");
        }
    }
}

/// Completes on `SIGTERM` (`docker compose stop`) or `SIGINT` (Ctrl-C).
pub async fn stop_signal() {
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                tracing::error!(%error, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    tokio::select! {
        () = terminate => {}
        () = async {
            if let Err(error) = tokio::signal::ctrl_c().await {
                tracing::error!(%error, "cannot listen for SIGINT");
                std::future::pending::<()>().await;
            }
        } => {}
    }
}

/// Calls `/health` on this instance's `listen` address (on loopback when it
/// listens on every address) and tells whether it answered `200`.
#[must_use]
pub fn healthcheck(listen: SocketAddrV4) -> bool {
    let ip = if listen.ip().is_unspecified() {
        Ipv4Addr::LOCALHOST
    } else {
        *listen.ip()
    };
    let address = SocketAddr::from((ip, listen.port()));
    let answer = || -> std::io::Result<String> {
        let mut stream = TcpStream::connect_timeout(&address, HEALTHCHECK_TIMEOUT)?;
        stream.set_read_timeout(Some(HEALTHCHECK_TIMEOUT))?;
        stream.set_write_timeout(Some(HEALTHCHECK_TIMEOUT))?;
        stream
            .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
        let mut status_line = [0; 12];
        stream.read_exact(&mut status_line)?;
        Ok(String::from_utf8_lossy(&status_line).into_owned())
    };
    answer().is_ok_and(|status| status == "HTTP/1.1 200")
}
