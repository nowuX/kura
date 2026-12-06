//! A video's frame (design/derived-images.md): the dimensions checked against
//! `max_image_pixels` (the reader's coded sizes, then every video stream
//! ffprobe reports), then one frame taken by ffmpeg from the track ingest
//! showed, turned by its display matrix: the first keyframe at or after 10 %
//! of the duration, or the first frame. Both run as limited children with
//! one thread, reading only the original as MOV (design/security.md).

use std::{
    ffi::OsString,
    fs::File,
    io,
    path::{self, Path},
    time::Duration,
};

use common::{
    bench::{Bench, Stage},
    metadata::{self, Metadata, ReadError, VideoMetadata},
};
use serde::Deserialize;

use crate::subprocess::{Cancel, Finished, Limits, Output, OutputError, Subprocess};

/// ffprobe's limits (design/architecture.md): it reads headers in 263 MiB at
/// most, and writes only to its pipe.
const FFPROBE_LIMITS: Limits = Limits {
    address_space: 512 * 1024 * 1024,
    file_size: 0,
};
/// ffmpeg's limits: an 8K HEVC frame takes 0.94 GiB and any 8-bit 200 MP frame
/// 2.4 GiB at most, decoded and encoded again; it writes only to its pipe.
const FFMPEG_LIMITS: Limits = Limits {
    address_space: 3 * 1024 * 1024 * 1024,
    file_size: 0,
};
/// Largest ffprobe answer read: a stream is a few dozen bytes of JSON.
const MAX_PROBE: u64 = 4 * 1024 * 1024;
/// Room for the PNG framing of a frame.
const PNG_FRAMING: u64 = 1024 * 1024;
/// Largest frame taken, held in memory and then written to the decoder's
/// `TMPDIR` (design/deployment.md): any 8-bit 8K frame, even of noise, takes
/// 100 MB at most, and a real one 56.
const MAX_FRAME: u64 = 128 * 1024 * 1024;
/// Pixel count at or below which temporary frame PNGs skip zlib compression
/// (~27 MiB max uncompressed, keeping 4 concurrent frames well within the
/// 256 MiB `/tmp` tmpfs). Larger frames use fast zlib level 1 to prevent
/// low-entropy decompression amplification and keep four 8K frames under 256 MiB.
const UNCOMPRESSED_PNG_MAX_PIXELS: u64 = 9_000_000;
/// What ffprobe and ffmpeg read: only a local file, as MOV (which MP4 is to
/// libavformat), never a reference to another one.
const INPUT_OPTIONS: [&str; 10] = [
    "-threads",
    "1",
    "-f",
    "mov",
    "-protocol_whitelist",
    "file",
    "-enable_drefs",
    "0",
    "-loglevel",
    "error",
];

/// Why a video gave no frame.
#[derive(Debug, thiserror::Error)]
pub enum VideoError {
    #[error("cannot open the original: {0}")]
    Open(#[source] io::Error),
    #[error(transparent)]
    Metadata(#[from] ReadError),
    #[error("the original is not a video")]
    NotVideo,
    /// Its coded size, or a stream ffprobe reports, holds more pixels than
    /// `max_image_pixels`.
    #[error("the video has {pixels} pixels, more than max_image_pixels ({max})")]
    TooManyPixels { pixels: u64, max: u64 },
    #[error("cannot run {program}: {source}")]
    Start {
        program: &'static str,
        source: io::Error,
    },
    /// The message comes from ffprobe or ffmpeg and can echo bytes from the file.
    #[error("{program} failed: {message}")]
    Failed {
        program: &'static str,
        message: String,
    },
    #[error("ffprobe answered something else: {0}")]
    Probe(#[source] serde_json::Error),
    #[error("ffmpeg found no frame")]
    NoFrame,
    #[error("the job was cancelled")]
    Cancelled,
}

/// A video's frame, and what the image step cannot read from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// An 8-bit RGB PNG, turned upright.
    pub png: Vec<u8>,
    /// The camera name from the video's metadata.
    pub camera: Option<String>,
}

/// What ffprobe tells of a video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Probe {
    /// The pixels of its largest video stream; 0 with none.
    pub largest_pixels: u64,
    /// The container's duration, when it has one above zero.
    pub duration: Option<Duration>,
}

impl Probe {
    /// Reads ffprobe's JSON answer.
    ///
    /// # Errors
    ///
    /// When it is not the JSON asked for.
    pub fn parse(json: &[u8]) -> Result<Self, serde_json::Error> {
        #[derive(Deserialize)]
        struct Answer {
            #[serde(default)]
            streams: Vec<Stream>,
            format: Option<Container>,
        }
        #[derive(Deserialize)]
        struct Stream {
            codec_type: Option<String>,
            width: Option<u32>,
            height: Option<u32>,
            // What the decoder allocates, which cropping can hide from
            // `width` and `height`.
            coded_width: Option<u32>,
            coded_height: Option<u32>,
        }
        #[derive(Deserialize)]
        struct Container {
            duration: Option<String>,
        }
        let answer: Answer = serde_json::from_slice(json)?;
        let largest_pixels = answer
            .streams
            .iter()
            .filter(|stream| stream.codec_type.as_deref() == Some("video"))
            .map(|stream| {
                let pixels = |width: Option<u32>, height: Option<u32>| {
                    u64::from(width.unwrap_or(0)) * u64::from(height.unwrap_or(0))
                };
                pixels(stream.width, stream.height)
                    .max(pixels(stream.coded_width, stream.coded_height))
            })
            .max()
            .unwrap_or(0);
        let duration = answer
            .format
            .and_then(|format| format.duration)
            .and_then(|seconds| seconds.trim().parse::<f64>().ok())
            .filter(|seconds| *seconds > 0.0)
            .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok());
        Ok(Self {
            largest_pixels,
            duration,
        })
    }
}

