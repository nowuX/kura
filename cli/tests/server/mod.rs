//! Servers for the tests, on loopback: one that answers what it is told, and
//! one that keeps API keys as Kura does.

use std::{
    collections::{HashMap, VecDeque},
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use common::api::{
    AlbumItem, AlbumList, AlbumName, AlbumOwner, BulkAction, BulkRequest, ContentHash, Existence,
    ExistenceState, Existences, ExistsRequest, LoginKey, LoginRequest, Me, Server as About,
    TokenKind,
};
use common::id::Id;
use percent_encoding::percent_decode_str;
use serde::Serialize;

/// The largest file [`Kura`] takes.
pub(crate) const MAX_UPLOAD_SIZE: u64 = 2 << 30;

/// The uploads [`Kura`] takes at once.
pub(crate) const UPLOADS_PER_USER: usize = 6;

pub(crate) struct Request {
    pub(crate) path: String,
    /// The key of `Authorization: Bearer`.
    pub(crate) key: Option<String>,
    /// Empty for an upload, which may not fit in memory.
    pub(crate) body: Vec<u8>,
    /// What an upload sent, and how much.
    content: Option<(ContentHash, u64)>,
}

pub(crate) struct Answer {
    /// 0 cuts the connection instead.
    status: u16,
    location: Option<String>,
    body: String,
}

impl Answer {
    pub(crate) fn json(status: u16, body: &str) -> Self {
        Self {
            status,
            location: None,
            body: body.to_owned(),
        }
    }

    pub(crate) fn empty(status: u16) -> Self {
        Self::json(status, "")
    }

    /// No answer at all.
    pub(crate) fn cut() -> Self {
        Self::empty(0)
    }

    /// An error of Kura's.
    pub(crate) fn error(status: u16, code: &str) -> Self {
        let body = format!(r#"{{"errors":[{{"code":"{code}","message":"M"}}]}}"#);
        Self::json(status, &body)
    }

    pub(crate) fn redirect(status: u16, location: &str) -> Self {
        Self {
            location: Some(location.to_owned()),
            ..Self::empty(status)
        }
    }

    fn of(status: u16, body: &impl Serialize) -> Self {
        Self::json(status, &serde_json::to_string(body).expect("JSON"))
    }
}

/// A server that lives as long as the test process.
pub(crate) struct Server(SocketAddr);

impl Server {
    pub(crate) fn start(answer: impl Fn(Request) -> Answer + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listen");
        let address = listener.local_addr().expect("an address");
        let answer = Arc::new(answer);
        thread::spawn(move || {
            for connection in listener.incoming() {
                let mut connection = connection.expect("a connection");
                let answer = Arc::clone(&answer);
                thread::spawn(move || {
                    // Nothing, when the client left in the middle.
                    if let Some(request) = read(&connection) {
                        write(&mut connection, &answer(request));
                    }
                });
            }
        });
        Self(address)
    }

    pub(crate) fn url(&self) -> String {
        format!("http://{}", self.0)
    }
}

/// An address where nothing listens. The system gives this port to nobody, so
/// no other test gets it either.
pub(crate) fn closed() -> String {
    "http://127.0.0.1:9".to_owned()
}

fn read(connection: &TcpStream) -> Option<Request> {
    let mut reader = BufReader::new(connection);
    let mut line = || {
        let mut line = String::new();
        reader.read_line(&mut line).expect("a line");
        line.trim_end().to_owned()
    };
    let path = line().split(' ').nth(1).expect("a path").to_owned();
    let (mut key, mut length) = (None, 0_u64);
    loop {
        let header = line();
        let Some((name, value)) = header.split_once(": ") else {
            break;
        };
        match name.to_ascii_lowercase().as_str() {
            "authorization" => key = value.strip_prefix("Bearer ").map(ToOwned::to_owned),
            "content-length" => length = value.parse().expect("a length"),
            _ => {}
        }
    }
    let mut sent = reader.take(length);
    let (mut body, mut content) = (Vec::new(), None);
    if path.starts_with("/api/v1/assets?") {
        let mut hasher = blake3::Hasher::new();
        hasher.update_reader(&mut sent).ok()?;
        content = Some((hasher.finalize().into(), length));
    } else {
        sent.read_to_end(&mut body).ok()?;
    }
    (sent.limit() == 0).then_some(Request {
        path,
        key,
        body,
        content,
    })
}

fn write(connection: &mut TcpStream, answer: &Answer) {
    let Answer {
        status,
        location,
        body,
    } = answer;
    if *status == 0 {
        return;
    }
    let location = match location {
        Some(location) => format!("location: {location}\r\n"),
        None => String::new(),
    };
    let length = body.len();
    // The client may have left.
    let _ = write!(
        connection,
        "HTTP/1.1 {status} X\r\nconnection: close\r\ncontent-length: {length}\r\n{location}\r\n{body}"
    );
}

/// A Kura whose only user is its owner, Ana. Every password but `wrong` is
/// hers.
pub(crate) struct Kura {
    server: Server,
    state: Arc<State>,
}

struct State {
    keys: Mutex<Vec<String>>,
    requests: AtomicUsize,
    bulk_requests: AtomicUsize,
    /// Every key it was sent.
    seen: Mutex<Vec<String>>,
    library: Mutex<HashMap<ContentHash, (Id, ExistenceState)>>,
    uploads: Mutex<Vec<Upload>>,
    /// The name of each upload it was sent, refused ones included.
    attempts: Mutex<Vec<String>>,
    albums: Mutex<Vec<Album>>,
    scripts: Mutex<HashMap<String, VecDeque<Script>>>,
    /// The file whose next upload gets no answer, though it is taken.
    lost: Mutex<Option<String>>,
    /// Artificial delay per upload (used when testing upload concurrency).
    upload_delay: Mutex<Duration>,
    /// The uploads it is answering now, and the most there ever were.
    busy: Mutex<(usize, usize)>,
}

/// What happens instead of an answer, which comes after it if there is none.
type Script = Box<dyn FnOnce() -> Option<Answer> + Send>;

/// An album, with the assets each request added to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Album {
    id: Id,
    pub(crate) name: String,
    pub(crate) added: Vec<Vec<Id>>,
}

/// An upload it took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Upload {
    pub(crate) id: Id,
    pub(crate) name: String,
    pub(crate) mtime: i64,
    pub(crate) tz: Option<String>,
    pub(crate) hash: ContentHash,
    pub(crate) size: u64,
}

