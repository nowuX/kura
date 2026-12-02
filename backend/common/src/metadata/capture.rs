//! The capture date: which source wins and how it becomes a local date-time.

use jiff::{
    SignedDuration, Timestamp,
    civil::{Date, DateTime, Time},
    tz::{Offset, TimeZone},
};

/// A capture date as stored: the local date-time, which the library key and the
/// timeline use, plus the UTC offset when the source says it. Precise to the
/// millisecond.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CaptureDate {
    pub local: DateTime,
    pub offset: Option<Offset>,
}

/// The oldest date any source may give: the oldest surviving photograph.
const OLDEST: Date = Date::constant(1826, 1, 1);
/// How far past "now" a source may be, for clocks slightly ahead.
const AHEAD: SignedDuration = SignedDuration::from_hours(24);

/// Picks the capture date: EXIF `DateTimeOriginal`, then the client's `mtime`,
/// then the upload time. A source outside 1826-01-01 to one day after `uploaded_at`
/// is ignored. The UTC-only sources become local through `tz` (an IANA zone from
/// the client); without it, or with a zone the bundled database does not know,
/// they stay UTC with `+00:00`.
#[must_use]
pub fn resolve_capture_date(
    exif: Option<CaptureDate>,
    mtime_ms: i64,
    tz: Option<&str>,
    uploaded_at: Timestamp,
) -> CaptureDate {
    let latest = uploaded_at.saturating_add(AHEAD).unwrap_or(Timestamp::MAX);
    let latest_local = TimeZone::UTC.to_datetime(latest);
    let oldest_local = OLDEST.to_datetime(Time::midnight());

    if let Some(exif) = exif.filter(|e| (oldest_local..=latest_local).contains(&e.local)) {
        return exif;
    }
    let oldest = oldest_local
        .to_zoned_datetime(TimeZone::UTC)
        .map_or(Timestamp::MIN, |zoned| zoned.timestamp());
    let instant = Timestamp::from_millisecond(mtime_ms)
        .ok()
        .filter(|t| (oldest..=latest).contains(t))
        .unwrap_or(uploaded_at);
    let zone = tz
        .and_then(|name| TimeZone::get(name).ok())
        .unwrap_or(TimeZone::UTC);
    let zoned = instant.to_zoned_datetime(zone);
    CaptureDate {
        local: truncate_to_millis(zoned.datetime()),
        offset: Some(zoned.offset()),
    }
}

fn truncate_to_millis(value: DateTime) -> DateTime {
    let nanos = value.subsec_nanosecond();
    value
        .with()
        .subsec_nanosecond(nanos - nanos % 1_000_000)
        .build()
        .unwrap_or(value)
}

