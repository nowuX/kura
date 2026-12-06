//! A video's frame, with the real ffprobe and ffmpeg.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use codec::{
    subprocess::Cancel,
    video::{self, VideoError},
};

use crate::support::{Dir, fixture};

/// The default `max_image_pixels`.
const MAX_PIXELS: u64 = 200_000_000;

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../common/tests/corpus/videos")
        .join(name)
}

/// A PNG's width and height, from its IHDR.
fn png_size(png: &[u8]) -> (u32, u32) {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "a PNG");
    let word = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().expect("4 bytes"));
    (word(16), word(20))
}

/// The frame ffmpeg itself gives of the first video stream at exactly
/// `seconds` (`None`: the first frame), to compare with.
fn reference(path: &Path, seconds: Option<&str>) -> Vec<u8> {
    let mut command = Command::new("ffmpeg");
    command.args(["-nostdin", "-loglevel", "error"]);
    if let Some(seconds) = seconds {
        command.args(["-ss", seconds]);
    }
    let output = command
        .arg("-i")
        .arg(path)
        .args(["-map", "0:v:0", "-frames:v", "1", "-f", "image2pipe"])
        .args([
            "-c:v",
            "png",
            "-compression_level",
            "0",
            "-pred",
            "none",
            "-pix_fmt",
            "rgb24",
            "pipe:1",
        ])
        .output()
        .expect("run ffmpeg");
    assert!(output.status.success(), "{output:?}");
    output.stdout
}

/// A copy of a corpus video with bytes replaced at `at`.
fn patched(dir: &Dir, name: &str, at: usize, bytes: &[u8]) -> PathBuf {
    let mut video = fs::read(corpus(name)).expect("read");
    video[at..at + bytes.len()].copy_from_slice(bytes);
    let path = dir.0.join(format!("patched-{name}"));
    fs::write(&path, video).expect("write");
    path
}

#[tokio::test]
async fn every_corpus_video_gives_a_frame_of_its_shown_size() {
    for (name, size) in [
        ("h264-utc-date.mp4", (64, 48)),
        ("hevc-quicktime.mov", (64, 48)),
        ("vp9.mp4", (64, 48)),
        ("no-date.mov", (64, 48)),
        ("moov-at-end.mp4", (64, 48)),
        // Turned by its display matrix.
        ("rotated.mp4", (48, 64)),
        // Its first track, not ffmpeg's choice of the larger one.
        ("two-video-tracks.mp4", (64, 48)),
    ] {
        let png = video::frame(&corpus(name), MAX_PIXELS, &Cancel::never())
            .await
            .unwrap_or_else(|error| panic!("{name}: {error}"))
            .png;
        assert_eq!(png_size(&png), size, "{name}");
    }
}

/// The offset just past the type of the `nth` box named `name` in `video`.
fn find(video: &[u8], name: [u8; 4], nth: usize) -> usize {
    let at = video
        .windows(4)
        .enumerate()
        .filter(|(_, window)| *window == name)
        .nth(nth)
        .map_or_else(
            || panic!("{} {nth}", String::from_utf8_lossy(&name)),
            |(at, _)| at,
        );
    at + 4
}

/// A copy of a corpus video whose (version 0) `mvhd` says `seconds`.
fn lasting(dir: &Dir, name: &str, seconds: u32) -> PathBuf {
    let video = fs::read(corpus(name)).expect("read");
    // Version and flags, two times, then the time scale and the duration.
    let at = find(&video, *b"mvhd", 0) + 12;
    let mut bytes = 1000_u32.to_be_bytes().to_vec();
    bytes.extend((seconds * 1000).to_be_bytes());
    patched(dir, name, at, &bytes)
}

#[tokio::test]
async fn the_frame_is_the_first_keyframe_at_or_after_a_tenth_of_the_duration() {
    // Two seconds with a keyframe every half second: 0.2 s leads to 0.5 s,
    // whatever the codec. (The HEVC sample's frames until 0.5 s look alike.)
    for (name, distinct) in [
        ("h264-utc-date.mp4", true),
        ("vp9.mp4", true),
        ("hevc-quicktime.mov", false),
    ] {
        let path = corpus(name);
        let frame = video::frame(&path, MAX_PIXELS, &Cancel::never())
            .await
            .expect("a frame")
            .png;
        assert!(
            frame == reference(&path, Some("0.5")),
            "{name}: the keyframe at 0.5 s"
        );
        assert!(
            frame != reference(&path, None),
            "{name}: not the first frame"
        );
        if distinct {
            assert!(
                frame != reference(&path, Some("0.2")),
                "{name}: not at 0.2 s"
            );
        }
    }
}

#[tokio::test]
async fn without_a_keyframe_past_a_tenth_it_is_the_first_frame() {
    let dir = Dir::new();
    // `mvhd` says 16 s, so a tenth is past the last keyframe (1.5 s) but
    // before the end (2 s); 100 s is past the end too.
    for (name, seconds) in [
        ("h264-utc-date.mp4", 16),
        ("vp9.mp4", 16),
        ("h264-utc-date.mp4", 100),
    ] {
        let path = lasting(&dir, name, seconds);
        let frame = video::frame(&path, MAX_PIXELS, &Cancel::never())
            .await
            .expect("a frame")
            .png;
        assert!(frame == reference(&path, None), "{name} at {seconds} s");
    }
}