/// Pipeline stages timed while extracting a video's frame.
#[derive(Clone, Copy, Debug)]
pub(crate) enum VideoStage {
    Metadata,
    Ffprobe,
    Ffmpeg,
}

impl Stage for VideoStage {
    type Slots = [u64; 3];

    fn index(self) -> usize {
        match self {
            Self::Metadata => 0,
            Self::Ffprobe => 1,
            Self::Ffmpeg => 2,
        }
    }
}

pub(crate) type VideoBench = Bench<VideoStage>;

/// The frame of the video at `path`, once its dimensions pass
/// `max_image_pixels`; `cancel` kills the child that runs and starts no other.
///
/// # Errors
///
/// [`VideoError`] when it is not a readable video, has too many pixels,
/// ffprobe or ffmpeg fail or find no frame, or it is cancelled.
pub async fn frame(
    path: &Path,
    max_image_pixels: u64,
    cancel: &Cancel,
) -> Result<Frame, VideoError> {
    frame_with_bench(path, max_image_pixels, cancel, &mut VideoBench::start()).await
}

/// [`frame`] recording metadata, `ffprobe` and `ffmpeg` stage timings into
/// `bench` when `bench-timing` is enabled.
///
/// # Errors
///
/// Same as [`frame`].
pub(crate) async fn frame_with_bench(
    path: &Path,
    max_image_pixels: u64,
    cancel: &Cancel,
    bench: &mut VideoBench,
) -> Result<Frame, VideoError> {
    let video = bench
        .measure_async(VideoStage::Metadata, read(path))
        .await?;
    let check = |pixels: u64| {
        if pixels > max_image_pixels {
            Err(VideoError::TooManyPixels {
                pixels,
                max: max_image_pixels,
            })
        } else {
            Ok(pixels)
        }
    };
    // Before ffprobe and ffmpeg run at all.
    let coded = check(video.dimensions.pixels())?;
    let input = input(path).map_err(VideoError::Open)?;
    let probe = bench
        .measure_async(VideoStage::Ffprobe, probe(&input, cancel))
        .await?;
    // ffmpeg may decode a stream the reader does not count.
    let largest = check(coded.max(probe.largest_pixels))?;
    let max_png = largest
        .saturating_mul(3)
        .saturating_add(largest / 10 + PNG_FRAMING)
        .min(MAX_FRAME);
    let duration = video
        .duration_ms
        .map(Duration::from_millis)
        .or(probe.duration);
    // A seek ffmpeg cannot take is past every keyframe anyway.
    let mut png = None;
    if let Some(at) = duration.and_then(|duration| seek(duration / 10)) {
        png = bench
            .measure_async(
                VideoStage::Ffmpeg,
                extract(
                    &input,
                    video.shown_track_id,
                    Some(&at),
                    largest,
                    max_png,
                    cancel,
                ),
            )
            .await?;
    }
    if png.is_none() {
        png = bench
            .measure_async(
                VideoStage::Ffmpeg,
                extract(&input, video.shown_track_id, None, largest, max_png, cancel),
            )
            .await?;
    }
    Ok(Frame {
        png: png.ok_or(VideoError::NoFrame)?,
        camera: video.camera,
    })
}

