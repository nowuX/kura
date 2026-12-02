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

/// The dates a file carries, each `None` when it has none or it cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FileDates {
    /// The local date-time written in the file: EXIF `DateTimeOriginal` for a
    /// photo, `com.apple.quicktime.creationdate` for a video.
    pub local: Option<CaptureDate>,
    /// A video's `mvhd` creation time, a UTC instant.
    pub utc: Option<Timestamp>,
}

/// The oldest date any source may give: the oldest surviving photograph.
const OLDEST: Date = Date::constant(1826, 1, 1);
/// How far past "now" a source may be, for clocks slightly ahead.
const AHEAD: SignedDuration = SignedDuration::from_hours(24);

/// Picks the capture date: the file's local date-time, then its UTC creation
/// time, then the client's `mtime`, then the upload time. A source outside
/// 1826-01-01 to one day after `uploaded_at` is ignored. The UTC-only sources
/// become local through `tz` (an IANA zone from the client); without it, or
/// with a zone the bundled database does not know, they stay UTC with `+00:00`.
#[must_use]
pub fn resolve_capture_date(
    file: FileDates,
    mtime_ms: i64,
    tz: Option<&str>,
    uploaded_at: Timestamp,
) -> CaptureDate {
    let latest = uploaded_at.saturating_add(AHEAD).unwrap_or(Timestamp::MAX);
    let latest_local = TimeZone::UTC.to_datetime(latest);
    let oldest_local = OLDEST.to_datetime(Time::midnight());

    if let Some(local) = file
        .local
        .filter(|date| (oldest_local..=latest_local).contains(&date.local))
    {
        return local;
    }
    let oldest = oldest_local
        .to_zoned_datetime(TimeZone::UTC)
        .map_or(Timestamp::MIN, |zoned| zoned.timestamp());
    let in_range = |instant: &Timestamp| (oldest..=latest).contains(instant);
    let instant = file
        .utc
        .filter(in_range)
        .or_else(|| Timestamp::from_millisecond(mtime_ms).ok().filter(in_range))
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
    let text = trim_padding(date_time);
    if text.len() != 19 {
        return None;
    }
    let millis = sub_seconds.and_then(parse_millis).unwrap_or(0);
    let local = date_time_of(text, *b": ", millis)?;
    Some(CaptureDate { local, offset })
}

/// Parses `com.apple.quicktime.creationdate`, ISO 8601: `YYYY-MM-DDTHH:MM:SS`, an
/// optional fraction of a second, then its offset (`±HH:MM`, `±HHMM` or `Z`).
/// A malformed date is absent; a missing or malformed offset leaves the zone
/// unknown without losing the date.
pub(super) fn quicktime_date(text: &[u8]) -> Option<CaptureDate> {
    let (date_time, rest) = trim_padding(text).split_at_checked(19)?;
    let (fraction, offset) = match rest.strip_prefix(b".") {
        Some(after) => after.split_at(after.iter().take_while(|b| b.is_ascii_digit()).count()),
        None => (&[][..], rest),
    };
    let millis = parse_millis(fraction).unwrap_or(0);
    let local = date_time_of(date_time, *b"-T", millis)?;
    let offset = if offset == b"Z" {
        Some(Offset::UTC)
    } else {
        parse_offset(offset)
    };
    Some(CaptureDate { local, offset })
}

/// The text without the NULs and spaces that pad it.
fn trim_padding(text: &[u8]) -> &[u8] {
    let end = text
        .iter()
        .rposition(|&b| b != b'\0' && b != b' ')
        .map_or(0, |last| last + 1);
    &text[..end]
}

/// A 19-byte `YYYY?MM?DD?HH:MM:SS` date-time, with the date's separator and
/// the one before the time, plus its milliseconds.
fn date_time_of(text: &[u8], [date, between]: [u8; 2], millis: i32) -> Option<DateTime> {
    let separators = [(4, date), (7, date), (10, between), (13, b':'), (16, b':')];
    if text.len() != 19 || separators.iter().any(|&(at, byte)| text[at] != byte) {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i16> {
        let part = &text[range];
        part.iter().all(u8::is_ascii_digit).then_some(())?;
        std::str::from_utf8(part).ok()?.parse().ok()
    };
    DateTime::new(
        number(0..4)?,
        i8::try_from(number(5..7)?).ok()?,
        i8::try_from(number(8..10)?).ok()?,
        i8::try_from(number(11..13)?).ok()?,
        i8::try_from(number(14..16)?).ok()?,
        i8::try_from(number(17..19)?).ok()?,
        millis * 1_000_000,
    )
    .ok()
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
    let (sign, h1, h2, m1, m2) = match *trim_padding(text) {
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
    fn quicktime_dates_with_and_without_extras() {
        let at = |nanos| jiff::civil::date(2024, 6, 15).at(14, 30, 5, nanos);
        for (text, nanos, zone) in [
            (&b"2024-06-15T14:30:05+0200"[..], 0, Some(offset(2, 0))),
            (b"2024-06-15T14:30:05-05:30", 0, Some(offset(-5, -30))),
            (b"2024-06-15T14:30:05Z", 0, Some(offset(0, 0))),
            (
                b"2024-06-15T14:30:05.25+0200\0",
                250_000_000,
                Some(offset(2, 0)),
            ),
            (
                b"2024-06-15T14:30:05.123456Z",
                123_000_000,
                Some(offset(0, 0)),
            ),
            (b"2024-06-15T14:30:05", 0, None),
            // A malformed offset only loses the zone.
            (b"2024-06-15T14:30:05+2:00", 0, None),
            (b"2024-06-15T14:30:05+15:00", 0, None),
            (b"2024-06-15T14:30:05 extra", 0, None),
            (b"2024-06-15T14:30:05.+0200", 0, Some(offset(2, 0))),
        ] {
            let date = quicktime_date(text).expect("valid date");
            assert_eq!(date.local, at(nanos), "input {text:?}");
            assert_eq!(date.offset, zone, "input {text:?}");
        }
    }

    #[test]
    fn malformed_quicktime_dates_are_absent() {
        for text in [
            &b""[..],
            b"2024:06:15 14:30:05",
            b"2024-06-15 14:30:05+0200",
            b"2024-06-15T14:30+0200",
            b"2024-02-30T10:00:00Z",
            b"0000-00-00T00:00:00Z",
            b"+024-06-15T14:30:05Z",
            "2024-06-15T14:30:0é".as_bytes(),
        ] {
            assert_eq!(quicktime_date(text), None, "input {text:?}");
        }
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
