//! The HTTP client of every command. It talks to one server, whose key it
//! never sends anywhere else: it follows no redirect and uses no proxy.

use std::{
    error, io,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, UNIX_EPOCH},
};

use common::api::{
    AlbumItem, AlbumList, AlbumName, Asset, BulkAction, BulkRequest, ContentHash, ErrorBody,
    ErrorEntry, Existence, Existences, ExistsRequest, LoginKey, LoginRequest, Me, Server,
};
use common::id::Id;
use futures_util::stream;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::{Body, Method, RequestBuilder, Response, StatusCode, header, redirect};
use serde::de::DeserializeOwned;
use tokio::{fs::File, io::AsyncReadExt, sync::Notify};
use url::Url;

use crate::credentials::{ApiKey, Credentials, KeySource, ServerUrl};

/// The longest an answer may be, far above any of the API's.
const MAX_ANSWER: usize = 16 * 1024 * 1024;

/// How much of a file is read and sent at once.
const CHUNK: usize = 256 * 1024;

/// How long the network may take. There is no limit on a whole request.
#[derive(Debug, Clone, Copy)]
struct Timeouts {
    /// To connect, the TLS handshake included.
    connect: Duration,
    /// With no traffic.
    idle: Duration,
}

const TIMEOUTS: Timeouts = Timeouts {
    connect: Duration::from_secs(10),
    idle: Duration::from_secs(120),
};

/// Why a request got no good answer: what happened, and what to do.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("cannot reach {url}: {reason}. Check the address, and that Kura is running")]
    Unreachable { url: String, reason: String },
    #[error(
        "{url} redirects to {target}, and the key goes to no other address: if that is your Kura, use its address instead"
    )]
    Redirect { url: String, target: String },
    /// `401` without a code: the key is not valid.
    #[error("{url} does not accept the key: {}", new_key(*source_of_key, url))]
    KeyRefused {
        url: String,
        source_of_key: KeySource,
    },
    /// An error of Kura's, with its code.
    #[error("{}", explain(.0))]
    Refused(Box<ErrorEntry>),
    #[error(
        "Kura does not answer at {url}: use the `public_url` or the `lan_url` of its kura.toml, port included"
    )]
    OtherAddress { url: String },
    #[error("{url} answered {status}: Kura may be stopped or starting. Try again in a moment")]
    Down { url: String, status: StatusCode },
    /// `413` without a code: Kura always gives one.
    #[error(
        "a proxy in front of {url} refuses a file this large: raise its limit, or use an address that does not go through it"
    )]
    ProxyLimit { url: String },
    /// `404` to an addition to an album.
    #[error("the album, or one of the files, is no longer in the library: run it again")]
    Gone,
    #[error("{url} answered {status}, which is not an answer of Kura: check the address")]
    NotKura { url: String, status: StatusCode },
}

impl Error {
    /// The code of an error of Kura's.
    pub(crate) fn code(&self) -> Option<&str> {
        match self {
            Self::Refused(entry) => Some(&entry.code),
            _ => None,
        }
    }

    /// Whether Kura may answer the same request if it is asked again.
    pub(crate) fn is_transient(&self) -> bool {
        match self {
            Self::Unreachable { .. } => true,
            Self::Down { status, .. } => matches!(
                *status,
                StatusCode::BAD_GATEWAY
                    | StatusCode::SERVICE_UNAVAILABLE
                    | StatusCode::GATEWAY_TIMEOUT
            ),
            _ => false,
        }
    }

    /// Whether every other file would get the same answer.
    pub(crate) fn is_for_every_file(&self) -> bool {
        matches!(self, Self::KeyRefused { .. } | Self::Redirect { .. }) || self.is_full()
    }

    /// Whether the server has no space for any file.
    pub(crate) fn is_full(&self) -> bool {
        self.code() == Some("server.storage_full")
    }
}

fn new_key(source: KeySource, url: &str) -> String {
    match source {
        KeySource::File => {
            format!("it was revoked, so sign in again with `kura-cli login {url}`")
        }
        KeySource::Environment => {
            "create another in the web, under Devices and keys, for KURA_API_KEY".to_owned()
        }
        KeySource::Login => {
            "copy it whole from the web, or create another under Devices and keys".to_owned()
        }
    }
}

