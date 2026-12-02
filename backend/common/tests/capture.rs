//! Capture date resolution and the EXIF fields it starts from.

use std::io::Cursor;

use common::metadata::{CaptureDate, ImageMetadata, read_image, resolve_capture_date};
use jiff::{Timestamp, civil::date, tz::Offset};

fn read(bytes: &[u8]) -> ImageMetadata {
    read_image(Cursor::new(bytes)).expect("the image must be readable")
}

fn hours(value: i8) -> Offset {
    Offset::constant(value)
}

/// 2026-11-28T12:00:00Z, standing in for "now".
fn uploaded_at() -> Timestamp {
    "2026-11-28T12:00:00Z".parse().expect("valid timestamp")
}

fn millis(text: &str) -> i64 {
    text.parse::<Timestamp>()
        .expect("valid timestamp")
        .as_millisecond()
}

#[test]
fn real_files_carry_their_exif_date_and_camera() {
    let expected = CaptureDate {
        local: date(2024, 6, 15).at(14, 30, 5, 250_000_000),
        offset: Some(hours(2)), // OffsetTimeOriginal wins over OffsetTime
    };
    for bytes in [
        &include_bytes!("fixtures/full-exif.jpg")[..],
        include_bytes!("fixtures/full-exif.webp"),
    ] {
        let metadata = read(bytes);
        assert_eq!(metadata.exif_capture_date, Some(expected));
        assert_eq!(metadata.camera.as_deref(), Some("Canon EOS R5"));
    }
    let plain = read(include_bytes!("fixtures/plain.jpg"));
    assert_eq!(plain.exif_capture_date, None);
    assert_eq!(plain.camera, None);
}

#[test]
fn offset_time_is_used_when_offset_time_original_is_missing_or_malformed() {
    for bytes in [
        &include_bytes!("fixtures/offset-fallback.jpg")[..],
        include_bytes!("fixtures/offset-malformed.jpg"),
    ] {
        let exif = read(bytes).exif_capture_date.expect("the date is read");
        assert_eq!(exif.local, date(2024, 6, 15).at(14, 30, 5, 0));
        assert_eq!(exif.offset, Some(hours(5)));
    }
}

#[test]
fn the_exif_date_wins_when_in_range() {
    let exif = CaptureDate {
        local: date(2024, 6, 15).at(14, 30, 5, 0),
        offset: None,
    };
    let resolved = resolve_capture_date(
        Some(exif),
        millis("2020-01-01T00:00:00Z"),
        Some("Europe/Madrid"),
        uploaded_at(),
    );
    assert_eq!(resolved, exif, "the zone stays unknown, as in the file");
}

#[test]
fn exif_dates_out_of_range_fall_back_to_the_mtime() {
    let mtime = millis("2020-01-01T10:00:00.123Z");
    for local in [
        date(1825, 12, 31).at(23, 59, 59, 0),
        date(2026, 11, 29).at(12, 0, 1, 0), // past now + 1 day
        date(9999, 1, 1).at(0, 0, 0, 0),
    ] {
        let exif = CaptureDate {
            local,
            offset: Some(hours(0)),
        };
        let resolved = resolve_capture_date(Some(exif), mtime, None, uploaded_at());
        assert_eq!(
            resolved.local,
            date(2020, 1, 1).at(10, 0, 0, 123_000_000),
            "{local}"
        );
    }
}

#[test]
fn the_range_bounds_are_inclusive() {
    for local in [
        date(1826, 1, 1).at(0, 0, 0, 0),
        date(2026, 11, 29).at(12, 0, 0, 0),
    ] {
        let exif = CaptureDate {
            local,
            offset: None,
        };
        let resolved = resolve_capture_date(Some(exif), 0, None, uploaded_at());
        assert_eq!(resolved, exif, "{local}");
    }
}

#[test]
fn the_mtime_range_bounds_are_inclusive() {
    for (mtime, local) in [
        ("1826-01-01T00:00:00Z", date(1826, 1, 1).at(0, 0, 0, 0)),
        ("2026-11-29T12:00:00Z", date(2026, 11, 29).at(12, 0, 0, 0)),
    ] {
        let resolved = resolve_capture_date(None, millis(mtime), None, uploaded_at());
        assert_eq!(resolved.local, local, "mtime {mtime}");
    }
}

#[test]
fn utc_sources_become_local_through_the_client_zone() {
    let summer = resolve_capture_date(
        None,
        millis("2024-07-01T10:00:00Z"),
        Some("Europe/Madrid"),
        uploaded_at(),
    );
    assert_eq!(summer.local, date(2024, 7, 1).at(12, 0, 0, 0));
    assert_eq!(summer.offset, Some(hours(2)), "daylight saving time");

    let winter = resolve_capture_date(
        None,
        millis("2024-01-01T10:00:00Z"),
        Some("Europe/Madrid"),
        uploaded_at(),
    );
    assert_eq!(winter.local, date(2024, 1, 1).at(11, 0, 0, 0));
    assert_eq!(winter.offset, Some(hours(1)));
}

#[test]
fn without_a_known_zone_utc_sources_stay_utc() {
    for tz in [
        None,
        Some("Mars/Olympus_Mons"),
        Some(""),
        Some("../../etc/passwd"),
    ] {
        let resolved =
            resolve_capture_date(None, millis("2024-07-01T10:00:00Z"), tz, uploaded_at());
        assert_eq!(resolved.local, date(2024, 7, 1).at(10, 0, 0, 0), "{tz:?}");
        assert_eq!(resolved.offset, Some(hours(0)), "{tz:?}");
    }
}

#[test]
fn mtimes_out_of_range_fall_back_to_the_upload_time() {
    for mtime in [
        millis("1825-12-31T23:59:59Z"),
        millis("2026-11-29T12:00:01Z"),
        i64::MIN,
        i64::MAX,
    ] {
        let resolved = resolve_capture_date(None, mtime, Some("UTC"), uploaded_at());
        assert_eq!(
            resolved.local,
            date(2026, 11, 28).at(12, 0, 0, 0),
            "mtime {mtime}"
        );
        assert_eq!(resolved.offset, Some(hours(0)));
    }
}

#[test]
fn the_upload_time_also_takes_the_client_zone() {
    let resolved = resolve_capture_date(None, i64::MIN, Some("America/Mexico_City"), uploaded_at());
    assert_eq!(resolved.local, date(2026, 11, 28).at(6, 0, 0, 0));
    assert_eq!(resolved.offset, Some(hours(-6)));
}

#[test]
fn utc_sources_keep_milliseconds_only() {
    let instant: Timestamp = "2024-07-01T10:00:00.123456789Z".parse().expect("valid");
    let resolved = resolve_capture_date(None, 0, None, instant);
    // mtime 0 is 1970, in range; the upload time is not used here.
    assert_eq!(resolved.local, date(1970, 1, 1).at(0, 0, 0, 0));
    let resolved = resolve_capture_date(None, i64::MIN, None, instant);
    assert_eq!(resolved.local, date(2024, 7, 1).at(10, 0, 0, 123_000_000));
}