#[tokio::test]
async fn the_frame_comes_from_the_shown_track() {
    let dir = Dir::new();
    let video = fs::read(corpus("two-video-tracks.mp4")).expect("read");
    // The first track disabled and the second one, the larger, enabled.
    let mut swapped = video.clone();
    for (nth, flags) in [(0, 0x02), (1, 0x03)] {
        swapped[find(&video, *b"tkhd", nth) + 3] = flags;
    }
    let path = dir.0.join("swapped.mp4");
    fs::write(&path, swapped).expect("write");
    let png = video::frame(&path, MAX_PIXELS, &Cancel::never())
        .await
        .expect("a frame")
        .png;
    assert_eq!(png_size(&png), (128, 96), "the second track");
    // No track header can be read: the first video stream, not the larger.
    let mut headless = video.clone();
    for nth in 0..2 {
        let at = find(&video, *b"tkhd", nth) - 4;
        headless[at..at + 4].copy_from_slice(b"free");
    }
    let path = dir.0.join("headless.mp4");
    fs::write(&path, headless).expect("write");
    let png = video::frame(&path, MAX_PIXELS, &Cancel::never())
        .await
        .expect("a frame")
        .png;
    assert_eq!(png_size(&png), (64, 48), "the first video stream");
}

#[tokio::test]
async fn without_a_duration_in_mvhd_ffprobe_gives_it() {
    let dir = Dir::new();
    // A time scale and duration of 0: the reader has none.
    let path = patched(&dir, "h264-utc-date.mp4", 60, &[0; 8]);
    let frame = video::frame(&path, MAX_PIXELS, &Cancel::never())
        .await
        .expect("a frame")
        .png;
    assert_eq!(
        frame,
        reference(&path, Some("0.5")),
        "still the keyframe at 0.5 s"
    );
}

#[tokio::test]
async fn too_many_pixels_are_refused_before_ffmpeg() {
    match video::frame(&corpus("h264-utc-date.mp4"), 64 * 48 - 1, &Cancel::never()).await {
        Err(VideoError::TooManyPixels { pixels, max }) => {
            assert_eq!((pixels, max), (64 * 48, 64 * 48 - 1));
        }
        other => panic!("not refused for its pixels: {other:?}"),
    }
    // The larger track counts, though the frame comes from the other one.
    let two = corpus("two-video-tracks.mp4");
    assert!(matches!(
        video::frame(&two, 128 * 96 - 1, &Cancel::never()).await,
        Err(VideoError::TooManyPixels { pixels: 12_288, .. })
    ));
    let png = video::frame(&two, 128 * 96, &Cancel::never())
        .await
        .expect("exactly at it")
        .png;
    assert_eq!(png_size(&png), (64, 48));
    // Its sample entry says 64 x 48 too: only ffprobe, decoding the stream,
    // sees 128 x 96.
    let video = fs::read(&two).expect("read");
    let size = find(&video, *b"avc1", 2) + 24;
    let dir = Dir::new();
    let path = patched(&dir, "two-video-tracks.mp4", size, &[0, 64, 0, 48]);
    assert!(matches!(
        video::frame(&path, 64 * 48, &Cancel::never()).await,
        Err(VideoError::TooManyPixels { pixels: 12_288, .. })
    ));
}

#[tokio::test]
async fn what_is_not_a_readable_video_gives_no_frame() {
    assert!(matches!(
        video::frame(&fixture("plain.jpg"), MAX_PIXELS, &Cancel::never()).await,
        Err(VideoError::NotVideo)
    ));
    let dir = Dir::new();
    assert!(matches!(
        video::frame(&dir.0.join("missing.mp4"), MAX_PIXELS, &Cancel::never()).await,
        Err(VideoError::Open(_))
    ));
    let truncated = dir.0.join("truncated.mp4");
    fs::write(
        &truncated,
        &fs::read(corpus("h264-utc-date.mp4")).expect("read")[..200],
    )
    .expect("write");
    assert!(matches!(
        video::frame(&truncated, MAX_PIXELS, &Cancel::never()).await,
        Err(VideoError::Metadata(_))
    ));
}

#[tokio::test]
async fn a_video_whose_samples_are_broken_fails_in_ffmpeg() {
    // `moov` is intact, but every byte after `mdat`'s header is zero: the
    // reader is content, ffmpeg decodes nothing and says so.
    let dir = Dir::new();
    let mut video = fs::read(corpus("h264-utc-date.mp4")).expect("read");
    let samples = video
        .windows(4)
        .position(|window| window == b"mdat")
        .expect("an mdat")
        + 4;
    video[samples..].fill(0);
    let path = dir.0.join("zeroed.mp4");
    fs::write(&path, video).expect("write");
    match video::frame(&path, MAX_PIXELS, &Cancel::never()).await {
        Err(VideoError::Failed { program, message }) => {
            assert_eq!(program, "ffmpeg");
            assert!(message.starts_with("exit status"), "{message}");
            assert!(
                message.len() < 2048 + 64,
                "its stderr is cut: {}",
                message.len()
            );
        }
        other => panic!("{other:?}"),
    }
}