impl Kura {
    pub(crate) fn with_keys<const N: usize>(keys: [&str; N]) -> Self {
        let state = Arc::new(State {
            keys: Mutex::new(keys.map(ToOwned::to_owned).into()),
            requests: AtomicUsize::new(0),
            bulk_requests: AtomicUsize::new(0),
            seen: Mutex::default(),
            library: Mutex::default(),
            uploads: Mutex::default(),
            busy: Mutex::default(),
            attempts: Mutex::default(),
            albums: Mutex::default(),
            scripts: Mutex::default(),
            lost: Mutex::default(),
            upload_delay: Mutex::new(Duration::ZERO),
        });
        let server = Server::start({
            let state = Arc::clone(&state);
            move |request| state.answer(&request)
        });
        Self { server, state }
    }

    pub(crate) fn url(&self) -> String {
        self.server.url()
    }

    /// The valid keys, oldest first.
    pub(crate) fn keys(&self) -> Vec<String> {
        self.state.keys.lock().expect("lock").clone()
    }

    /// The uploads it took, by name.
    pub(crate) fn uploads(&self) -> Vec<Upload> {
        let mut uploads = self.state.uploads.lock().expect("lock").clone();
        uploads.sort_by(|a, b| a.name.cmp(&b.name));
        uploads
    }

    /// Their names.
    pub(crate) fn names(&self) -> Vec<String> {
        let uploads = self.uploads();
        uploads.into_iter().map(|upload| upload.name).collect()
    }

    /// The most uploads it ever had at once.
    pub(crate) fn most_at_once(&self) -> usize {
        self.state.busy.lock().expect("lock").1
    }

    /// Puts a content in its trash.
    pub(crate) fn trash(&self, content: &[u8]) {
        let hash = blake3::hash(content).into();
        let mut library = self.state.library.lock().expect("lock");
        library.insert(hash, (Id::generate(), ExistenceState::InTrash));
    }

    /// Puts a content in its library, and gives its asset.
    pub(crate) fn has(&self, content: &[u8]) -> Id {
        let id = Id::generate();
        let mut library = self.state.library.lock().expect("lock");
        let hash = blake3::hash(content).into();
        library.insert(hash, (id, ExistenceState::Present));
        id
    }

    pub(crate) fn create_album(&self, name: &str) {
        self.state.create_album(name);
    }

    pub(crate) fn delete_albums(&self) {
        self.state.albums.lock().expect("lock").clear();
    }

    pub(crate) fn albums(&self) -> Vec<Album> {
        self.state.albums.lock().expect("lock").clone()
    }

    /// The name of each upload it was sent, refused ones included, sorted.
    pub(crate) fn attempts(&self) -> Vec<String> {
        let mut attempts = self.state.attempts.lock().expect("lock").clone();
        attempts.sort();
        attempts
    }

