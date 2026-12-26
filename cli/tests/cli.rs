//! `kura-cli` itself, against a server that answers what each test needs.

mod server;
mod upload;
mod watch;

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{self, Command},
    sync::atomic::{AtomicU32, Ordering},
};

use server::{Answer, Kura, Server};

const KEY: &str = "00000000000000000000000000000000000000000000000000000000000000aa";

/// A user of this machine, with an empty home.
struct Home(PathBuf);

struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Home {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let path =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("home-{}-{count}", process::id()));
        fs::create_dir_all(&path).expect("a home");
        Self(path)
    }

    /// Where the credentials are stored.
    fn file(&self) -> PathBuf {
        let folder = if cfg!(target_os = "macos") {
            "Library/Application Support/kura-cli"
        } else {
            "kura-cli"
        };
        self.0.join(folder).join("config.toml")
    }

    /// As a sign-in leaves it.
    fn store(&self, url: &str, key: &str) {
        self.write(&format!("url = {url:?}\nkey = {key:?}\n"));
    }

    fn write(&self, text: &str) {
        let file = self.file();
        fs::create_dir_all(file.parent().expect("a folder")).expect("the folder");
        fs::write(file, text).expect("the file");
    }

    /// Writes a photo at `path`, whose content depends on `seed`.
    fn photo(&self, path: &str, seed: u8) -> Vec<u8> {
        let mut content = include_bytes!("../../backend/common/tests/fixtures/plain.jpg").to_vec();
        content.push(seed);
        self.add(path, &content);
        content
    }

    fn add(&self, path: impl AsRef<Path>, content: &[u8]) -> PathBuf {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().expect("a folder")).expect("the folder");
        fs::write(&path, content).expect("the file");
        path
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .envs(["HOME", "XDG_CONFIG_HOME", "APPDATA"].map(|name| (name, &self.0)))
            .env_remove("KURA_URL")
            .env_remove("KURA_API_KEY")
            // Which must not matter.
            .env("http_proxy", "http://127.0.0.1:9")
            .env("HTTP_PROXY", "http://127.0.0.1:9");
        command
    }

    fn run(&self, arguments: &[&str], variables: &[(&str, &str)]) -> Output {
        let output = self
            .command(env!("CARGO_BIN_EXE_kura-cli"))
            .args(arguments)
            .envs(variables.iter().copied())
            .stdin(process::Stdio::null())
            .output()
            .expect("kura-cli runs");
        let text = |bytes| String::from_utf8(bytes).expect("text");
        Output {
            code: output.status.code().expect("an exit code"),
            stdout: text(output.stdout),
            stderr: text(output.stderr),
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn status_shows_the_server_and_the_user() {
    let kura = Kura::with_keys([KEY]);
    let home = Home::new();
    home.store(&kura.url(), KEY);
    let output = home.run(&["status"], &[]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(
        output.stdout,
        format!(
            "Server:  {}\nVersion: {version}\nUser:    Ana (owner)\n",
            kura.url()
        )
    );
    assert_eq!(output.stderr, "");
}

#[test]
fn an_older_server_gets_a_warning() {
    let server = Server::start(|request| {
        Answer::json(
            200,
            if request.path == "/api/v1/server" {
                r#"{"version":"0.0.1","max_upload_size":1,"uploads_per_user":1,"trash_retention_days":1}"#
            } else {
                r#"{"name":"Ana","is_owner":false}"#
            },
        )
    });
    let home = Home::new();
    home.store(&server.url(), KEY);
    let folder = home.0.to_str().expect("text");
    for (arguments, shown) in [
        (&["status"][..], "User:    Ana\n"),
        (&["upload", folder], "0 uploaded, "),
    ] {
        let output = home.run(arguments, &[]);
        assert_eq!(output.code, 0, "{}", output.stderr);
        assert!(output.stdout.contains(shown), "{}", output.stdout);
        assert!(output.stderr.starts_with("warning: "), "{}", output.stderr);
    }
}

#[test]
fn logout_revokes_the_key_and_deletes_the_file() {
    let kura = Kura::with_keys([KEY, "other"]);
    let home = Home::new();
    home.store(&kura.url(), KEY);
    let output = home.run(&["logout"], &[]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_eq!(kura.keys(), ["other"]);
    assert!(!home.file().exists(), "the file stays");

    let output = home.run(&["logout"], &[]);
    assert_eq!(output.code, 1, "{}", output.stdout);
    assert!(output.stderr.contains("not signed in"), "{}", output.stderr);
}

#[test]
fn logout_of_a_key_already_revoked_deletes_the_file() {
    let kura = Kura::with_keys([]);
    let home = Home::new();
    home.store(&kura.url(), KEY);
    let output = home.run(&["logout"], &[]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert!(!home.file().exists(), "the file stays");
}

#[test]
fn logout_without_the_server_deletes_nothing_and_names_the_file() {
    let home = Home::new();
    let failing = Server::start(|_| Answer::empty(502));
    for url in [server::closed(), failing.url()] {
        home.store(&url, KEY);
        let output = home.run(&["logout"], &[]);
        assert_eq!(output.code, 1, "{url}: {}", output.stdout);
        let file = home.file();
        assert!(file.exists(), "{url}: the file is gone");
        let path = file.to_str().expect("text");
        assert!(output.stderr.contains(path), "{url}: {}", output.stderr);
    }
}

#[test]
fn each_failure_says_what_happened_and_what_to_do() {
    let error = |code: &str, extra: &str| {
        format!(r#"{{"errors":[{{"code":"{code}","message":"M"{extra}}}]}}"#)
    };
    let internal = error("server.internal", r#","request_id":"0193-ab""#);
    let other = error("some.code", "");
    for (status, body, shown) in [
        (
            401,
            String::new(),
            "sign in again with `kura-cli login http",
        ),
        (421, String::new(), "`lan_url`"),
        (404, "<html>".to_owned(), "check the address"),
        (200, "<html>".to_owned(), "check the address"),
        (502, String::new(), "may be stopped"),
        (500, internal, "request_id 0193-ab"),
        (403, other, "M (some.code)"),
    ] {
        let server = Server::start(move |_| Answer::json(status, &body));
        let home = Home::new();
        home.store(&server.url(), KEY);
        let output = home.run(&["status"], &[]);
        assert_eq!(output.code, 1, "{status}: {}", output.stdout);
        assert_eq!(output.stdout, "", "{status}");
        assert!(output.stderr.starts_with("error: "), "{}", output.stderr);
        assert!(output.stderr.contains(shown), "{status}: {}", output.stderr);
        assert!(!output.stderr.contains(KEY), "{}", output.stderr);
    }

    let home = Home::new();
    let url = server::closed();
    home.store(&url, KEY);
    let output = home.run(&["status"], &[]);
    assert_eq!(output.code, 1, "{}", output.stdout);
    let cannot = format!("cannot reach {url}: ");
    assert!(output.stderr.contains(&cannot), "{}", output.stderr);
}

#[test]
fn a_redirect_is_named_and_never_followed() {
    let target = Kura::with_keys([KEY]);
    for status in [301, 302, 303, 307, 308] {
        let location = format!("{}/api/v1/server?token=secret", target.url());
        let server = Server::start(move |_| Answer::redirect(status, &location));
        let home = Home::new();
        home.store(&server.url(), KEY);
        for command in ["status", "logout"] {
            let output = home.run(&[command], &[]);
            assert_eq!(output.code, 1, "{status} {command}: {}", output.stdout);
            let named = format!("redirects to {}/api/v1/server,", target.url());
            assert!(output.stderr.contains(&named), "{}", output.stderr);
        }
        assert!(home.file().exists(), "{status}: the file is gone");
    }
    assert_eq!(target.requests(), 0, "the redirect was followed");
}

#[test]
fn text_of_the_server_reaches_the_terminal_escaped() {
    let server = Server::start(|request| {
        Answer::json(
            200,
            if request.path == "/api/v1/server" {
                r#"{"version":"9\u001b]52;c;aGk=\u0007","max_upload_size":1,"uploads_per_user":1,"trash_retention_days":1}"#
            } else {
                r#"{"name":"A\u202ena\u009b2J\r\n","is_owner":false}"#
            },
        )
    });
    let home = Home::new();
    home.store(&server.url(), KEY);
    let output = home.run(&["status"], &[]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    for shown in [
        "Version: 9\\x1b]52;c;aGk=\\x07\n",
        "User:    A\\u202ena\\x9b2J\\x0d\\x0a\n",
    ] {
        assert!(output.stdout.contains(shown), "{:?}", output.stdout);
    }

    let server = Server::start(|_| {
        Answer::json(
            409,
            r#"{"errors":[{"code":"a.b\u001b[2J","message":"\u001b[31mred"}]}"#,
        )
    });
    home.store(&server.url(), KEY);
    let output = home.run(&["status"], &[]);
    assert!(
        output.stderr.contains("\\x1b[31mred (a.b\\x1b[2J)"),
        "{:?}",
        output.stderr
    );
    assert!(!output.stderr.contains('\x1b'), "{:?}", output.stderr);
}

#[test]
fn the_variables_take_the_place_of_the_file() {
    let stored = Kura::with_keys([KEY]);
    let other = Kura::with_keys(["other"]);
    let home = Home::new();
    home.store(&stored.url(), KEY);
    let url = other.url();
    let both = [("KURA_URL", url.as_str()), ("KURA_API_KEY", "other")];

    let output = home.run(&["status"], &both);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert!(output.stdout.contains(&url), "{}", output.stdout);

    let revoked = [("KURA_URL", url.as_str()), ("KURA_API_KEY", "gone")];
    let output = home.run(&["status"], &revoked);
    assert_eq!(output.code, 1, "{}", output.stdout);
    assert!(output.stderr.contains("KURA_API_KEY"), "{}", output.stderr);

    let asked = other.requests();
    for variables in [&both[..1], &both[1..], &both[..]] {
        for command in [
            &["status"][..],
            &["logout"],
            &["login", &url],
            &["login", &url, "--key"],
        ] {
            if variables.len() == 2 && command == ["status"] {
                continue;
            }
            let output = home.run(command, variables);
            assert_eq!(output.code, 1, "{variables:?} {command:?}");
            assert!(output.stderr.contains(" set"), "{}", output.stderr);
        }
    }
    assert_eq!(
        other.requests(),
        asked,
        "a refused command asked the server"
    );
    assert_eq!(stored.requests(), 0, "the stored key was used");
    assert!(home.file().exists(), "the file is gone");
}

#[test]
fn a_broken_file_is_named_and_its_key_never_shown() {
    let home = Home::new();
    for text in [
        format!("url = \"https://photos.example.com\"\nkey = \"{KEY}\n"),
        format!("url = \"photos.example.com\"\nkey = \"{KEY}\"\n"),
        format!("url = \"https://photos.example.com\"\nkey = \"{KEY} {KEY}\"\n"),
        format!("url = \"https://photos.example.com\"\nkey = [\"{KEY}\"]\n"),
        format!("key = \"{KEY}\"\n"),
    ] {
        home.write(&text);
        let output = home.run(&["status"], &[]);
        assert_eq!(output.code, 1, "{text}");
        assert!(output.stderr.contains("config.toml"), "{}", output.stderr);
        assert!(!output.stderr.contains(KEY), "{}", output.stderr);
    }
}

#[test]
fn wrong_usage_exits_with_2() {
    let home = Home::new();
    for arguments in [
        &[][..],
        &["upload-everything"],
        &["login"],
        &["login", "photos.example.com"],
        &["login", "https://ana:hunter2@photos.example.com"],
        &["login", "https://photos.example.com/login"],
        &["status", "--key"],
        &["upload"],
        &["upload", ".", "--ignore", "a[b"],
        &["upload", ".", "--concurrency", "0"],
    ] {
        let output = home.run(arguments, &[]);
        assert_eq!(output.code, 2, "{arguments:?}: {}", output.stderr);
        assert!(!output.stderr.contains("hunter2"), "{}", output.stderr);
    }
    let output = home.run(&["--version"], &[]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    let version = concat!("kura-cli ", env!("CARGO_PKG_VERSION"), "\n");
    assert_eq!(output.stdout, version);
}

#[test]
fn signing_in_without_a_terminal_points_to_the_variables() {
    let kura = Kura::with_keys([KEY]);
    let home = Home::new();
    let output = home.run(&["login", &kura.url()], &[]);
    assert_eq!(output.code, 1, "{}", output.stdout);
    assert!(output.stderr.contains("KURA_API_KEY"), "{}", output.stderr);
    assert_eq!(kura.requests(), 0, "nothing was typed");
}

/// Signing in asks in a terminal, which util-linux's `script` gives.
#[cfg(target_os = "linux")]
mod terminal {
    use std::{
        io::{Read, Write},
        os::unix::fs::PermissionsExt,
        process::{ChildStdout, Stdio},
        thread,
        time::Duration,
    };

    use super::*;

    const PASSWORD: &str = "correct horse battery staple";

    /// Runs `kura-cli` in a terminal and types each answer at its prompt. Gives
    /// the exit code and all the terminal showed.
    fn typed(home: &Home, arguments: &str, answers: &[(&str, &str)]) -> (i32, String) {
        let line = format!("{} {arguments}", env!("CARGO_BIN_EXE_kura-cli"));
        let mut child = home
            .command("script")
            .args(["--quiet", "--return", "--command", &line, "/dev/null"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("script runs");
        let mut stdin = child.stdin.take().expect("stdin");
        let mut stdout = child.stdout.take().expect("stdout");
        let mut shown = String::new();
        for (prompt, answer) in answers {
            if !read_until(&mut stdout, &mut shown, prompt) {
                break;
            }
            // The terminal stops its echo right after the prompt.
            thread::sleep(Duration::from_millis(300));
            writeln!(stdin, "{answer}").expect("type");
        }
        stdout.read_to_string(&mut shown).expect("the rest");
        let status = child.wait().expect("the end");
        (status.code().expect("an exit code"), shown)
    }

    /// Whether `prompt` came before the end.
    fn read_until(stdout: &mut ChildStdout, shown: &mut String, prompt: &str) -> bool {
        let mut byte = [0];
        while !shown.ends_with(prompt) {
            if stdout.read(&mut byte).expect("read") == 0 {
                return false;
            }
            shown.push(char::from(byte[0]));
        }
        true
    }

    #[test]
    fn an_upload_shows_its_progress() {
        let kura = Kura::with_keys([KEY]);
        let home = Home::new();
        home.store(&kura.url(), KEY);
        home.photo("photos/a.jpg", 1);
        let folder = home.0.join("photos");
        let (code, shown) = typed(&home, &format!("upload {}", folder.display()), &[]);
        assert_eq!(code, 0, "{shown}");
        assert!(shown.contains("\rFiles done: 0, sent: 0."), "{shown:?}");
        // Covered before anything else is written.
        let covered = format!(
            "\r{}\rUploaded: ",
            " ".repeat("Files done: 0, sent: 0.0 kB".len())
        );
        assert!(shown.contains(&covered), "{shown:?}");
        assert!(!shown.contains('\x1b'), "{shown:?}");
    }

    fn login(home: &Home, url: &str, password: &str) -> (i32, String) {
        typed(
            home,
            &format!("login {url}"),
            &[("User name: ", "Ana"), ("Password: ", password)],
        )
    }

    fn login_with_key(home: &Home, url: &str, key: &str) -> (i32, String) {
        typed(home, &format!("login {url} --key"), &[("API key: ", key)])
    }

    #[test]
    fn signing_in_stores_only_a_key_for_this_user_alone() {
        let kura = Kura::with_keys([]);
        let home = Home::new();
        let (code, shown) = login(&home, &kura.url(), PASSWORD);
        assert_eq!(code, 0, "{shown}");
        assert!(shown.contains("as Ana"), "{shown}");
        assert!(!shown.contains(PASSWORD), "the password was shown: {shown}");
        assert!(!shown.contains("warning"), "loopback: {shown}");

        let keys = kura.keys();
        assert_eq!(keys.len(), 1, "{keys:?}");
        assert!(!shown.contains(&keys[0]), "the key was shown: {shown}");
        let text = fs::read_to_string(home.file()).expect("the file");
        assert_eq!(
            text,
            format!("url = {:?}\nkey = {:?}\n", kura.url(), keys[0])
        );
        let mode = fs::metadata(home.file())
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(home.run(&["status"], &[]).code, 0);
        let folder = home.file();
        let folder = fs::read_dir(folder.parent().expect("a folder")).expect("the folder");
        assert_eq!(folder.count(), 1, "something else was left");
    }

    #[test]
    fn signing_in_again_leaves_one_key() {
        let kura = Kura::with_keys(["of the web"]);
        let home = Home::new();
        for _ in 0..2 {
            let (code, shown) = login(&home, &kura.url(), PASSWORD);
            assert_eq!(code, 0, "{shown}");
        }
        let keys = kura.keys();
        assert_eq!(keys.len(), 2, "{keys:?}");
        let text = fs::read_to_string(home.file()).expect("the file");
        assert!(text.contains(&keys[1]), "{text}");
    }

    #[test]
    fn a_new_server_never_gets_the_key_of_the_previous_one() {
        let (first, second) = (Kura::with_keys([KEY]), Kura::with_keys([]));
        let home = Home::new();
        home.store(&first.url(), KEY);
        let (code, shown) = login(&home, &second.url(), PASSWORD);
        assert_eq!(code, 0, "{shown}");
        assert!(first.keys().is_empty(), "the old key is still valid");
        assert!(!second.saw(KEY), "it went to the other server");
        assert!(!first.saw(&second.keys()[0]), "the new one went to the old");
    }

    #[test]
    fn a_key_that_cannot_be_revoked_is_a_warning() {
        let kura = Kura::with_keys([]);
        let home = Home::new();
        let gone = server::closed();
        home.store(&gone, KEY);
        let (code, shown) = login(&home, &kura.url(), PASSWORD);
        assert_eq!(code, 0, "{shown}");
        assert!(shown.contains("warning: the previous key"), "{shown}");
        assert!(shown.contains(&gone), "{shown}");
        assert_eq!(home.run(&["status"], &[]).code, 0);
    }

    #[test]
    fn a_new_key_that_cannot_be_stored_is_revoked() {
        let kura = Kura::with_keys([]);
        let home = Home::new();
        // A file where the folder goes.
        fs::write(home.0.join("kura-cli"), "").expect("the file");
        let (code, shown) = login(&home, &kura.url(), PASSWORD);
        assert_eq!(code, 1, "{shown}");
        assert!(kura.keys().is_empty(), "a key nobody knows of is left");
    }

    #[test]
    fn a_pasted_key_is_checked_before_it_is_stored() {
        let kura = Kura::with_keys([KEY, "previous"]);
        let home = Home::new();
        home.store(&kura.url(), "previous");
        let (code, shown) = login_with_key(&home, &kura.url(), "wrong");
        assert_eq!(code, 1, "{shown}");
        assert!(shown.contains("does not accept the key"), "{shown}");
        assert_eq!(kura.keys(), [KEY, "previous"]);

        let (code, shown) = login_with_key(&home, &kura.url(), KEY);
        assert_eq!(code, 0, "{shown}");
        assert!(shown.contains("as Ana"), "{shown}");
        assert!(!shown.contains(KEY), "the key was shown: {shown}");
        assert_eq!(kura.keys(), [KEY]);

        // The stored one again.
        let (code, shown) = login_with_key(&home, &kura.url(), KEY);
        assert_eq!(code, 0, "{shown}");
        assert_eq!(kura.keys(), [KEY]);
    }

    #[test]
    fn a_refused_sign_in_says_why_and_changes_nothing() {
        let kura = Kura::with_keys([KEY]);
        let home = Home::new();
        home.store(&kura.url(), KEY);
        let (code, shown) = login(&home, &kura.url(), "wrong");
        assert_eq!(code, 1, "{shown}");
        assert!(shown.contains("wrong user name or password"), "{shown}");

        for (status, code, extra, expected) in [
            (
                429,
                "auth.too_many_attempts",
                ",\"retry_after\":30",
                "wait 30 s",
            ),
            (429, "auth.locked", ",\"retry_after\":900", "wait 15 min"),
            (429, "auth.busy", ",\"retry_after\":2", "wait 2 s"),
            (409, "token.limit_reached", "", "Devices and keys"),
            (400, "request.invalid", "", "M (request.invalid)"),
        ] {
            let body = format!(r#"{{"errors":[{{"code":"{code}","message":"M"{extra}}}]}}"#);
            let server = Server::start(move |_| Answer::json(status, &body));
            let (exit, shown) = login(&home, &server.url(), PASSWORD);
            assert_eq!(exit, 1, "{code}: {shown}");
            assert!(shown.contains(expected), "{code}: {shown}");
            assert!(!shown.contains(PASSWORD), "{code}: {shown}");
        }
        assert_eq!(kura.keys(), [KEY]);
        assert_eq!(home.run(&["status"], &[]).code, 0);
    }

    #[test]
    fn a_password_never_follows_a_redirect() {
        let target = Kura::with_keys([]);
        let location = format!("{}/api/v1/auth/login", target.url());
        let server = Server::start(move |_| Answer::redirect(307, &location));
        let home = Home::new();
        let (code, shown) = login(&home, &server.url(), PASSWORD);
        assert_eq!(code, 1, "{shown}");
        assert!(shown.contains(&target.url()), "{shown}");
        assert_eq!(target.requests(), 0, "the redirect was followed");
    }

    #[test]
    fn plain_http_to_another_machine_gets_a_warning() {
        let home = Home::new();
        // Refused before anything is sent: nothing answers there.
        let (code, shown) = login(&home, "http://0.0.0.0:9", PASSWORD);
        assert_eq!(code, 1, "{shown}");
        assert!(
            shown.contains("warning: http:// is not encrypted"),
            "{shown}"
        );
    }
}
