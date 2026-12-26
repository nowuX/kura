//! A server that may stop answering for a while, or be busy (design/cli.md,
//! "Upload").

use std::time::Duration;

use tokio::{sync::watch, time};

use crate::client::{Client, UploadError};

/// How many times a request is repeated when Kura does not answer it.
const RETRIES: u32 = 5;

/// The wait before the first repetition, which then doubles up to the last.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LAST_WAIT: Duration = Duration::from_secs(60);

/// What to do when Kura is down, or full.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Patience {
    /// Give up after a while.
    Short,
    /// Wait for it to come back.
    Endless,
}

/// The server of a run, which ends before its time when no other file has a
/// chance.
#[derive(Debug)]
pub(crate) struct Server {
    client: Client,
    patience: Patience,
    stopped: Stopped,
    /// Why nothing goes on now, with [`Patience::Endless`].
    outage: watch::Sender<Option<String>>,
}

/// Whether the run stopped, and why. Every clone is the same one.
#[derive(Debug, Clone)]
pub(crate) struct Stopped(watch::Sender<Option<String>>);

impl Stopped {
    pub(crate) fn new() -> Self {
        Self(watch::Sender::new(None))
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.0.borrow().is_some()
    }

    /// Stops the run. The first reason is the one that counts.
    pub(crate) fn stop(&self, reason: String) {
        set_first(&self.0, reason);
    }
}

/// Sets why something is so, unless there is a reason already.
fn set_first(state: &watch::Sender<Option<String>>, reason: String) {
    state.send_if_modified(|state| {
        let is_first = state.is_none();
        state.get_or_insert(reason);
        is_first
    });
}

impl Server {
    pub(crate) fn new(client: Client, patience: Patience) -> Self {
        Self {
            client,
            patience,
            stopped: Stopped::new(),
            outage: watch::Sender::new(None),
        }
    }

    pub(crate) fn client(&self) -> &Client {
        &self.client
    }

    pub(crate) fn stopped(&self) -> &Stopped {
        &self.stopped
    }

    /// Why the run stopped, if it did.
    pub(crate) fn reason(&self) -> Option<String> {
        self.stopped.0.borrow().clone()
    }

    /// Gives `tell` the reason of each outage, once, when it starts.
    pub(crate) async fn on_outages(&self, tell: impl Fn(&str)) {
        let mut outage = self.outage.subscribe();
        // One that started before counts too.
        outage.mark_changed();
        // The sender is in `self`, so this never ends.
        while outage.changed().await.is_ok() {
            if let Some(reason) = &*outage.borrow_and_update() {
                tell(reason);
            }
        }
    }

    /// The answer to `request`, repeated with growing waits: while the server
    /// has too many uploads, and a few times when it does not answer. If it
    /// answers nothing else either, or no other file would do better, the run
    /// stops; with [`Patience::Endless`] it waits while the server is down or
    /// full.
    ///
    /// # Errors
    ///
    /// The last one, or [`UploadError::Stopped`] once the run has stopped.
    pub(crate) async fn ask<T>(
        &self,
        request: impl AsyncFn(&Client) -> Result<T, UploadError>,
    ) -> Result<T, UploadError> {
        let mut stopped = self.stopped.0.subscribe();
        let mut wait = FIRST_WAIT;
        let mut retries = 0;
        loop {
            if self.stopped.is_stopped() {
                return Err(UploadError::Stopped);
            }
            let error = match request(&self.client).await {
                Err(UploadError::Client(error)) => error,
                result => {
                    // A file that cannot be read says nothing of the server.
                    if result.is_ok() {
                        self.is_back();
                    }
                    return result;
                }
            };
            let is_endless = self.patience == Patience::Endless;
            if is_endless && error.is_full() {
                set_first(&self.outage, error.to_string());
            } else if error.is_for_every_file() {
                self.stopped.stop(error.to_string());
                return Err(UploadError::Stopped);
            } else if error.is_transient() {
                if retries < RETRIES {
                    retries += 1;
                } else if self.answers().await {
                    // It was only this request.
                    self.is_back();
                    return Err(error.into());
                } else if !is_endless {
                    self.stopped.stop(error.to_string());
                    return Err(UploadError::Stopped);
                }
                if is_endless {
                    set_first(&self.outage, error.to_string());
                }
            } else if error.code() != Some("asset.too_many_uploads") {
                self.is_back();
                return Err(error.into());
            }
            tokio::select! {
                () = time::sleep(wait + jitter(wait)) => {}
                _ = stopped.wait_for(Option::is_some) => {}
            }
            wait = LAST_WAIT.min(wait * 2);
        }
    }

    /// Whether the server answers anything at all.
    async fn answers(&self) -> bool {
        !matches!(self.client.server().await, Err(error) if error.is_transient())
    }

    /// The outage, if there was one, is over.
    fn is_back(&self) {
        self.outage
            .send_if_modified(|outage| outage.take().is_some());
    }
}