/// An error of Kura's in words, with what to do when the CLI knows.
fn explain(entry: &ErrorEntry) -> String {
    let wait = duration(entry.retry_after.unwrap_or(1));
    match entry.code.as_str() {
        "auth.invalid_credentials" => "wrong user name or password".to_owned(),
        "auth.too_many_attempts" => {
            format!("too many failed sign-ins: wait {wait} and try again")
        }
        "auth.locked" => format!(
            "sign-in is locked after several wrong passwords: wait {wait} and try again, or ask the owner of the server to unlock it"
        ),
        "auth.busy" => format!("the server is busy: wait {wait} and try again"),
        "token.limit_reached" => {
            "you have too many API keys: delete one in the web, under Devices and keys".to_owned()
        }
        "server.storage_full" => "the server has no space left: free some on it".to_owned(),
        "asset.hash_mismatch" => "it keeps changing, or arrives damaged: run it again".to_owned(),
        "server.internal" => match &entry.request_id {
            Some(id) => {
                format!("the server failed: its log has the details, under request_id {id}")
            }
            None => "the server failed: its log has the details".to_owned(),
        },
        code => format!("the server answered: {} ({code})", entry.message),
    }
}

/// A wait in words, never shorter than it is.
fn duration(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        _ => format!("{} min", seconds.div_ceil(60)),
    }
}