/// The reader's view of the video, off the async workers.
async fn read(path: &Path) -> Result<VideoMetadata, VideoError> {
    let path = path.to_owned();
    let read = tokio::task::spawn_blocking(move || {
        let file = File::open(path).map_err(VideoError::Open)?;
        Ok::<_, VideoError>(metadata::read(file)?)
    })
    .await
    .map_err(|error| VideoError::Open(io::Error::other(error)))?;
    match read? {
        Metadata::Video(video) => Ok(video),
        Metadata::Image(_) => Err(VideoError::NotVideo),
    }
}

/// `at` as ffmpeg's `-ss` takes it: whole microseconds, rounded up so it is
/// never before `at`; `None` past what ffmpeg holds (`i64` microseconds).
fn seek(at: Duration) -> Option<String> {
    let micros = at.as_micros() + u128::from(!at.subsec_nanos().is_multiple_of(1000));
    i64::try_from(micros).ok()?;
    Some(format!("{}.{:06}", micros / 1_000_000, micros % 1_000_000))
}

/// The input as ffprobe and ffmpeg take it: an absolute `file:` URL, so no
/// part of the path is read as another protocol or option.
fn input(path: &Path) -> io::Result<OsString> {
    let mut input = OsString::from("file:");
    input.push(path::absolute(path)?);
    Ok(input)
}

async fn probe(input: &OsString, cancel: &Cancel) -> Result<Probe, VideoError> {
    let mut arguments: Vec<OsString> = ["-hide_banner"].map(OsString::from).to_vec();
    arguments.extend(INPUT_OPTIONS.map(OsString::from));
    arguments.extend(
        [
            "-show_entries",
            "stream=codec_type,width,height,coded_width,coded_height:format=duration",
            "-of",
            "json",
        ]
        .map(OsString::from),
    );
    arguments.push(input.clone());
    let output = run("ffprobe", arguments, FFPROBE_LIMITS, MAX_PROBE, cancel).await?;
    Probe::parse(&output.stdout).map_err(VideoError::Probe)
}

/// Encoder options for the temporary RGB PNG frame.
const fn png_encoding_args(pixels: u64) -> &'static [&'static str] {
    if pixels <= UNCOMPRESSED_PNG_MAX_PIXELS {
        // Throwaway frame decoded right away: skip zlib compression and
        // row predictors while keeping identical 8-bit RGB pixels.
        &["-compression_level", "0", "-pred", "none"]
    } else {
        // Fast zlib compression bounds `/tmp` use for 8K+ and low-entropy
        // frames while keeping extraction quick.
        &["-compression_level", "1"]
    }
}

/// One frame of the track `track_id` (the first video stream without one):
/// the first keyframe at or after `at` (a [`seek`]), or the first frame. `None` when
/// there is no such frame.
async fn extract(
    input: &OsString,
    track_id: Option<u32>,
    at: Option<&str>,
    largest_pixels: u64,
    max_png: u64,
    cancel: &Cancel,
) -> Result<Option<Vec<u8>>, VideoError> {
    let mut arguments: Vec<OsString> = ["-nostdin", "-hide_banner"].map(OsString::from).to_vec();
    arguments.extend(INPUT_OPTIONS.map(OsString::from));
    if let Some(at) = at {
        // The demuxer reads only keyframes, whatever the codec, so the first
        // one at or after the seek is the first frame out.
        arguments.extend(["-discard", "nokey", "-ss", at].map(OsString::from));
    }
    arguments.push("-i".into());
    arguments.push(input.clone());
    let stream = track_id.map_or_else(|| "0:v:0".to_owned(), |id| format!("0:i:{id}"));
    arguments.extend(["-map".into(), stream.into()]);
    arguments.extend(
        [
            "-frames:v",
            "1",
            "-threads",
            "1",
            "-filter_threads",
            "1",
            "-f",
            "image2pipe",
            "-c:v",
            "png",
        ]
        .map(OsString::from),
    );
    arguments.extend(
        png_encoding_args(largest_pixels)
            .iter()
            .copied()
            .map(OsString::from),
    );
    arguments.extend(["-pix_fmt", "rgb24", "pipe:1"].map(OsString::from));
    let output = run("ffmpeg", arguments, FFMPEG_LIMITS, max_png, cancel).await?;
    Ok((!output.stdout.is_empty()).then_some(output.stdout))
}