/// Up to half of `wait`, at random, so that clients that failed together do
/// not come back together.
fn jitter(wait: Duration) -> Duration {
    let random = getrandom::u32().unwrap_or_default();
    (wait / 2).mul_f64(f64::from(random) / f64::from(u32::MAX))
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use common::api::ErrorEntry;
    use tokio::time::Instant;

    use super::*;
    use crate::client::Error;

    /// A server where nothing listens.
    fn gone(patience: Patience) -> Server {
        let url = "http://127.0.0.1:9".parse().expect("an address");
        Server::new(Client::new(url).expect("a client"), patience)
    }

    fn refused(code: &str) -> UploadError {
        let entry = ErrorEntry {
            code: code.to_owned(),
            field: None,
            message: "M".to_owned(),
            request_id: None,
            retry_after: None,
            asset_id: None,
        };
        Error::Refused(Box::new(entry)).into()
    }

    fn unreachable() -> UploadError {
        let (url, reason) = ("http://kura".to_owned(), "refused".to_owned());
        Error::Unreachable { url, reason }.into()
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_answers_nothing_stops_the_run() {
        let server = gone(Patience::Short);
        let asked = Cell::new(0);
        let start = Instant::now();
        let result = server
            .ask(async |_| {
                asked.set(asked.get() + 1);
                Err::<(), _>(unreachable())
            })
            .await;
        assert!(matches!(result, Err(UploadError::Stopped)), "{result:?}");
        assert_eq!(asked.get(), 6, "once, and five times more");
        // 1 + 2 + 4 + 8 + 16, and up to half as much.
        let waited = start.elapsed().as_secs();
        assert!((31..60).contains(&waited), "{waited} s");
        let reason = server.reason().expect("a reason");
        assert!(reason.starts_with("cannot reach http://kura"), "{reason}");

        let result = server
            .ask(async |_| -> Result<(), _> { panic!("asked after it stopped") })
            .await;
        assert!(matches!(result, Err(UploadError::Stopped)), "{result:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_server_is_waited_for_as_long_as_it_takes() {
        let server = gone(Patience::Short);
        let asked = Cell::new(0);
        let start = Instant::now();
        let result = server
            .ask(async |_| {
                asked.set(asked.get() + 1);
                if asked.get() < 100 {
                    Err(refused("asset.too_many_uploads"))
                } else {
                    Ok(())
                }
            })
            .await;
        assert!(result.is_ok(), "{result:?}");
        // At most 90 s between two.
        let waited = start.elapsed().as_secs();
        assert!((60 * 93..90 * 99).contains(&waited), "{waited} s");
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_ends_the_waits() {
        let server = gone(Patience::Short);
        let start = Instant::now();
        let waiting = server.ask(async |_| Err::<(), _>(refused("asset.too_many_uploads")));
        let stopping = async {
            time::sleep(Duration::from_millis(500)).await;
            server.stopped().stop("first".to_owned());
            server.stopped().stop("second".to_owned());
        };
        let (result, ()) = tokio::join!(waiting, stopping);
        assert!(matches!(result, Err(UploadError::Stopped)), "{result:?}");
        assert_eq!(start.elapsed().as_millis(), 500);
        assert_eq!(server.reason().as_deref(), Some("first"));
    }

    #[tokio::test(start_paused = true)]
    async fn any_other_error_is_not_retried() {
        let server = gone(Patience::Short);
        let start = Instant::now();
        for code in ["server.internal", "asset.upload_stalled", "asset.duplicate"] {
            let result = server.ask(async |_| Err::<(), _>(refused(code))).await;
            assert!(matches!(result, Err(UploadError::Client(_))), "{code}");
        }
        assert_eq!(server.reason(), None);
        let result = server
            .ask(async |_| Err::<(), _>(refused("server.storage_full")))
            .await;
        assert!(matches!(result, Err(UploadError::Stopped)), "{result:?}");
        assert!(start.elapsed().is_zero(), "it waited");
    }

    #[tokio::test(start_paused = true)]
    async fn with_patience_an_outage_is_waited_out_and_told_once() {
        for error in [unreachable, || refused("server.storage_full")] {
            let server = gone(Patience::Endless);
            let told = RefCell::new(Vec::new());
            let asked = Cell::new(0);
            let start = Instant::now();
            let request = async |_: &Client| {
                asked.set(asked.get() + 1);
                if asked.get() % 50 == 0 {
                    Ok(())
                } else {
                    Err(error())
                }
            };
            let two_outages = async {
                for _ in 0..2 {
                    let result = server.ask(request).await;
                    assert!(result.is_ok(), "{result:?}");
                }
            };
            tokio::select! {
                () = two_outages => {}
                () = server.on_outages(|reason| told.borrow_mut().push(reason.to_owned())) => {}
            }
            assert_eq!(asked.get(), 100, "{told:?}");
            assert_eq!(told.borrow().len(), 2, "{told:?}");
            assert_eq!(server.reason(), None);
            assert!(start.elapsed() > Duration::from_secs(3600), "no waits");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn with_patience_a_key_that_is_refused_still_stops_the_run() {
        let server = gone(Patience::Endless);
        let result = server
            .ask(async |_| {
                let url = "http://kura".to_owned();
                let source_of_key = crate::credentials::KeySource::File;
                Err::<(), _>(Error::KeyRefused { url, source_of_key }.into())
            })
            .await;
        assert!(matches!(result, Err(UploadError::Stopped)), "{result:?}");
        assert!(server.reason().is_some(), "no reason");
    }
}