/// Why something an upload needs was not done.
#[derive(Debug, thiserror::Error)]
pub(crate) enum UploadError {
    /// It could not be read, or changed meanwhile.
    #[error("cannot read it: {0}")]
    File(io::Error),
    #[error(transparent)]
    Client(#[from] Error),
    /// The run ended before.
    #[error("the upload stopped")]
    Stopped,
}

/// What the uploads of a run have sent.
#[derive(Debug, Default)]
pub(crate) struct Sent(AtomicU64);

impl Sent {
    pub(crate) fn bytes(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// What the body of one upload tells the request that sends it.
#[derive(Debug, Default)]
struct Outgoing {
    /// A chunk was taken to be sent.
    moved: Notify,
    /// Why the file could not be read.
    failed: Mutex<Option<io::Error>>,
}

/// One server, with the key for it once there is one.
#[derive(Debug)]
pub(crate) struct Client {
    http: reqwest::Client,
    url: ServerUrl,
    key: Option<(ApiKey, KeySource)>,
    idle: Duration,
}

impl Client {
    /// A client without a key, to sign in with a password.
    ///
    /// # Errors
    ///
    /// When the system's certificates cannot be read, for `https`.
    pub(crate) fn new(url: ServerUrl) -> Result<Self, Error> {
        Self::with_timeouts(url, TIMEOUTS)
    }

    /// A client that sends `credentials`' key to its server.
    ///
    /// # Errors
    ///
    /// Like [`Client::new`].
    pub(crate) fn with_key(credentials: &Credentials, source: KeySource) -> Result<Self, Error> {
        let mut client = Self::new(credentials.url.clone())?;
        client.key = Some((credentials.key.clone(), source));
        Ok(client)
    }

    fn with_timeouts(url: ServerUrl, timeouts: Timeouts) -> Result<Self, Error> {
        let mut builder = reqwest::Client::builder()
            .user_agent(concat!("kura-cli/", env!("CARGO_PKG_VERSION")))
            .redirect(redirect::Policy::none())
            .no_proxy()
            .connect_timeout(timeouts.connect);
        if !url.is_https() {
            // Without TLS, a system without certificates works too.
            builder = builder.tls_certs_only([]);
        }
        match builder.build() {
            Ok(http) => Ok(Self {
                http,
                url,
                key: None,
                idle: timeouts.idle,
            }),
            Err(error) => Err(Error::Unreachable {
                url: url.to_string(),
                reason: root_cause(&error),
            }),
        }
    }

    pub(crate) fn url(&self) -> &ServerUrl {
        &self.url
    }

    /// Signs in with a password for a new API key.
    pub(crate) async fn login(&self, login: &LoginRequest) -> Result<LoginKey, Error> {
        let request = self.request(Method::POST, "/api/v1/auth/login").json(login);
        self.json(request, StatusCode::CREATED).await
    }

    /// Revokes the key.
    pub(crate) async fn logout(&self) -> Result<(), Error> {
        let request = self.request(Method::POST, "/api/v1/auth/logout");
        self.send(request, StatusCode::NO_CONTENT).await.map(|_| ())
    }

    /// The user the key belongs to.
    pub(crate) async fn me(&self) -> Result<Me, Error> {
        let request = self.request(Method::GET, "/api/v1/me");
        self.json(request, StatusCode::OK).await
    }

    /// The server's version and limits.
    pub(crate) async fn server(&self) -> Result<Server, Error> {
        let request = self.request(Method::GET, "/api/v1/server");
        self.json(request, StatusCode::OK).await
    }

    /// Which of `hashes`, 1000 at most, the user already has: one answer for
    /// each, in their order.
    pub(crate) async fn exists(&self, hashes: Vec<ContentHash>) -> Result<Vec<Existence>, Error> {
        let body = ExistsRequest { hashes };
        let request = self
            .request(Method::POST, "/api/v1/assets/exists")
            .json(&body);
        let Existences { items } = self.json(request, StatusCode::OK).await?;
        if items.iter().map(|item| &item.hash).eq(&body.hashes) {
            Ok(items)
        } else {
            Err(self.not_kura(StatusCode::OK))
        }
    }

    /// Uploads the file at `path`, whose content has `hash`, with its own name
    /// and time and with the time zone `tz`, adding to `sent` as it goes.
    pub(crate) async fn upload(
        &self,
        path: &Path,
        hash: &ContentHash,
        tz: Option<&str>,
        sent: &Arc<Sent>,
    ) -> Result<Asset, UploadError> {
        let file = File::open(path).await.map_err(UploadError::File)?;
        let metadata = file.metadata().await.map_err(UploadError::File)?;
        let modified = metadata.modified().map_err(UploadError::File)?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let encode = |text| utf8_percent_encode(text, NON_ALPHANUMERIC);
        let mut target = format!(
            "/api/v1/assets?filename={}&mtime={}&hash={}",
            encode(&name),
            unix_millis(modified),
            hash.as_str()
        );
        if let Some(tz) = tz {
            target.push_str("&tz=");
            target.extend(encode(tz));
        }
        let outgoing = Arc::new(Outgoing::default());
        let request = self
            .request(Method::POST, &target)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_LENGTH, metadata.len())
            .body(body(
                file,
                metadata.len(),
                Arc::clone(&outgoing),
                Arc::clone(sent),
            ));
        let answer = self
            .answer(self.sending(request.send(), &outgoing), StatusCode::CREATED)
            .await;
        // Whatever the connection says, this is why it was cut.
        let failed = outgoing.failed.lock().expect("lock poisoned").take();
        if let Some(error) = failed {
            return Err(UploadError::File(error));
        }
        Ok(self.read(&answer?, StatusCode::CREATED)?)
    }

    /// The user's albums.
    pub(crate) async fn albums(&self) -> Result<Vec<AlbumItem>, Error> {
        let request = self.request(Method::GET, "/api/v1/albums");
        let AlbumList { items } = self.json(request, StatusCode::OK).await?;
        Ok(items)
    }

    pub(crate) async fn create_album(&self, name: &str) -> Result<AlbumItem, Error> {
        let name = name.to_owned();
        let request = self
            .request(Method::POST, "/api/v1/albums")
            .json(&AlbumName { name });
        self.json(request, StatusCode::CREATED).await
    }

    /// Adds assets, 1000 at most, to an album: all of them or none.
    pub(crate) async fn add_to_album(&self, album: &str, assets: &[String]) -> Result<(), Error> {
        let id = |id: &str| -> Result<Id, Error> {
            id.parse().map_err(|_| self.not_kura(StatusCode::OK))
        };
        let request = self
            .request(Method::POST, "/api/v1/assets/bulk")
            .json(&BulkRequest {
                ids: assets
                    .iter()
                    .map(|asset| id(asset))
                    .collect::<Result<_, _>>()?,
                action: BulkAction::AlbumAdd,
                album: Some(id(album)?),
            });
        match self.send(request, StatusCode::NO_CONTENT).await {
            Ok(_) => Ok(()),
            Err(Error::NotKura { status, .. }) if status == StatusCode::NOT_FOUND => {
                Err(Error::Gone)
            }
            Err(error) => Err(error),
        }
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let request = self.http.request(method, self.url.join(path));
        match &self.key {
            // Marked as sensitive, so `Debug` never shows it.
            Some((key, _)) => request.bearer_auth(key.expose()),
            None => request,
        }
    }

    async fn json<T: DeserializeOwned>(
        &self,
        request: RequestBuilder,
        expected: StatusCode,
    ) -> Result<T, Error> {
        let body = self.send(request, expected).await?;
        self.read(&body, expected)
    }

    fn read<T: DeserializeOwned>(&self, body: &[u8], status: StatusCode) -> Result<T, Error> {
        serde_json::from_slice(body).map_err(|_| self.not_kura(status))
    }

    /// The body of an answer with the `expected` status; any other is an error.
    async fn send(&self, request: RequestBuilder, expected: StatusCode) -> Result<Vec<u8>, Error> {
        self.answer(self.in_time(request.send()), expected).await
    }

    async fn answer(
        &self,
        response: impl Future<Output = Result<Response, Error>>,
        expected: StatusCode,
    ) -> Result<Vec<u8>, Error> {
        let response = response.await?;
        let status = response.status();
        if status.is_redirection() {
            return Err(self.redirected(&response));
        }
        let body = self.body(response).await?;
        if status == expected {
            return Ok(body);
        }
        let entry = serde_json::from_slice(&body)
            .ok()
            .and_then(|ErrorBody { errors }| errors.into_iter().next());
        let url = self.url.to_string();
        Err(match (entry, status, &self.key) {
            (Some(entry), _, _) => Error::Refused(Box::new(entry)),
            (None, StatusCode::UNAUTHORIZED, &Some((_, source_of_key))) => {
                Error::KeyRefused { url, source_of_key }
            }
            (None, StatusCode::MISDIRECTED_REQUEST, _) => Error::OtherAddress { url },
            (None, StatusCode::PAYLOAD_TOO_LARGE, _) => Error::ProxyLimit { url },
            (None, status, _) if status.is_server_error() => Error::Down { url, status },
            (None, status, _) => self.not_kura(status),
        })
    }

    async fn body(&self, mut response: Response) -> Result<Vec<u8>, Error> {
        let mut body = Vec::new();
        while let Some(chunk) = self.in_time(response.chunk()).await? {
            if body.len() + chunk.len() > MAX_ANSWER {
                return Err(self.not_kura(response.status()));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    /// The next thing the server sends, before the connection counts as idle.
    async fn in_time<T>(&self, next: impl Future<Output = reqwest::Result<T>>) -> Result<T, Error> {
        match tokio::time::timeout(self.idle, next).await {
            Ok(result) => result.map_err(|error| self.failed(&error)),
            Err(_) => Err(self.idle()),
        }
    }

    /// The answer to an upload. What it sends counts as traffic too, so only a
    /// connection that moves nothing in either direction is idle.
    async fn sending(
        &self,
        response: impl Future<Output = reqwest::Result<Response>>,
        outgoing: &Outgoing,
    ) -> Result<Response, Error> {
        let idle = async {
            while tokio::time::timeout(self.idle, outgoing.moved.notified())
                .await
                .is_ok()
            {}
        };
        tokio::select! {
            result = response => result.map_err(|error| self.failed(&error)),
            () = idle => Err(self.idle()),
        }
    }

    fn failed(&self, error: &reqwest::Error) -> Error {
        self.unreachable(if error.is_timeout() {
            "it does not answer".to_owned()
        } else {
            root_cause(error)
        })
    }

    fn idle(&self) -> Error {
        self.unreachable("it stopped answering".to_owned())
    }

    fn unreachable(&self, reason: String) -> Error {
        Error::Unreachable {
            url: self.url.to_string(),
            reason,
        }
    }

    fn redirected(&self, response: &Response) -> Error {
        let target = response
            .headers()
            .get(header::LOCATION)
            .and_then(|location| location.to_str().ok())
            .and_then(|location| response.url().join(location).ok());
        match target {
            Some(target) => Error::Redirect {
                url: self.url.to_string(),
                target: without_query(target),
            },
            None => self.not_kura(response.status()),
        }
    }

    fn not_kura(&self, status: StatusCode) -> Error {
        Error::NotKura {
            url: self.url.to_string(),
            status,
        }
    }
}

/// The first `length` bytes of `file`, as a request sends them.
fn body(file: File, length: u64, outgoing: Arc<Outgoing>, sent: Arc<Sent>) -> Body {
    Body::wrap_stream(stream::try_unfold(
        (file, length),
        move |(mut file, left)| {
            let (outgoing, sent) = (Arc::clone(&outgoing), Arc::clone(&sent));
            async move {
                if left == 0 {
                    return Ok(None);
                }
                match read_chunk(&mut file, left).await {
                    Ok((chunk, read)) => {
                        sent.0.fetch_add(read, Ordering::Relaxed);
                        outgoing.moved.notify_one();
                        Ok(Some((chunk, (file, left.saturating_sub(read)))))
                    }
                    Err(error) => {
                        let kind = error.kind();
                        *outgoing.failed.lock().expect("lock poisoned") = Some(error);
                        Err(io::Error::from(kind))
                    }
                }
            }
        },
    ))
}

/// The next bytes of `file`, `left` at most, and how many they are.
async fn read_chunk(file: &mut File, left: u64) -> io::Result<(Vec<u8>, u64)> {
    let mut chunk = vec![0; usize::try_from(left).map_or(CHUNK, |left| left.min(CHUNK))];
    let read = file.read(&mut chunk).await?;
    if read == 0 {
        return Err(io::Error::other("it got shorter while it was sent"));
    }
    chunk.truncate(read);
    let read = u64::try_from(read).map_err(io::Error::other)?;
    Ok((chunk, read))
}

/// A file's time as the API takes it, before 1970 too.
fn unix_millis(time: std::time::SystemTime) -> i64 {
    let millis = |duration: Duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX);
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => millis(after),
        Err(before) => -millis(before.duration()),
    }
}

/// Without what a sign-in page in front of Kura may carry in its URL.
fn without_query(mut url: Url) -> String {
    url.set_query(None);
    url.set_fragment(None);
    url.into()
}

/// The innermost error: "connection refused", not "error sending request".
fn root_cause(error: &dyn error::Error) -> String {
    let mut cause = error;
    while let Some(source) = cause.source() {
        cause = source;
    }
    cause.to_string()
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::mpsc,
        thread,
        time::Instant,
    };

    use super::*;

    const SHORT: Timeouts = Timeouts {
        connect: Duration::from_millis(300),
        idle: Duration::from_millis(250),
    };

    fn run<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime")
            .block_on(future)
    }

