//! The decoder in its own process.

use std::{fs, io, os::unix::fs::PermissionsExt, path::Path, time::Duration};

use crate::support::{Dir, PROGRAM, decoder_of, eventually, fixture};
use codec::{decoder::Decoder, images, images::Derived};
use common::metadata::Format;

/// The default `max_image_pixels`.
const MAX_PIXELS: u64 = 200_000_000;

/// Starts a decoder. A script just written is busy while a process another test
/// forked meanwhile still holds it open.
async fn start(program: &str, format: Format, path: &Path) -> Decoder {
    loop {
        match Decoder::start(Path::new(program), format, MAX_PIXELS, path) {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            decoder => return decoder.expect("start"),
        }
    }
}

async fn decode(program: &str, format: Format, path: &Path) -> Result<Derived, String> {
    let mut decoder = start(program, format, path).await;
    let output = decoder.output().await;
    let status = decoder.end().await.expect("wait");
    output
        .map_err(|error| error.to_string())?
        .into_derived(status)
}

#[tokio::test]
async fn it_answers_with_what_the_image_step_makes() {
    for (name, format) in [
        ("full-exif.jpg", Format::Jpeg),
        ("plain.png", Format::Png),
        ("lossy.webp", Format::Webp),
    ] {
        let derived = decode(PROGRAM, format, &fixture(name)).await;
        let expected = images::process(&fixture(name), format, MAX_PIXELS).expect("processed");
        assert_eq!(derived, Ok(expected), "{name}");
    }
}

#[tokio::test]
async fn it_answers_with_its_error() {
    let dir = Dir::new();
    let error = decode(PROGRAM, Format::Jpeg, &dir.0.join("missing"))
        .await
        .expect_err("missing");
    assert!(error.starts_with("cannot open the original"), "{error}");
    let error = decode(PROGRAM, Format::Png, &fixture("plain.jpg"))
        .await
        .expect_err("not a PNG");
    assert!(!error.contains("the decoder ended"), "{error}");
}

/// A program that takes the decoder's place.
fn script(dir: &Dir, body: &str) -> String {
    let path = dir.0.join("decoder.sh");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("chmod");
    path.to_str().expect("UTF-8").to_owned()
}

#[tokio::test]
async fn a_decoder_that_breaks_fails_only_its_job() {
    for (body, expected) in [
        ("exit 0", "answered something else"),
        ("echo hello; exit 0", "answered something else"),
        ("echo oops >&2; kill -SEGV $$", "SIGSEGV"),
        ("echo oops >&2; exit 101", "exit status: 101: oops"),
        ("yes >&2 & yes | head -c 20000000", "too large"),
        ("exit 1", "exit status: 1"),
        // Its own status, though it closes its outputs before it ends.
        ("exec >&- 2>&-; sleep 0.2; exit 7", "exit status: 7"),
    ] {
        let dir = Dir::new();
        let program = script(&dir, body);
        let error = decode(&program, Format::Jpeg, Path::new("/x"))
            .await
            .expect_err("broken");
        assert!(error.contains(expected), "{body}: {error}");
    }
}

#[tokio::test]
async fn it_limits_itself_and_leaves_nothing() {
    let dir = Dir::new();
    let path = dir.hanging_original("library/u/a.jpg");
    let decoder =
        Decoder::start(Path::new(PROGRAM), Format::Jpeg, MAX_PIXELS, &path).expect("start");
    let pid = eventually("the decoder", || decoder_of(&path)).await;
    let read = |file: &str| fs::read_to_string(format!("/proc/{pid}/{file}")).expect("read");

    let own: i32 = fs::read_to_string("/proc/self/oom_score_adj")
        .expect("read")
        .trim()
        .parse()
        .expect("a number");
    let raised = (own + 500).min(1000).to_string();
    // The last limit it sets.
    let limits = eventually("the limits", || {
        let limits = read("limits");
        let line = limits
            .lines()
            .find(|line| line.starts_with("Max file size"))?;
        let is_set = line.split_whitespace().nth(3) == Some("0");
        is_set.then_some(limits)
    })
    .await;
    assert_eq!(read("oom_score_adj").trim(), raised);
    let limit = |name: &str| {
        let line = limits.lines().find(|line| line.starts_with(name));
        let line = line.expect("the limit").trim_start_matches(name);
        let mut values = line.split_whitespace().map(str::to_owned);
        (values.next(), values.next())
    };
    for (name, value) in [("Max address space", 2_u64 << 30), ("Max file size", 0)] {
        let value = Some(value.to_string());
        assert_eq!(limit(name), (value.clone(), value), "{name}");
    }
    // After the name: state, parent, group.
    let stat = read("stat");
    let group = stat
        .rsplit(')')
        .next()
        .and_then(|rest| rest.split_whitespace().nth(2));
    assert_eq!(group, Some(pid.to_string().as_str()), "its own group");
    let environment = read("environ");
    let tmp = environment
        .split('\0')
        .find_map(|variable| variable.strip_prefix("TMPDIR="))
        .expect("TMPDIR");
    let mode = fs::metadata(tmp).expect("it exists").permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "only its user's");
    fs::write(Path::new(tmp).join("left"), "behind").expect("write");

    decoder.end().await.expect("wait");
    assert_eq!(decoder_of(&path), None, "killed");
    assert!(!fs::exists(tmp).expect("stat"), "its TMPDIR is gone");
}

#[tokio::test]
async fn what_it_starts_is_killed_with_it() {
    // It ends on its own with a process left behind, or is killed as it waits.
    for (outputs, then) in [(">/dev/null 2>&1", "exit 0"), ("", "wait")] {
        let dir = Dir::new();
        let pid_file = dir.0.join("pid");
        let body = format!(
            "sleep 1000 {outputs} &\necho $! > {}\n{then}",
            pid_file.display()
        );
        let program = script(&dir, &body);
        let mut decoder = start(&program, Format::Jpeg, Path::new("/x")).await;
        let left = eventually("its pid", || {
            fs::read_to_string(&pid_file)
                .ok()?
                .trim()
                .parse::<u32>()
                .ok()
        })
        .await;
        if then == "exit 0" {
            decoder.output().await.expect("it ended");
        }
        decoder.end().await.expect("wait");
        eventually("its death", || {
            // Gone, or not reaped yet by whoever inherits it.
            let stat = fs::read_to_string(format!("/proc/{left}/stat")).unwrap_or_default();
            (stat.is_empty() || stat.contains(") Z ")).then_some(())
        })
        .await;
    }
}
