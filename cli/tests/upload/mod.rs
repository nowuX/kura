//! `kura-cli upload`.

use std::{
    fs::File,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use super::{
    Home, KEY, Kura, Output, fs,
    server::{Answer, MAX_UPLOAD_SIZE, UPLOADS_PER_USER},
};

/// A home signed in to a Kura of its own.
fn signed_in() -> (Kura, Home) {
    let kura = Kura::with_keys([KEY]);
    let home = Home::new();
    home.store(&kura.url(), KEY);
    (kura, home)
}

impl Home {
    /// Uploads `paths` of this home, with `flags`.
    fn upload(&self, paths: &[&str], flags: &[&str]) -> Output {
        let paths = paths.iter().map(|path| self.0.join(path));
        let paths: Vec<_> = paths
            .map(|path| path.into_os_string().into_string().expect("text"))
            .collect();
        let mut arguments = vec!["upload"];
        arguments.extend(paths.iter().map(String::as_str));
        arguments.extend(flags);
        self.run(&arguments, &[("TZ", "Europe/Madrid")])
    }
}

impl Output {
    fn summary(&self) -> &str {
        self.stdout.lines().last().unwrap_or_default()
    }

    /// The lines of single files, sorted, and without where the home is.
    fn files(&self, home: &Home) -> Vec<String> {
        let home = format!("{}/", home.0.display());
        let mut lines: Vec<_> = self
            .stdout
            .lines()
            .map(|line| line.replace(&home, ""))
            .collect();
        lines.pop();
        lines.sort();
        lines
    }
}

#[test]
fn a_folder_is_uploaded_once() {
    let (kura, home) = signed_in();
    let content = home.photo("photos/a+b & ñ%25.jpg", 1);
    home.photo("photos/old.jpg", 2);
    let set_time = |name: &str, time: SystemTime| {
        let file = File::options()
            .write(true)
            .open(home.0.join("photos").join(name));
        file.and_then(|file| file.set_modified(time))
            .expect("a time");
    };
    set_time(
        "a+b & ñ%25.jpg",
        UNIX_EPOCH + Duration::from_millis(1_700_000_000_123),
    );
    set_time("old.jpg", UNIX_EPOCH - Duration::from_secs(1));

    let output = home.upload(&["photos"], &[]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_eq!(output.stderr, "");
    assert_eq!(
        output.files(&home),
        [
            "Uploaded: photos/a+b & ñ%25.jpg",
            "Uploaded: photos/old.jpg"
        ]
    );
    assert_eq!(
        output.summary(),
        "2 uploaded, 0 already present, 0 in the trash, 0 skipped, 0 failed"
    );
    let uploads = kura.uploads();
    assert_eq!(uploads[0].name, "a+b & ñ%25.jpg");
    assert_eq!(uploads[0].mtime, 1_700_000_000_123);
    assert_eq!(uploads[0].tz.as_deref(), Some("Europe/Madrid"));
    assert_eq!(uploads[0].hash, blake3::hash(&content).into());
    assert_eq!(
        (uploads[1].name.as_str(), uploads[1].mtime),
        ("old.jpg", -1000)
    );

    let output = home.upload(&["photos"], &[]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_eq!(
        output.stdout,
        "0 uploaded, 2 already present, 0 in the trash, 0 skipped, 0 failed\n"
    );
    assert_eq!(kura.attempts().len(), 2, "something was uploaded again");
}

#[test]
fn a_system_without_a_named_zone_sends_none() {
    let (kura, home) = signed_in();
    home.photo("a.jpg", 1);
    let path = home.0.join("a.jpg");
    let output = home.run(&["upload", path.to_str().expect("text")], &[("TZ", "XYZ3")]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_eq!(kura.uploads()[0].tz, None);
}

#[test]
fn a_folder_is_read_as_deep_as_asked() {
    let (kura, home) = signed_in();
    for (path, seed) in [
        ("photos/top.jpg", 1),
        ("photos/2025/inner.jpg", 2),
        ("photos/2025/may/deep.jpg", 3),
        ("photos/.hidden.jpg", 4),
        ("photos/.cache/inside.jpg", 5),
        ("photos/2025/.trash/inside.jpg", 6),
    ] {
        home.photo(path, seed);
    }
    let output = home.upload(&["photos"], &[]);
    assert_eq!(output.files(&home), ["Uploaded: photos/top.jpg"]);
    let output = home.upload(&["photos"], &["--recursive"]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_eq!(kura.names(), ["deep.jpg", "inner.jpg", "top.jpg"]);

    // Named, each is what the user wants.
    let output = home.upload(&["photos/.hidden.jpg", "photos/.cache"], &[]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_eq!(kura.uploads().len(), 5, "{:?}", kura.names());
}

#[test]
fn what_matches_ignore_is_left_out_of_each_folder() {
    let (kura, home) = signed_in();
    for (path, seed) in [
        ("one/a.jpg", 1),
        ("one/a.edit.jpg", 2),
        ("one/sub/b.edit.jpg", 3),
        ("one/exports/c.jpg", 4),
        ("two/sub/exports/d.jpg", 5),
        ("two/exports/e.jpg", 6),
        ("f.edit.jpg", 7),
    ] {
        home.photo(path, seed);
    }
    let output = home.upload(
        &["one", "two", "f.edit.jpg"],
        &["--recursive", "--ignore", "*.edit.jpg", "--ignore=exports"],
    );
    assert_eq!(output.code, 0, "{}", output.stderr);
    // Relative to each folder: the `exports` further in is another path. And
    // a named file is what the user wants.
    assert_eq!(kura.names(), ["a.jpg", "d.jpg", "f.edit.jpg"]);
}

#[test]
fn heic_and_avif_photos_are_uploaded() {
    let (kura, home) = signed_in();
    let plain: &[u8] = include_bytes!("../../../backend/common/tests/corpus/heif/plain.heic");
    let avif = include_bytes!("../../../backend/common/tests/corpus/heif/plain.avif");
    let turned = include_bytes!("../../../backend/common/tests/corpus/heif/rotated-1.heic");
    for (name, content) in [("a.heic", plain), ("b.avif", avif), ("c.HIF", turned)] {
        home.add(format!("photos/{name}"), content);
    }
    let output = home.upload(&["photos"], &[]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_eq!(kura.names(), ["a.heic", "b.avif", "c.HIF"]);
}

#[test]
fn what_the_server_would_refuse_is_skipped() {
    let (kura, home) = signed_in();
    home.photo("photos/limit.jpg", 1);
    home.photo("photos/over.jpg", 1);
    home.add("photos/notes.txt", b"hello");
    home.add("photos/empty.jpg", b"");
    // Sparse: it takes no space.
    let over = File::options()
        .write(true)
        .open(home.0.join("photos/over.jpg"));
    over.and_then(|file| file.set_len(MAX_UPLOAD_SIZE + 1))
        .expect("a large file");
    let output = home.upload(&["photos", "photos/notes.txt"], &[]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_eq!(
        output.files(&home),
        [
            "Skipped: photos/empty.jpg: not a format Kura supports",
            "Skipped: photos/notes.txt: not a format Kura supports",
            "Skipped: photos/notes.txt: not a format Kura supports",
            "Skipped: photos/over.jpg: larger than the server accepts",
            "Uploaded: photos/limit.jpg",
        ]
    );
    assert_eq!(
        output.summary(),
        "1 uploaded, 0 already present, 0 in the trash, 4 skipped, 0 failed"
    );
    assert_eq!(kura.names(), ["limit.jpg"]);
}

#[test]
fn copies_share_what_happens_to_the_first() {
    let (kura, home) = signed_in();
    home.photo("photos/a.jpg", 1);
    home.photo("photos/b.jpg", 1);
    home.photo("photos/sub/c.jpg", 1);
    let trashed = home.photo("photos/d.jpg", 2);
    home.photo("photos/sub/e.jpg", 2);
    kura.trash(&trashed);
    let refusal = r#"{"errors":[{"code":"server.internal","message":"M","request_id":"0193-ab"}]}"#;
    kura.answer_next("refused.jpg", Answer::json(500, refusal));
    home.photo("refused.jpg", 3);
    home.photo("photos/z.jpg", 3);
    let output = home.upload(&["refused.jpg", "photos"], &["--recursive"]);
    assert_eq!(output.code, 1, "{}", output.stdout);
    assert_eq!(kura.attempts().len(), 2, "{:?}", kura.attempts());
    let summary = "1 uploaded, 2 already present, 2 in the trash, 0 skipped, 2 failed";
    assert_eq!(output.summary(), summary, "{}", output.stderr);
    for shown in [
        "refused.jpg: the server failed: its log has the details, under request_id 0193-ab\n",
        "z.jpg: the same content as ",
    ] {
        assert!(output.stderr.contains(shown), "{}", output.stderr);
    }
}

#[test]
fn a_dry_run_uploads_nothing() {
    let (kura, home) = signed_in();
    home.photo("photos/a.jpg", 1);
    let output = home.upload(&["photos"], &[]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    home.photo("photos/b.jpg", 2);
    home.photo("photos/sub/copy.jpg", 2);
    kura.trash(&home.photo("photos/c.jpg", 3));
    let output = home.upload(&["photos"], &["--dry-run", "--recursive"]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    let files = output.files(&home);
    assert_eq!(files.len(), 2, "{files:?}");
    assert_eq!(files[0], "In the trash: photos/c.jpg");
    assert!(files[1].starts_with("Would upload: photos/"), "{files:?}");
    assert_eq!(
        output.summary(),
        "1 to upload, 2 already present, 1 in the trash, 0 skipped, 0 failed"
    );
    assert_eq!(kura.names(), ["a.jpg"]);
}

#[test]
fn as_many_files_at_once_as_asked_and_allowed() {
    for (asked, most) in [("1", 1), ("3", 3), ("50", UPLOADS_PER_USER)] {
        let (kura, home) = signed_in();
        kura.set_upload_delay(Duration::from_millis(50));
        for seed in 0..20 {
            home.photo(&format!("photos/{seed}.jpg"), seed);
        }
        let output = home.upload(&["photos"], &["--concurrency", asked]);
        assert_eq!(output.code, 0, "{}", output.stderr);
        assert_eq!(kura.uploads().len(), 20, "{asked}");
        assert_eq!(kura.most_at_once(), most, "{asked}");
        let warned = output.stderr.starts_with("warning: the server takes 6 ");
        assert_eq!(warned, asked == "50", "{asked}: {}", output.stderr);
    }
}

#[test]
fn a_path_that_does_not_exist_fails_and_the_rest_goes_on() {
    let (kura, home) = signed_in();
    home.photo("photos/a.jpg", 1);
    let output = home.upload(&["gone", "photos"], &[]);
    assert_eq!(output.code, 1, "{}", output.stdout);
    assert!(output.stderr.starts_with("error: "), "{}", output.stderr);
    assert!(output.stderr.contains("gone: cannot read it: "));
    assert_eq!(
        output.summary(),
        "1 uploaded, 0 already present, 0 in the trash, 0 skipped, 1 failed"
    );
    assert_eq!(kura.names(), ["a.jpg"]);
}

#[test]
fn each_answer_of_the_server_has_its_place() {
    for (status, code, summary, exit, shown) in [
        (
            409,
            "asset.duplicate",
            "0 uploaded, 2 already present, ",
            0,
            "",
        ),
        (
            409,
            "asset.duplicate_in_trash",
            "0 uploaded, 1 already present, 1 in the trash, ",
            0,
            "In the trash: ",
        ),
        (
            415,
            "asset.unsupported_format",
            "0 uploaded, 1 already present, 0 in the trash, 1 skipped, ",
            0,
            "a.jpg: not a format",
        ),
        (
            413,
            "asset.too_large",
            "0 uploaded, 1 already present, 0 in the trash, 1 skipped, ",
            0,
            "a.jpg: larger than",
        ),
        (
            413,
            "asset.too_many_pixels",
            "0 uploaded, 1 already present, 0 in the trash, 1 skipped, ",
            0,
            "a.jpg: more pixels",
        ),
        (
            408,
            "asset.upload_stalled",
            "0 uploaded, 1 already present, 0 in the trash, 0 skipped, 1 failed",
            1,
            "a.jpg: the server answered: M (asset.upload_stalled)",
        ),
        (
            500,
            "server.internal",
            "0 uploaded, 1 already present, 0 in the trash, 0 skipped, 1 failed",
            1,
            "a.jpg: the server failed",
        ),
    ] {
        let (kura, home) = signed_in();
        kura.has(&home.photo("photos/there.jpg", 1));
        home.photo("photos/a.jpg", 2);
        kura.answer_next("a.jpg", Answer::error(status, code));
        let output = home.upload(&["photos"], &[]);
        assert_eq!(output.code, exit, "{code}: {}", output.stderr);
        assert!(
            output.summary().starts_with(summary),
            "{code}: {}",
            output.stdout
        );
        let all = format!("{}{}", output.stdout, output.stderr);
        assert!(all.contains(shown), "{code}: {all}");
        assert_eq!(kura.attempts(), ["a.jpg"], "{code} was retried");
    }
}

#[test]
fn a_limit_of_a_proxy_is_a_failure_that_names_it() {
    let (kura, home) = signed_in();
    home.photo("a.jpg", 1);
    kura.answer_next("a.jpg", Answer::json(413, "<html>"));
    let output = home.upload(&["a.jpg"], &[]);
    assert_eq!(output.code, 1, "{}", output.stdout);
    assert!(
        output.stderr.contains("a proxy in front of"),
        "{}",
        output.stderr
    );
    assert_eq!(kura.attempts(), ["a.jpg"], "it was retried");
}

#[test]
fn what_may_pass_is_retried() {
    let (kura, home) = signed_in();
    let answers = [
        ("a.jpg", Answer::cut()),
        ("b.jpg", Answer::empty(502)),
        ("c.jpg", Answer::empty(503)),
        ("d.jpg", Answer::json(504, "<html>")),
        ("e.jpg", Answer::error(429, "asset.too_many_uploads")),
    ];
    let mut seed = 0;
    for (name, answer) in answers {
        seed += 1;
        home.photo(&format!("photos/{name}"), seed);
        kura.answer_next(name, answer);
    }
    kura.answer_next("/api/v1/assets/exists", Answer::cut());
    let output = home.upload(&["photos"], &["--concurrency", "5"]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_eq!(output.stderr, "");
    assert_eq!(kura.names().len(), 5, "{:?}", kura.names());
    assert_eq!(kura.attempts().len(), 10, "{:?}", kura.attempts());
}

#[test]
fn an_upload_whose_answer_is_lost_ends_up_once() {
    let (kura, home) = signed_in();
    home.photo("a.jpg", 1);
    // It is stored, and then the connection breaks.
    kura.lose_answer_to("a.jpg");
    let output = home.upload(&["a.jpg"], &["--album", "Trip"]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    let summary = "0 uploaded, 1 already present, 0 in the trash, 0 skipped, 0 failed";
    assert_eq!(output.summary(), summary);
    assert_eq!(kura.attempts().len(), 2, "{:?}", kura.attempts());
    let uploads = kura.uploads();
    assert_eq!(uploads.len(), 1, "{uploads:?}");
    assert_eq!(kura.albums()[0].added, [[uploads[0].id]]);
}

#[test]
fn a_file_that_changed_is_uploaded_with_its_new_content() {
    let (kura, home) = signed_in();
    let old = home.photo("photos/a.jpg", 1);
    let path = home.0.join("photos/a.jpg");
    let new = [&old[..], b"edited"].concat();
    let written = new.clone();
    kura.before_next("/api/v1/assets/exists", move || {
        fs::write(path, written).expect("the file");
    });
    let output = home.upload(&["photos"], &[]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    let uploads = kura.uploads();
    assert_eq!(uploads.len(), 1, "{uploads:?}");
    assert_eq!(uploads[0].hash, blake3::hash(&new).into());
    assert_eq!(kura.attempts().len(), 2, "{:?}", kura.attempts());
}

#[test]
fn a_copy_takes_the_place_of_a_file_that_changed() {
    // One is edited, or deleted, once both were hashed.
    for (edited, summary, exit) in [
        (
            true,
            "2 uploaded, 0 already present, 0 in the trash, 0 skipped, 0 failed",
            0,
        ),
        (
            false,
            "1 uploaded, 0 already present, 0 in the trash, 0 skipped, 1 failed",
            1,
        ),
    ] {
        let (kura, home) = signed_in();
        let old = home.photo("a.jpg", 1);
        home.photo("b.jpg", 1);
        let path = home.0.join("a.jpg");
        let edited_photo = [&old[..], b"edited"].concat();
        kura.before_next("/api/v1/assets/exists", move || {
            if edited {
                fs::write(path, edited_photo).expect("the file");
            } else {
                fs::remove_file(path).expect("delete");
            }
        });
        let output = home.upload(&["a.jpg", "b.jpg"], &[]);
        assert_eq!(output.code, exit, "{}", output.stderr);
        assert_eq!(output.summary(), summary, "{}", output.stderr);
        let uploads = kura.uploads();
        let copy = uploads.iter().find(|upload| upload.name == "b.jpg");
        assert_eq!(copy.expect("the copy").hash, blake3::hash(&old).into());
    }
}

#[test]
fn a_file_that_keeps_changing_fails() {
    let (kura, home) = signed_in();
    home.photo("a.jpg", 1);
    for _ in 0..2 {
        kura.answer_next("a.jpg", Answer::error(400, "asset.hash_mismatch"));
    }
    let output = home.upload(&["a.jpg"], &[]);
    assert_eq!(output.code, 1, "{}", output.stdout);
    assert!(
        output.stderr.contains("it keeps changing"),
        "{}",
        output.stderr
    );
    assert_eq!(kura.attempts().len(), 2, "{:?}", kura.attempts());
    assert_eq!(kura.uploads(), []);
}

#[test]
fn what_every_file_would_get_stops_the_run() {
    for (answer, shown) in [
        (
            Answer::error(507, "server.storage_full"),
            "has no space left",
        ),
        (
            Answer::empty(401),
            "sign in again with `kura-cli login http",
        ),
        (
            Answer::redirect(302, "https://elsewhere/"),
            "redirects to https://elsewhere/",
        ),
    ] {
        let (kura, home) = signed_in();
        for seed in 0..5 {
            home.photo(&format!("photos/{seed}.jpg"), seed);
        }
        home.photo("a.jpg", 9);
        kura.answer_next("a.jpg", answer);
        let output = home.upload(&["a.jpg", "photos"], &["--concurrency", "1"]);
        assert_eq!(output.code, 1, "{shown}: {}", output.stdout);
        // Said once, not for each file.
        assert_eq!(output.stderr.lines().count(), 1, "{}", output.stderr);
        let start = "error: the upload stopped: ";
        assert!(output.stderr.starts_with(start), "{}", output.stderr);
        assert!(output.stderr.contains(shown), "{}", output.stderr);
        let summary = "0 uploaded, 0 already present, 0 in the trash, 0 skipped, 6 failed";
        assert_eq!(output.summary(), summary);
        assert_eq!(kura.attempts(), ["a.jpg"], "{shown}: it went on");
    }
}

#[test]
fn an_album_gets_what_is_uploaded_and_what_was_there() {
    let (kura, home) = signed_in();
    kura.create_album("Straße 2025");
    let there = kura.has(&home.photo("photos/there.jpg", 1));
    kura.trash(&home.photo("photos/trashed.jpg", 2));
    home.photo("photos/new.jpg", 3);
    home.photo("photos/copy.jpg", 3);
    let output = home.upload(&["photos"], &["--album", " STRASSE 2025"]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    let albums = kura.albums();
    assert_eq!(albums.len(), 1, "{albums:?}");
    let mut added = albums[0].added.concat();
    added.sort();
    let mut expected = vec![there, kura.uploads()[0].id];
    expected.sort();
    assert_eq!(added, expected);
}

#[test]
fn an_album_is_created_only_when_something_goes_in() {
    let (kura, home) = signed_in();
    kura.trash(&home.photo("photos/trashed.jpg", 1));
    let into_trip = ["--album", "Trip"];
    let output = home.upload(&["photos"], &into_trip);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_eq!(kura.albums(), []);

    home.photo("photos/a.jpg", 2);
    let output = home.upload(&["photos"], &["--album", "Trip", "--dry-run"]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_eq!(kura.albums(), []);

    // Another upload creates it at the same time.
    kura.answer_next("/api/v1/albums", Answer::json(200, r#"{"items":[]}"#));
    kura.answer_next("/api/v1/albums", Answer::error(409, "album.name_taken"));
    kura.create_album("trip");
    let output = home.upload(&["photos"], &into_trip);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert_eq!(kura.albums()[0].added.len(), 1, "{:?}", kura.albums());

    let output = home.upload(&["photos"], &["--album", "Beach"]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    let albums = kura.albums();
    assert_eq!(albums[1].name, "Beach");
    assert_eq!(albums[1].added.len(), 1, "{albums:?}");
}

#[test]
fn an_album_that_is_refused_stops_the_run_before_any_upload() {
    let (kura, home) = signed_in();
    home.photo("photos/a.jpg", 1);
    home.photo("photos/b.jpg", 2);
    kura.answer_next("/api/v1/albums", Answer::json(200, r#"{"items":[]}"#));
    kura.answer_next("/api/v1/albums", Answer::error(409, "album.limit_reached"));
    let output = home.upload(&["photos"], &["--album", "Trip"]);
    assert_eq!(output.code, 1, "{}", output.stdout);
    let shown = "the upload stopped: the album \"Trip\" cannot be used: ";
    assert!(output.stderr.contains(shown), "{}", output.stderr);
    assert!(output.summary().ends_with(" 2 failed"), "{}", output.stdout);
    assert!(kura.attempts().is_empty(), "{:?}", kura.attempts());
}

#[test]
fn files_that_do_not_go_into_the_album_still_count_as_uploaded() {
    for (answer, shown) in [
        (Answer::empty(404), "is no longer in the library"),
        (
            Answer::error(409, "album.limit_reached"),
            "(album.limit_reached)",
        ),
    ] {
        let (kura, home) = signed_in();
        home.photo("a.jpg", 1);
        kura.answer_next("/api/v1/assets/bulk", answer);
        let output = home.upload(&["a.jpg"], &["--album", "Trip"]);
        assert_eq!(output.code, 1, "{}", output.stdout);
        let summary = "1 uploaded, 0 already present, 0 in the trash, 0 skipped, 0 failed";
        assert_eq!(output.summary(), summary);
        assert!(output.stderr.contains(shown), "{}", output.stderr);
        // Running it again puts them in.
        let output = home.upload(&["a.jpg"], &["--album", "Trip"]);
        assert_eq!(output.code, 0, "{}", output.stderr);
        assert_eq!(kura.albums()[0].added.len(), 1, "{:?}", kura.albums());
    }
}

#[test]
fn an_album_takes_more_files_than_one_request() {
    let (kura, home) = signed_in();
    for seed in 0..=2000_u32 {
        let mut content = home.photo("seed.jpg", 0);
        content.extend(seed.to_le_bytes());
        kura.has(&content);
        home.add(format!("photos/{seed}.jpg"), &content);
    }
    let output = home.upload(&["photos"], &["--album", "Trip"]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    let added = &kura.albums()[0].added;
    let sizes: Vec<_> = added.iter().map(Vec::len).collect();
    assert_eq!(sizes, [1000, 1000, 1]);
}

/// With what only the system gives: links, permissions, pipes and signals.
mod system {
    use std::{
        os::unix::fs::{PermissionsExt, symlink},
        process::{Command, Stdio},
        thread,
        time::Instant,
    };

    use super::*;

    #[test]
    fn links_are_followed_only_when_named() {
        let (kura, home) = signed_in();
        home.photo("photos/a.jpg", 1);
        home.photo("elsewhere/b.jpg", 2);
        home.photo("elsewhere/c.jpg", 3);
        let link = |to: &str, from: &str| {
            symlink(home.0.join(to), home.0.join(from)).expect("a link");
        };
        link("elsewhere/b.jpg", "photos/link.jpg");
        link("elsewhere", "photos/folder");
        link("photos", "photos/loop");
        link("nowhere", "photos/broken");
        let output = home.upload(&["photos"], &["--recursive"]);
        assert_eq!(output.code, 0, "{}", output.stderr);
        assert_eq!(kura.names(), ["a.jpg"]);

        let output = home.upload(&["photos/link.jpg", "photos/folder"], &[]);
        assert_eq!(output.code, 0, "{}", output.stderr);
        assert_eq!(kura.names(), ["a.jpg", "c.jpg", "link.jpg"]);
    }

    #[test]
    fn what_cannot_be_read_fails_and_the_rest_goes_on() {
        let (kura, home) = signed_in();
        home.photo("photos/a.jpg", 1);
        home.photo("photos/closed.jpg", 2);
        home.photo("photos/closed/b.jpg", 3);
        let set_mode = |path: &str, mode: u32| {
            let path = home.0.join(path);
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("permissions");
        };
        set_mode("photos/closed.jpg", 0);
        set_mode("photos/closed", 0);
        // Root reads them all the same.
        let root = File::open(home.0.join("photos/closed.jpg")).is_ok();
        let output = home.upload(&["photos"], &["--recursive"]);
        set_mode("photos/closed", 0o700);
        if root {
            return;
        }
        assert_eq!(output.code, 1, "{}", output.stdout);
        for shown in ["photos/closed.jpg: cannot", "photos/closed: cannot"] {
            assert!(output.stderr.contains(shown), "{}", output.stderr);
        }
        assert_eq!(
            output.summary(),
            "1 uploaded, 0 already present, 0 in the trash, 0 skipped, 2 failed"
        );
        assert_eq!(kura.names(), ["a.jpg"]);
    }

    #[test]
    fn a_pipe_is_never_waited_on() {
        let (kura, home) = signed_in();
        home.photo("photos/a.jpg", 1);
        let pipe = home.0.join("photos/pipe");
        let made = Command::new("mkfifo").arg(&pipe).status();
        assert!(made.expect("mkfifo runs").success(), "no pipe");
        let output = home.upload(&["photos"], &[]);
        assert_eq!(output.code, 0, "{}", output.stderr);
        let output = home.upload(&["photos/pipe"], &[]);
        assert_eq!(output.code, 1, "{}", output.stdout);
        assert!(output.stderr.contains("not a file"), "{}", output.stderr);
        assert_eq!(kura.names(), ["a.jpg"]);
    }

    #[test]
    fn a_name_that_is_not_utf_8_is_uploaded_as_far_as_it_reads() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        let (kura, home) = signed_in();
        let content = home.photo("a.jpg", 1);
        let name = OsStr::from_bytes(b"caf\xe9\x1b[2J.jpg");
        home.add(home.0.join("photos").join(name), &content);
        for flags in [&["--ignore", "*.png"][..], &[]] {
            let output = home.upload(&["photos"], flags);
            assert_eq!(output.code, 0, "{}", output.stderr);
            assert!(!output.stdout.contains('\x1b'), "{:?}", output.stdout);
        }
        assert_eq!(kura.names(), ["caf\u{fffd}\x1b[2J.jpg"]);
    }

    /// Its memory would not hold a quarter of the file.
    #[test]
    fn a_large_file_does_not_go_through_memory() {
        const SIZE: u64 = 1 << 30;
        let (kura, home) = signed_in();
        home.photo("large.jpg", 1);
        let path = home.0.join("large.jpg");
        let large = File::options().write(true).open(&path);
        large
            .and_then(|file| file.set_len(SIZE))
            .expect("a large file");
        let status = home
            .command("sh")
            .args(["-c", "ulimit -v 262144; exec \"$0\" upload \"$1\""])
            .arg(env!("CARGO_BIN_EXE_kura-cli"))
            .arg(&path)
            // One arena for each thread takes most of it otherwise.
            .env("MALLOC_ARENA_MAX", "1")
            .stdout(Stdio::null())
            .status()
            .expect("kura-cli runs");
        assert!(status.success(), "{status}");
        assert_eq!(kura.uploads()[0].size, SIZE);
    }

    #[test]
    fn ctrl_c_stops_it_with_a_summary() {
        let (kura, home) = signed_in();
        home.photo("photos/a.jpg", 1);
        home.photo("photos/slow.jpg", 2);
        let child = home
            .command(env!("CARGO_BIN_EXE_kura-cli"))
            .arg("upload")
            .arg(home.0.join("photos"))
            .stdout(Stdio::piped())
            .spawn()
            .expect("kura-cli runs");
        let start = Instant::now();
        while kura.names() != ["a.jpg"] {
            assert!(start.elapsed() < Duration::from_secs(20), "no upload");
            thread::sleep(Duration::from_millis(20));
        }
        // For the answer to arrive.
        thread::sleep(Duration::from_millis(300));
        let killed = Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status();
        assert!(killed.expect("kill runs").success(), "not running");
        let output = child.wait_with_output().expect("the end");
        assert_eq!(output.status.code(), Some(130));
        let shown = String::from_utf8(output.stdout).expect("text");
        let summary = "1 uploaded, 0 already present, 0 in the trash, 0 skipped, 0 failed\n";
        assert!(shown.ends_with(summary), "{shown}");
        assert!(start.elapsed() < Duration::from_secs(20), "it waited");
    }
}