    /// Answers this once to the next request with that path, or to the next
    /// upload of a file with that name.
    pub(crate) fn answer_next(&self, what: &str, answer: Answer) {
        self.script(what, move || Some(answer));
    }

    /// Does this before it answers the next request with that path, or the
    /// next upload of a file with that name.
    pub(crate) fn before_next(&self, what: &str, act: impl FnOnce() + Send + 'static) {
        self.script(what, move || {
            act();
            None
        });
    }

    /// Takes the next upload of a file with that name, and breaks the
    /// connection before it says so.
    pub(crate) fn lose_answer_to(&self, name: &str) {
        *self.state.lost.lock().expect("lock") = Some(name.to_owned());
    }

    fn script(&self, what: &str, script: impl FnOnce() -> Option<Answer> + Send + 'static) {
        let mut scripts = self.state.scripts.lock().expect("lock");
        let scripts = scripts.entry(what.to_owned()).or_default();
        scripts.push_back(Box::new(script));
    }

    /// Sets an artificial delay on each upload so concurrency tests can observe overlap.
    pub(crate) fn set_upload_delay(&self, delay: Duration) {
        *self.state.upload_delay.lock().expect("lock") = delay;
    }

    /// How many `/api/v1/assets/bulk` requests have been answered.
    pub(crate) fn bulk_requests(&self) -> usize {
        self.state.bulk_requests.load(Ordering::Acquire)
    }

    pub(crate) fn requests(&self) -> usize {
        self.state.requests.load(Ordering::Relaxed)
    }

    /// Whether it was ever sent `key`.
    pub(crate) fn saw(&self, key: &str) -> bool {
        let seen = self.state.seen.lock().expect("lock");
        seen.iter().any(|sent| sent == key)
    }
}

impl State {
    fn run_script(&self, what: &str) -> Option<Answer> {
        let mut scripts = self.scripts.lock().expect("lock");
        let script = scripts.get_mut(what)?.pop_front()?;
        drop(scripts);
        script()
    }

    fn create_album(&self, name: &str) -> AlbumItem {
        let id = Id::generate();
        self.albums.lock().expect("lock").push(Album {
            id,
            name: name.to_owned(),
            added: Vec::new(),
        });
        album(id, name)
    }

    fn list_albums(&self) -> Answer {
        let albums = self.albums.lock().expect("lock");
        let items = albums.iter().map(|it| album(it.id, &it.name)).collect();
        Answer::of(200, &AlbumList { items })
    }

    fn add_to_album(&self, request: &Request) -> Answer {
        let bulk: BulkRequest = serde_json::from_slice(&request.body).expect("a request");
        assert_eq!(bulk.action, BulkAction::AlbumAdd, "the action");
        assert!(bulk.ids.len() <= 1000, "{}", bulk.ids.len());
        let library = self.library.lock().expect("lock");
        let present: Vec<_> = library
            .values()
            .filter(|(_, state)| *state == ExistenceState::Present)
            .map(|(id, _)| *id)
            .collect();
        let mut albums = self.albums.lock().expect("lock");
        let album = albums.iter_mut().find(|album| Some(album.id) == bulk.album);
        let answer = match album {
            Some(album) if bulk.ids.iter().all(|id| present.contains(id)) => {
                album.added.push(bulk.ids);
                Answer::empty(204)
            }
            _ => Answer::empty(404),
        };
        self.bulk_requests.fetch_add(1, Ordering::Release);
        answer
    }

    fn exists(&self, request: &Request) -> Answer {
        let asked: ExistsRequest = serde_json::from_slice(&request.body).expect("hashes");
        assert!(asked.hashes.len() <= 1000, "{}", asked.hashes.len());
        let library = self.library.lock().expect("lock");
        let items = asked.hashes.into_iter().map(|hash| {
            let asset = library.get(&hash);
            Existence {
                state: asset.map_or(ExistenceState::Missing, |(_, state)| *state),
                asset_id: asset.map(|(id, _)| id.to_string()),
                hash,
            }
        });
        Answer::of(
            200,
            &Existences {
                items: items.collect(),
            },
        )
    }