/// Runs `program` until it ends or is cancelled, killing its group either
/// way; none starts once cancelled.
async fn run(
    program: &'static str,
    arguments: Vec<OsString>,
    limits: Limits,
    max_stdout: u64,
    cancel: &Cancel,
) -> Result<Output, VideoError> {
    if cancel.is_cancelled() {
        return Err(VideoError::Cancelled);
    }
    let child = Subprocess::start(Path::new(program), arguments, limits)
        .map_err(|source| VideoError::Start { program, source })?;
    let Finished { output, status } = child
        .finish(max_stdout, cancel.clone())
        .await
        .ok_or(VideoError::Cancelled)?;
    let failed = |message: String| VideoError::Failed { program, message };
    let output = output.map_err(|error| match error {
        OutputError::TooLarge(limit) => failed(format!("it wrote more than {limit} bytes")),
        OutputError::Io(error) => failed(error.to_string()),
    })?;
    let status = status.map_err(|error| failed(error.to_string()))?;
    if status.success() {
        Ok(output)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(failed(format!("{status}: {}", stderr.trim())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_largest_video_stream_and_the_duration_are_read() {
        let json = br#"{
            "streams": [
                { "codec_type": "video", "width": 64, "height": 48 },
                { "codec_type": "audio" },
                { "codec_type": "video", "width": 4000, "height": 3000 },
                { "codec_type": "data", "width": 99999, "height": 99999 }
            ],
            "format": { "duration": "2.500000" }
        }"#;
        assert_eq!(
            Probe::parse(json).expect("parsed"),
            Probe {
                largest_pixels: 12_000_000,
                duration: Some(Duration::from_millis(2500)),
            }
        );
    }

    #[test]
    fn a_cropped_stream_counts_its_coded_size() {
        let json = br#"{ "streams": [{ "codec_type": "video", "width": 64, "height": 48,
            "coded_width": 16384, "coded_height": 16384 }] }"#;
        let probe = Probe::parse(json).expect("parsed");
        assert_eq!(probe.largest_pixels, 16384 * 16384);
    }

    #[test]
    fn a_seek_is_never_before_its_time() {
        for (at, expected) in [
            (Duration::from_millis(200), Some("0.200000")),
            (Duration::from_nanos(500_400_001), Some("0.500401")),
            (
                Duration::from_secs(3600) + Duration::from_micros(7),
                Some("3600.000007"),
            ),
            (
                Duration::from_micros(i64::MAX.unsigned_abs()),
                Some("9223372036854.775807"),
            ),
            (Duration::from_micros(i64::MAX.unsigned_abs() + 1), None),
            (Duration::MAX, None),
        ] {
            assert_eq!(seek(at).as_deref(), expected, "{at:?}");
        }
    }

    #[test]
    fn missing_or_odd_values_are_absent() {
        for json in [
            &b"{}"[..],
            br#"{ "streams": [], "format": {} }"#,
            br#"{ "format": { "duration": "N/A" } }"#,
            br#"{ "format": { "duration": "0.000000" } }"#,
            br#"{ "format": { "duration": "-1" } }"#,
            br#"{ "format": { "duration": "inf" } }"#,
            br#"{ "streams": [{ "codec_type": "video" }] }"#,
        ] {
            assert_eq!(
                Probe::parse(json).expect("parsed"),
                Probe {
                    largest_pixels: 0,
                    duration: None,
                },
                "{}",
                String::from_utf8_lossy(json)
            );
        }
        assert!(Probe::parse(b"not json").is_err());
    }

    #[test]
    fn png_compression_is_enabled_above_4k_threshold() {
        for pixels in [0, 1920 * 1080, 3840 * 2160, UNCOMPRESSED_PNG_MAX_PIXELS] {
            assert_eq!(
                png_encoding_args(pixels),
                ["-compression_level", "0", "-pred", "none"],
                "frames up to 4K threshold ({pixels} pixels) skip PNG compression"
            );
        }
        for pixels in [UNCOMPRESSED_PNG_MAX_PIXELS + 1, 7680 * 4320, 200_000_000] {
            assert_eq!(
                png_encoding_args(pixels),
                ["-compression_level", "1"],
                "frames above 4K threshold ({pixels} pixels) enable fast PNG compression"
            );
        }
    }
}