    /// A server that takes one connection, sends `pieces` with `pause` before
    /// each, and then keeps it open without a word.
    fn slow_server(pieces: &'static [&'static str], pause: Duration) -> ServerUrl {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listen");
        let address = listener.local_addr().expect("an address");
        thread::spawn(move || {
            let (mut connection, _) = listener.accept().expect("a connection");
            let mut buffer = [0; 4096];
            let _ = connection.read(&mut buffer).expect("the request");
            for piece in pieces {
                thread::sleep(pause);
                connection.write_all(piece.as_bytes()).expect("send");
            }
            thread::sleep(Duration::from_secs(5));
        });
        format!("http://{address}").parse().expect("an address")
    }

    fn me_from(url: ServerUrl) -> Result<Me, Error> {
        let client = Client::with_timeouts(url, SHORT).expect("a client");
        run(client.me())
    }

    #[test]
    fn a_server_that_goes_quiet_is_given_up_on() {
        thread::scope(|scope| {
            for pieces in [
                &[][..],
                &["HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{"][..],
            ] {
                scope.spawn(move || {
                    let start = Instant::now();
                    let error =
                        me_from(slow_server(pieces, Duration::ZERO)).expect_err("no answer");
                    assert!(error.to_string().contains("stopped answering"), "{error}");
                    assert!(start.elapsed() < Duration::from_secs(3), "{pieces:?}");
                });
            }
        });
    }