/// Parses EXIF `DateTimeOriginal` (`YYYY:MM:DD HH:MM:SS`) with its optional
/// sub-seconds text and parsed offset. A malformed date is absent; malformed
/// sub-seconds are ignored.
pub(super) fn exif_date(
    date_time: &[u8],
    sub_seconds: Option<&[u8]>,
    offset: Option<Offset>,
) -> Option<CaptureDate> {
    let text = std::str::from_utf8(date_time)
        .ok()?
        .trim_end_matches(['\0', ' ']);
    let bytes = text.as_bytes();
    if bytes.len() != 19 || bytes[4] != b':' || bytes[7] != b':' || bytes[10] != b' ' {
        return None;
    }
    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i16> {
        let part = text.get(range)?;
        part.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    let millis = sub_seconds.and_then(parse_millis).unwrap_or(0);
    let local = DateTime::new(
        number(0..4)?,
        i8::try_from(number(5..7)?).ok()?,
        i8::try_from(number(8..10)?).ok()?,
        i8::try_from(number(11..13)?).ok()?,
        i8::try_from(number(14..16)?).ok()?,
        i8::try_from(number(17..19)?).ok()?,
        millis * 1_000_000,
    )
    .ok()?;
    Some(CaptureDate { local, offset })
}

/// `SubSecTimeOriginal`: decimal digits of a second, up to a NUL and padded
/// with spaces; the first three give milliseconds.
fn parse_millis(text: &[u8]) -> Option<i32> {
    let end = text.iter().position(|&b| b == b'\0').unwrap_or(text.len());
    let digits = text[..end].trim_ascii();
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut millis = 0;
    for position in 0..3 {
        let digit = digits.get(position).map_or(0, |&b| i32::from(b - b'0'));
        millis = millis * 10 + digit;
    }
    Some(millis)
}

/// `±HH:MM` or `±HHMM`, between -12:00 and +14:00 in whole minutes, padded
/// with NULs or spaces.
pub(super) fn parse_offset(text: &[u8]) -> Option<Offset> {
    let end = text
        .iter()
        .rposition(|&b| b != b'\0' && b != b' ')
        .map_or(0, |last| last + 1);
    let (sign, h1, h2, m1, m2) = match text[..end] {
        [b'+', h1, h2, b':', m1, m2] | [b'+', h1, h2, m1, m2] => (1, h1, h2, m1, m2),
        [b'-', h1, h2, b':', m1, m2] | [b'-', h1, h2, m1, m2] => (-1, h1, h2, m1, m2),
        _ => return None,
    };
    if ![h1, h2, m1, m2].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let digit = |b: u8| i32::from(b - b'0');
    let hours = digit(h1) * 10 + digit(h2);
    let minutes = digit(m1) * 10 + digit(m2);
    if minutes >= 60 {
        return None;
    }
    let total_minutes = sign * (hours * 60 + minutes);
    if !(-12 * 60..=14 * 60).contains(&total_minutes) {
        return None;
    }
    Offset::from_seconds(total_minutes * 60).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offset(hours: i8, minutes: i8) -> Offset {
        let seconds = (i32::from(hours) * 60 + i32::from(minutes)) * 60;
        Offset::from_seconds(seconds).expect("valid offset")
    }

    #[test]
    fn offsets_in_both_forms() {
        assert_eq!(parse_offset(b"+02:00"), Some(offset(2, 0)));
        assert_eq!(parse_offset(b"-0530"), Some(offset(-5, -30)));
        assert_eq!(
            parse_offset(b"+00:00"),
            Some(offset(0, 0)),
            "UTC is a real offset"
        );
        assert_eq!(parse_offset(b"+14:00\0"), Some(offset(14, 0)));
        assert_eq!(parse_offset(b"-12:00"), Some(offset(-12, 0)));
    }

    #[test]
    fn malformed_or_out_of_range_offsets_are_unknown() {
        for text in [
            &b""[..],
            b"+02",
            b"02:00",
            b"+2:00",
            b"+02:60",
            b"+14:01",
            b"-12:30",
            b"   :  ",
            b"Z",
            b"+0a:00",
            b"+\xFF\xFF:00",
            "+🦀".as_bytes(),
            "+aéa".as_bytes(),
            "+0é00".as_bytes(),
        ] {
            assert_eq!(parse_offset(text), None, "input {text:?}");
        }
    }

    #[test]
    fn sub_seconds_give_milliseconds() {
        for (text, millis) in [
            (&b"5"[..], 500),
            (b"12", 120),
            (b"123", 123),
            (b"123456", 123),
            (b"042\0", 42),
        ] {
            assert_eq!(parse_millis(text), Some(millis), "input {text:?}");
        }
        for text in [&b""[..], b"ab", b"-1", b"\0", b"1 2 3", b"   "] {
            assert_eq!(parse_millis(text), None, "input {text:?}");
        }
    }

    #[test]
    fn exif_dates_with_and_without_extras() {
        let date =
            exif_date(b"2024:06:15 14:30:05", Some(b" 25 "), Some(offset(2, 0))).expect("valid");
        assert_eq!(
            date.local,
            jiff::civil::date(2024, 6, 15).at(14, 30, 5, 250_000_000)
        );
        assert_eq!(date.offset, Some(offset(2, 0)));

        let bare = exif_date(b"2024:06:15 14:30:05\0", Some(b"x"), None).expect("valid");
        assert_eq!(bare.local, jiff::civil::date(2024, 6, 15).at(14, 30, 5, 0));
        assert_eq!(bare.offset, None);
    }

    #[test]
    fn malformed_exif_dates_are_absent() {
        for text in [
            &b""[..],
            b"0000:00:00 00:00:00",
            b"    :  :     :  :  ",
            b"2024:02:30 10:00:00",
            b"2024:06:15 24:00:00",
            b"2024-06-15 14:30:05",
            b"2024:06:15T14:30:05",
            b"2024:06:15 14:30",
            b"+024:06:15 14:30:0",
            b"2024:06:15 14:30:05 extra",
        ] {
            assert_eq!(exif_date(text, None, None), None, "input {text:?}");
        }
    }
}
