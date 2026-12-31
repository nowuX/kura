//! `kura-cli upload --watch`.

use super::{Home, KEY, server};

#[test]
fn what_it_cannot_watch_is_refused() {
    let home = Home::new();
    home.store(&server::closed(), KEY);
    home.photo("photos/a.jpg", 1);
    let [folder, file, missing] = ["photos", "photos/a.jpg", "none"].map(|path| {
        home.0
            .join(path)
            .into_os_string()
            .into_string()
            .expect("text")
    });
    let (folder, file, missing) = (folder.as_str(), file.as_str(), missing.as_str());
    for (arguments, code, shown) in [
        (&[folder, "--watch", "--dry-run"][..], 2, "--dry-run"),
        (&[folder, folder, "--watch"], 2, "single folder"),
        (&[folder, "--poll", "5"], 2, "--watch"),
        (&[folder, "--watch", "--poll", "4"], 2, "5..=86400"),
        (&[folder, "--watch", "--poll", "86401"], 2, "5..=86400"),
        (&[file, "--watch"], 1, "not a folder"),
        (&[missing, "--watch"], 1, "none: "),
    ] {
        let output = home.run(&[&["upload"], arguments].concat(), &[]);
        assert_eq!(output.code, code, "{arguments:?}: {}", output.stderr);
        assert!(output.stderr.contains(shown), "{}", output.stderr);
    }
}

/// With signals, to end it as its user does.
mod watching {
    use std::{
        process::{Child, Command, Stdio},
        thread,
        time::{Duration, Instant},
    };

    use super::*;
    use crate::{Kura, fs, server::Answer};

    /// A `--watch` of the folder `photos`, written as a relative path.
    struct Watching(Option<Child>);

    struct Ended {
        code: Option<i32>,
        stdout: String,
        stderr: String,
    }

    impl Watching {
        fn start(home: &Home, flags: &[&str]) -> Self {
            fs::create_dir_all(home.0.join("photos")).expect("the folder");
            let child = home
                .command(env!("CARGO_BIN_EXE_kura-cli"))
                .current_dir(&home.0)
                .args(["upload", "photos", "--watch"])
                .args(flags)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("kura-cli runs");
            Self(Some(child))
        }

        fn signal(self, signal: &str) -> Ended {
            let id = self.0.as_ref().expect("it runs").id().to_string();
            let sent = Command::new("kill").args([signal, &id]).status();
            assert!(sent.expect("kill runs").success(), "not running");
            self.end()
        }

        fn end(mut self) -> Ended {
            let mut child = self.0.take().expect("it runs");
            wait_until("it ends", || child.try_wait().expect("a state").is_some());
            let output = child.wait_with_output().expect("the end");
            let text = |bytes| String::from_utf8(bytes).expect("text");
            Ended {
                code: output.status.code(),
                stdout: text(output.stdout),
                stderr: text(output.stderr),
            }
        }
    }