    #[test]
    fn a_slow_answer_is_waited_for_while_it_moves() {
        // 600 ms in all, over twice the idle timeout.
        let pieces = &[
            "HTTP/1.1 200 OK\r\ncontent-length: 31\r\n\r\n",
            "{\"name\":",
            "\"Ana\",",
            "\"is_owner\":false}",
        ];
        let me = me_from(slow_server(pieces, Duration::from_millis(150))).expect("an answer");
        assert_eq!(me.name, "Ana");
    }

    /// Uploads a file larger than what the system keeps between both ends, to
    /// a server that reads 1 MB of it after each of `pauses`, and then answers.
    fn upload_to_a_slow_reader(pauses: usize, folder: &str) -> Result<Asset, UploadError> {
        const SIZE: usize = 24 << 20;
        let listener = TcpListener::bind("127.0.0.1:0").expect("listen");
        let url = format!("http://{}", listener.local_addr().expect("an address"));
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let reader = thread::spawn(move || {
            let (mut connection, _) = listener.accept().expect("a connection");
            if pauses == 0 {
                let _ = done_rx.recv_timeout(Duration::from_secs(10));
                return;
            }
            let mut buffer = vec![0; 1 << 20];
            let mut body_read = 0_usize;
            for i in 0..pauses {
                thread::sleep(Duration::from_millis(100));
                connection.read_exact(&mut buffer).expect("a piece");
                if i == 0 {
                    let head_end = buffer
                        .windows(4)
                        .position(|window| window == b"\r\n\r\n")
                        .expect("HTTP headers")
                        + 4;
                    body_read += buffer.len() - head_end;
                } else {
                    body_read += buffer.len();
                }
            }
            // Drain the exact remaining body bytes, then answer immediately.
            let remaining = u64::try_from(SIZE - body_read).expect("remaining");
            io::copy(
                &mut Read::by_ref(&mut connection).take(remaining),
                &mut io::sink(),
            )
            .expect("drain body");
            let answer = r#"{"id":"1","captured_at":"","width":1,"height":1,"type":"photo","state":"ready"}"#;
            write!(
                connection,
                "HTTP/1.1 201 X\r\ncontent-length: {}\r\n\r\n{answer}",
                answer.len()
            )
            .expect("send");
        });
        let path = std::env::temp_dir().join(format!("kura-cli-{}-{folder}", std::process::id()));
        std::fs::write(&path, vec![0; SIZE]).expect("a file");
        let timeouts = Timeouts {
            idle: Duration::from_secs(1),
            ..SHORT
        };
        let client = Client::with_timeouts(url.parse().expect("an address"), timeouts);
        let hash = blake3::hash(b"").into();
        let result = run(client
            .expect("a client")
            .upload(&path, &hash, None, &Arc::default()));
        drop(done_tx);
        std::fs::remove_file(&path).expect("delete");
        reader.join().expect("the server");
        result
    }

