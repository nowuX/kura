//! Running the public port, stopping it on `SIGTERM`, and the healthcheck client.

use std::{
    future::Future,
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream},
    time::Duration,
};

use anyhow::Context;
use axum::{
    Router,
    serve::{Listener, ListenerExt},
};
use common::config::{PublicUrl, is_trusted_peer};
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

/// The public port's listener. In Profile C it closes every connection from
/// outside the trusted networks, before reading a byte, so a port opened to the
/// internet by mistake never receives a password in clear.
struct PublicPort<L> {
    listener: L,
    trusted_only: bool,
}

impl<L> PublicPort<L> {
    fn new(listener: L, public_url: &PublicUrl) -> Self {
        Self {
            listener,
            trusted_only: public_url.is_profile_c(),
        }
    }
}

impl<L: Listener<Addr = SocketAddr>> Listener for PublicPort<L> {
    type Io = L::Io;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (connection, peer) = self.listener.accept().await;
            if !self.trusted_only || is_trusted_peer(peer.ip()) {
                return (connection, peer);
            }
            tracing::warn!(
                peer = %peer.ip(),
                "connection closed: over plain HTTP, api answers only to private and Tailscale addresses"
            );
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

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
    // Headers and body are separate writes: with Nagle's algorithm the body
    // would wait for the client's delayed acknowledgment, about 40 ms.
    let listener = PublicPort::new(listener, state.public_url()).tap_io(|connection| {
        if let Err(error) = connection.set_nodelay(true) {
            tracing::debug!(%error, "cannot set TCP_NODELAY");
        }
    });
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
    let answer = || -> io::Result<String> {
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

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

    use super::*;

    /// Connections already made, each from the address it says.
    struct Connections(VecDeque<(DuplexStream, SocketAddr)>);

    impl Listener for Connections {
        type Io = DuplexStream;
        type Addr = SocketAddr;

        async fn accept(&mut self) -> (Self::Io, Self::Addr) {
            match self.0.pop_front() {
                Some(connection) => connection,
                None => std::future::pending().await,
            }
        }

        fn local_addr(&self) -> io::Result<Self::Addr> {
            Ok(SocketAddr::from((Ipv4Addr::LOCALHOST, 8080)))
        }
    }

    /// What each peer reads after sending a request.
    async fn answers(public_url: &str, peers: &[&str]) -> Vec<String> {
        let mut clients = Vec::new();
        let mut connections = VecDeque::new();
        for peer in peers {
            let (client, server) = duplex(4096);
            clients.push(client);
            connections.push_back((server, peer.parse().expect("an address")));
        }
        let public_url = PublicUrl::parse(public_url).expect("public_url");
        let port = PublicPort::new(Connections(connections), &public_url);
        let routes = Router::new().route("/", get(|| async { "photos" }));
        let server = tokio::spawn(async move { axum::serve(port, routes).await });
        let mut answers = Vec::new();
        for mut client in clients {
            // A connection already closed refuses it.
            let _ = client
                .write_all(b"GET / HTTP/1.1\r\nHost: kura\r\nConnection: close\r\n\r\n")
                .await;
            let mut answer = String::new();
            client.read_to_string(&mut answer).await.expect("text");
            answers.push(answer);
        }
        server.abort();
        answers
    }

    #[tokio::test]
    async fn in_profile_c_a_public_peer_gets_no_answer() {
        let peers = ["203.0.113.9:4711", "192.168.1.20:4711", "8.8.8.8:53"];
        let closed = answers("http://kura:8080", &peers).await;
        assert_eq!(closed[0], "", "a public peer");
        assert!(closed[1].starts_with("HTTP/1.1 200"), "{}", closed[1]);
        assert_eq!(closed[2], "", "another one, after a trusted peer");

        for public_url in ["https://photos.example.com", "http://localhost:8080"] {
            for answer in answers(public_url, &peers).await {
                assert!(answer.starts_with("HTTP/1.1 200"), "{public_url}: {answer}");
            }
        }
    }
}