    /// Takes an upload after a moment, a very long one when its name is
    /// `slow.jpg`.
    fn upload(&self, request: &Request) -> Answer {
        let (_, query) = request.path.split_once('?').expect("a query");
        let mut fields: HashMap<&str, String> = query
            .split('&')
            .map(|field| field.split_once('=').expect("a value"))
            .map(|(name, value)| (name, percent_decode_str(value).decode_utf8()))
            .map(|(name, value)| (name, value.expect("UTF-8").into_owned()))
            .collect();
        let mut field = |name| fields.remove(name);
        let (hash, size) = request.content.clone().expect("a content");
        let upload = Upload {
            id: Id::generate(),
            name: field("filename").expect("a name"),
            mtime: field("mtime").expect("a time").parse().expect("a number"),
            tz: field("tz"),
            hash,
            size,
        };
        let attempt = upload.name.clone();
        self.attempts.lock().expect("lock").push(attempt);
        if let Some(answer) = self.run_script(&upload.name) {
            return answer;
        }
        if field("hash").expect("a hash") != upload.hash.as_str() {
            return Answer::error(400, "asset.hash_mismatch");
        }
        {
            let (now, most) = &mut *self.busy.lock().expect("lock");
            *now += 1;
            *most = (*most).max(*now);
        }
        let delay = if upload.name == "slow.jpg" {
            Duration::from_secs(60)
        } else {
            *self.upload_delay.lock().expect("lock")
        };
        if !delay.is_zero() {
            thread::sleep(delay);
        }
        self.busy.lock().expect("lock").0 -= 1;
        let mut library = self.library.lock().expect("lock");
        if let Some((id, state)) = library.get(&upload.hash) {
            let code = match state {
                ExistenceState::InTrash => "asset.duplicate_in_trash",
                _ => "asset.duplicate",
            };
            let body =
                format!(r#"{{"errors":[{{"code":"{code}","message":"M","asset_id":"{id}"}}]}}"#);
            return Answer::json(409, &body);
        }
        library.insert(upload.hash.clone(), (upload.id, ExistenceState::Present));
        let answer = format!(
            r#"{{"id":"{}","captured_at":"2026-01-01T00:00:00.000","width":1,"height":1,"type":"photo","state":"processing"}}"#,
            upload.id
        );
        let is_lost = {
            let mut lost = self.lost.lock().expect("lock");
            lost.take_if(|name| *name == upload.name).is_some()
        };
        self.uploads.lock().expect("lock").push(upload);
        if is_lost {
            return Answer::cut();
        }
        Answer::json(201, &answer)
    }

    fn answer(&self, request: &Request) -> Answer {
        let count = self.requests.fetch_add(1, Ordering::Relaxed);
        let mut keys = self.keys.lock().expect("lock");
        if request.path == "/api/v1/auth/login" {
            let login: LoginRequest = serde_json::from_slice(&request.body).expect("a login");
            assert_eq!(login.kind, TokenKind::ApiKey, "the kind of token");
            assert!(login.name.is_some_and(|name| !name.is_empty()), "no name");
            if login.password == "wrong" {
                let body = r#"{"errors":[{"code":"auth.invalid_credentials","message":"M"}]}"#;
                return Answer::json(401, body);
            }
            let secret = format!("{count:064x}");
            keys.push(secret.clone());
            return Answer::of(201, &LoginKey { secret });
        }
        let key = request.key.clone().unwrap_or_default();
        self.seen.lock().expect("lock").push(key.clone());
        if !keys.contains(&key) {
            return Answer::empty(401);
        }
        drop(keys);
        if request.content.is_some() {
            return self.upload(request);
        }
        if let Some(answer) = self.run_script(&request.path) {
            return answer;
        }
        match request.path.as_str() {
            "/api/v1/assets/exists" => self.exists(request),
            "/api/v1/assets/bulk" => self.add_to_album(request),
            "/api/v1/albums" if request.body.is_empty() => self.list_albums(),
            "/api/v1/albums" => {
                let AlbumName { name } = serde_json::from_slice(&request.body).expect("a name");
                Answer::of(201, &self.create_album(&name))
            }
            "/api/v1/auth/logout" => {
                let mut keys = self.keys.lock().expect("lock");
                keys.retain(|valid| *valid != key);
                Answer::empty(204)
            }
            "/api/v1/me" => Answer::of(
                200,
                &Me {
                    name: "Ana".to_owned(),
                    is_owner: true,
                },
            ),
            "/api/v1/server" => Answer::of(
                200,
                &About {
                    version: env!("CARGO_PKG_VERSION").to_owned(),
                    max_upload_size: MAX_UPLOAD_SIZE,
                    uploads_per_user: u32::try_from(UPLOADS_PER_USER).expect("a small number"),
                    trash_retention_days: 30,
                },
            ),
            _ => Answer::empty(404),
        }
    }
}

/// An album of Ana's as the list shows it.
fn album(id: Id, name: &str) -> AlbumItem {
    AlbumItem {
        id: id.to_string(),
        name: name.to_owned(),
        owner: AlbumOwner {
            id: Id::generate().to_string(),
            name: "Ana".to_owned(),
        },
        item_count: 0,
        first_captured_at: None,
        last_captured_at: None,
        cover: None,
        changed_at: String::new(),
        owned: true,
    }
}