    #[test]
    fn an_upload_is_given_up_on_only_when_nothing_moves() {
        // 2.3 s in all, over twice the idle timeout, and no answer until then.
        thread::scope(|scope| {
            let slow = scope.spawn(|| upload_to_a_slow_reader(23, "slow").expect("an answer"));
            let stopped =
                scope.spawn(|| upload_to_a_slow_reader(0, "stopped").expect_err("no answer"));
            slow.join().expect("slow thread");
            let error = stopped.join().expect("stopped thread");
            assert!(error.to_string().contains("stopped answering"), "{error}");
        });
    }

    #[test]
    fn a_file_that_got_shorter_is_an_error() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        let error = run(async {
            let mut file = File::open(path).await.expect("a file");
            while read_chunk(&mut file, 1000).await?.1 > 0 {}
            Ok::<_, io::Error>(())
        })
        .expect_err("past the end");
        assert!(error.to_string().contains("shorter"), "{error}");
    }

    #[test]
    fn times_before_1970_are_negative() {
        let second = Duration::from_secs(1);
        assert_eq!(unix_millis(UNIX_EPOCH + second), 1000);
        assert_eq!(unix_millis(UNIX_EPOCH - second), -1000);
    }

    #[test]
    fn a_wait_is_never_told_shorter_than_it_is() {
        for (seconds, text) in [
            (5, "5 s"),
            (59, "59 s"),
            (60, "1 min"),
            (61, "2 min"),
            (900, "15 min"),
        ] {
            assert_eq!(duration(seconds), text, "{seconds}");
        }
    }
}
