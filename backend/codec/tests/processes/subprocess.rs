//! The children a job runs: their limits, `TMPDIR` and process group.

use std::{fs, io, os::unix::fs::PermissionsExt, path::Path, time::Duration};

use codec::subprocess::{Cancel, Finished, Limits, Subprocess};

use crate::support::{Dir, eventually, process_with, tmpdir_of};

const LIMITS: Limits = Limits {
    address_space: 1536 * 1024 * 1024,
    file_size: 4096,
};

/// A shell script to run as the child.
fn script(dir: &Dir, body: &str) -> String {
    let path = dir.0.join("child.sh");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("chmod");
    path.to_str().expect("UTF-8").to_owned()
}

/// Starts a script. One just written is busy while a process another test
/// forked meanwhile still holds it open.
async fn start(program: &str) -> Subprocess {
    until_not_busy(async || Subprocess::start(Path::new(program), ["x"], LIMITS)).await
}

async fn until_not_busy(attempt: impl AsyncFn() -> io::Result<Subprocess>) -> Subprocess {
    loop {
        match attempt().await {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            child => return child.expect("start"),
        }
    }
}

#[tokio::test]
async fn a_child_runs_limited_in_a_tmpdir_and_group_of_its_own() {
    let dir = Dir::new();
    let program = script(
        &dir,
        "cat /proc/self/limits /proc/self/oom_score_adj; echo \"tmp=$TMPDIR\"; \
         echo \"group=$(ps -o pgid= -p $$) self=$$\"",
    );
    let mut child = start(&program).await;
    let output = child.output(1 << 20).await.expect("output");
    let status = child.end().await.expect("wait");
    assert!(status.success(), "{status}");
    let text = String::from_utf8(output.stdout).expect("UTF-8");
    let limit = |name: &str| {
        text.lines()
            .find(|line| line.starts_with(name))
            .unwrap_or_else(|| panic!("{name} in {text}"))
            .split_whitespace()
            .rev()
            .nth(2)
            .expect("a soft limit")
            .to_owned()
    };
    assert_eq!(
        limit("Max address space"),
        (1536_u64 * 1024 * 1024).to_string()
    );
    assert_eq!(limit("Max file size"), "4096");
    let own: i32 = fs::read_to_string("/proc/self/oom_score_adj")
        .expect("read")
        .trim()
        .parse()
        .expect("a number");
    let lines: Vec<&str> = text.lines().collect();
    let oom = lines
        .iter()
        .find(|line| line.parse::<i32>().is_ok())
        .expect("its OOM score");
    assert_eq!(*oom, (own + 500).min(1000).to_string());
    let tmp = lines
        .iter()
        .find_map(|line| line.strip_prefix("tmp="))
        .expect("its TMPDIR");
    assert!(tmp.contains("codec-"), "{tmp}");
    assert!(!Path::new(tmp).exists(), "removed when it ends");
    let group = lines
        .iter()
        .find_map(|line| line.strip_prefix("group="))
        .expect("its group");
    let (group, own_pid) = group.split_once(" self=").expect("both");
    assert_eq!(group.trim(), own_pid, "it leads a group of its own");
}

#[tokio::test]
async fn a_dropped_child_is_killed_with_its_group() {
    let dir = Dir::new();
    let seconds = format!("1000.{}9", std::process::id());
    let program = script(&dir, &format!("sleep {seconds} &\nwait"));
    let child = start(&program).await;
    let left = eventually("the sleep", || process_with(&seconds)).await;
    let tmp = tmpdir_of(left);
    assert!(tmp.exists());
    drop(child);
    assert!(!tmp.exists(), "its TMPDIR is gone");
    eventually("its death", || {
        let stat = fs::read_to_string(format!("/proc/{left}/stat")).unwrap_or_default();
        (stat.is_empty() || stat.contains(") Z ")).then_some(())
    })
    .await;
}

#[tokio::test]
async fn an_input_is_written_to_its_tmpdir_and_goes_with_it() {
    let dir = Dir::new();
    let program = script(&dir, "echo \"$TMPDIR\"; echo \"$2\"; cat \"$2\"");
    let child = until_not_busy(async || {
        let input = b"a frame".to_vec();
        Subprocess::start_with_input(Path::new(&program), ["x"], LIMITS, "in", input).await
    })
    .await;
    let Finished { output, status } = child.finish(1 << 20, Cancel::never()).await.expect("ended");
    assert!(status.expect("wait").success());
    let text = String::from_utf8(output.expect("output").stdout).expect("UTF-8");
    let mut lines = text.lines();
    let (tmp, path) = (
        lines.next().expect("TMPDIR"),
        lines.next().expect("its path"),
    );
    assert_eq!(
        Path::new(path),
        Path::new(tmp).join("in"),
        "its last argument"
    );
    assert_eq!(lines.next(), Some("a frame"));
    assert!(!Path::new(tmp).exists(), "gone with its TMPDIR");
}

#[tokio::test]
async fn a_cancelled_child_is_killed_with_its_group_and_reaped() {
    let dir = Dir::new();
    let seconds = format!("1000.{}8", std::process::id());
    let program = script(&dir, &format!("sleep {seconds} &\nwait"));
    let child = start(&program).await;
    let left = eventually("the sleep", || process_with(&seconds)).await;
    let tmp = tmpdir_of(left);
    let (cancel, cancelled) = Cancel::new();
    let finished = tokio::spawn(child.finish(1 << 20, cancelled));
    cancel.send_replace(true);
    assert!(finished.await.expect("joined").is_none(), "cancelled");
    assert!(!tmp.exists(), "its TMPDIR is gone");
    eventually("its death", || {
        let stat = fs::read_to_string(format!("/proc/{left}/stat")).unwrap_or_default();
        (stat.is_empty() || stat.contains(") Z ")).then_some(())
    })
    .await;
}

#[tokio::test]
async fn too_much_output_is_refused() {
    let dir = Dir::new();
    let program = script(&dir, "head -c 5000 /dev/zero");
    let mut child = start(&program).await;
    let output = child.output(4999).await;
    assert!(output.is_err(), "over the limit");
    child.end().await.expect("wait");
}