    impl Drop for Watching {
        /// When a test fails.
        fn drop(&mut self) {
            if let Some(child) = &mut self.0 {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    fn wait_until(what: &str, mut is_so: impl FnMut() -> bool) {
        let start = Instant::now();
        while !is_so() {
            assert!(start.elapsed() < Duration::from_secs(40), "never: {what}");
            thread::sleep(Duration::from_millis(15));
        }
    }

    fn signed_in() -> (Kura, Home) {
        let kura = Kura::with_keys([KEY]);
        let home = Home::new();
        home.store(&kura.url(), KEY);
        (kura, home)
    }

    #[test]
    fn what_arrives_is_uploaded_until_it_is_told_to_end() {
        what_arrives_is_uploaded(&[]);
    }

    #[test]
    fn without_events_the_same_is_uploaded() {
        what_arrives_is_uploaded(&["--poll", "5"]);
    }

    fn what_arrives_is_uploaded(flags: &[&str]) {
        let (kura, home) = signed_in();
        home.photo("photos/a.jpg", 1);
        let watching = Watching::start(&home, &[flags, &["--album", "Phone"]].concat());
        let is_in_album = |count| {
            move |kura: &Kura| {
                let albums = kura.albums();
                albums
                    .iter()
                    .flat_map(|album| &album.added)
                    .flatten()
                    .count()
                    == count
            }
        };
        wait_until("the first one", || is_in_album(1)(&kura));
        // A new one, and another content of the one it had.
        home.photo("photos/b.jpg", 2);
        home.photo("photos/a.jpg", 3);
        wait_until("the next ones", || is_in_album(3)(&kura));
        assert_eq!(kura.names(), ["a.jpg", "a.jpg", "b.jpg"], "{flags:?}");

        let ended = watching.signal("-TERM");
        assert_eq!(ended.code, Some(0), "{}", ended.stderr);
        assert_eq!(ended.stderr, "", "{flags:?}");
        assert!(
            ended.stdout.starts_with("Watching photos\n"),
            "{}",
            ended.stdout
        );
        let summary = "3 uploaded, 0 already present, 0 in the trash, 0 skipped, 0 failed\n";
        assert!(ended.stdout.ends_with(summary), "{}", ended.stdout);
        assert_eq!(kura.albums().len(), 1, "{:?}", kura.albums());
    }

    #[test]
    fn a_server_that_is_down_or_full_is_waited_for() {
        let (kura, home) = signed_in();
        home.photo("photos/a.jpg", 1);
        // Down when it starts, and full later.
        kura.answer_next("/api/v1/server", Answer::empty(502));
        kura.answer_next("/api/v1/server", Answer::cut());
        kura.answer_next("a.jpg", Answer::error(507, "server.storage_full"));
        kura.answer_next("a.jpg", Answer::empty(503));
        let watching = Watching::start(&home, &[]);
        wait_until("the upload", || kura.names() == ["a.jpg"]);
        assert_eq!(kura.attempts().len(), 3, "{:?}", kura.attempts());
        // For the answer to arrive.
        thread::sleep(Duration::from_millis(300));
        let ended = watching.signal("-INT");
        assert_eq!(ended.code, Some(0), "{}", ended.stderr);
        assert!(ended.stdout.contains("\n1 uploaded, "), "{}", ended.stdout);
        // Once for each time.
        let warnings: Vec<_> = ended.stderr.lines().collect();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[1].contains("no space left"), "{warnings:?}");
    }

    #[test]
    fn an_album_deleted_meanwhile_is_created_again() {
        let (kura, home) = signed_in();
        home.photo("photos/a.jpg", 1);
        let watching = Watching::start(&home, &["--album", "Phone"]);
        wait_until("the first one", || {
            kura.albums().iter().any(|album| album.added.len() == 1)
        });
        kura.delete_albums();
        home.photo("photos/b.jpg", 2);
        wait_until("b.jpg tried to add to deleted album", || {
            kura.bulk_requests() >= 2
        });
        home.photo("photos/c.jpg", 3);
        wait_until("c.jpg added to recreated album", || {
            kura.albums().iter().any(|album| album.added.len() == 1)
        });
        let albums = kura.albums();
        assert_eq!(albums.len(), 1, "{albums:?}");
        assert_eq!(albums[0].added.len(), 1, "{albums:?}");
        let ended = watching.signal("-TERM");
        assert_eq!(ended.code, Some(0), "{}", ended.stderr);
        assert!(
            ended.stderr.contains("not added to the album"),
            "{}",
            ended.stderr
        );
    }

    #[test]
    fn a_key_that_is_revoked_ends_it() {
        let (kura, home) = signed_in();
        home.photo("photos/a.jpg", 1);
        let watching = Watching::start(&home, &[]);
        wait_until("the first one", || kura.names() == ["a.jpg"]);
        kura.answer_next("/api/v1/assets/exists", Answer::empty(401));
        home.photo("photos/b.jpg", 2);
        let ended = watching.end();
        assert_eq!(ended.code, Some(1), "{}", ended.stdout);
        assert!(ended.stderr.contains("sign in again"), "{}", ended.stderr);
        assert!(ended.stdout.contains("1 uploaded, "), "{}", ended.stdout);
        assert!(ended.stdout.ends_with(", 1 failed\n"), "{}", ended.stdout);
    }

    #[test]
    fn it_ends_while_the_server_is_down() {
        let home = Home::new();
        home.store(&server::closed(), KEY);
        home.photo("photos/a.jpg", 1);
        let watching = Watching::start(&home, &[]);
        thread::sleep(Duration::from_secs(1));
        let start = Instant::now();
        let ended = watching.signal("-TERM");
        assert_eq!(ended.code, Some(0), "{}", ended.stderr);
        assert!(ended.stderr.starts_with("warning: "), "{}", ended.stderr);
        assert!(start.elapsed() < Duration::from_secs(5), "it waited");
    }
}
