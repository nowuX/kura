//! Parsers shared by the config keys, each naming its key on failure.

use std::{ops::RangeInclusive, path::Path, time::Duration};

use super::ConfigError;

/// Checks that an integer key lies in its range.
pub(crate) fn in_range(
    key: &str,
    value: u32,
    range: &RangeInclusive<u32>,
) -> Result<u32, ConfigError> {
    if range.contains(&value) {
        Ok(value)
    } else {
        Err(ConfigError::invalid(
            key,
            format!(
                "must be between {} and {}, got {value}",
                range.start(),
                range.end()
            ),
        ))
    }
}

/// Parses a duration written as a whole number and one unit: `90s`, `15m`, `2h`.
pub(crate) fn duration(
    key: &str,
    text: &str,
    range: &RangeInclusive<Duration>,
) -> Result<Duration, ConfigError> {
    let invalid = || {
        ConfigError::invalid(
            key,
            format!("must be a whole number followed by s, m or h (90s, 15m, 2h), got {text:?}"),
        )
    };
    let unit_start = text
        .find(|c: char| !c.is_ascii_digit())
        .ok_or_else(invalid)?;
    let (number, unit) = text.split_at(unit_start);
    let number: u64 = number.parse().map_err(|_| invalid())?;
    let seconds_per_unit = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        _ => return Err(invalid()),
    };
    let value = number
        .checked_mul(seconds_per_unit)
        .map(Duration::from_secs)
        .ok_or_else(invalid)?;
    if range.contains(&value) {
        Ok(value)
    } else {
        Err(ConfigError::invalid(
            key,
            format!(
                "must be between {} and {}, got {text}",
                display_duration(*range.start()),
                display_duration(*range.end())
            ),
        ))
    }
}

/// Bytes in each size unit, largest first.
const SIZE_UNITS: [(&str, u64); 4] = [
    ("TiB", 1 << 40),
    ("GiB", 1 << 30),
    ("MiB", 1 << 20),
    ("KiB", 1 << 10),
];

/// Parses a size written as a whole number and one unit, in bytes: `512MiB`,
/// `10GiB`; never bare bytes.
pub(crate) fn size(key: &str, text: &str, range: &RangeInclusive<u64>) -> Result<u64, ConfigError> {
    let invalid = || {
        ConfigError::invalid(
            key,
            format!(
                "must be a whole number followed by KiB, MiB, GiB or TiB (512MiB, 10GiB), got {text:?}"
            ),
        )
    };
    let unit_start = text
        .find(|c: char| !c.is_ascii_digit())
        .ok_or_else(invalid)?;
    let (number, unit) = text.split_at(unit_start);
    let number: u64 = number.parse().map_err(|_| invalid())?;
    let bytes_per_unit = SIZE_UNITS
        .iter()
        .find_map(|&(name, bytes)| (name == unit).then_some(bytes))
        .ok_or_else(invalid)?;
    let value = number.checked_mul(bytes_per_unit).ok_or_else(invalid)?;
    if range.contains(&value) {
        Ok(value)
    } else {
        Err(ConfigError::invalid(
            key,
            format!(
                "must be between {} and {}, got {text}",
                display_size(*range.start()),
                display_size(*range.end())
            ),
        ))
    }
}

/// Writes a size back in the largest unit that divides it exactly; zero as
/// `0MiB`, as the spec writes it.
fn display_size(value: u64) -> String {
    if value == 0 {
        return "0MiB".to_owned();
    }
    let (unit, bytes) = SIZE_UNITS
        .into_iter()
        .find(|&(_, bytes)| value.is_multiple_of(bytes))
        .unwrap_or(("B", 1));
    format!("{}{unit}", value / bytes)
}

/// Writes a duration back in the largest unit that divides it exactly.
fn display_duration(value: Duration) -> String {
    let seconds = value.as_secs();
    if seconds.is_multiple_of(3600) {
        format!("{}h", seconds / 3600)
    } else if seconds.is_multiple_of(60) {
        format!("{}m", seconds / 60)
    } else {
        format!("{seconds}s")
    }
}

/// Refuses an empty path, which would silently mean the working directory.
pub(crate) fn path(key: &str, value: &Path) -> Result<(), ConfigError> {
    if value.as_os_str().is_empty() {
        Err(ConfigError::invalid(key, "must not be empty"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RANGE: RangeInclusive<Duration> = Duration::from_mins(1)..=Duration::from_hours(6);

    #[test]
    fn durations_in_each_unit() {
        for (text, seconds) in [("90s", 90), ("15m", 900), ("2h", 7200), ("6h", 21_600)] {
            let got = duration("k", text, &RANGE).expect("valid duration");
            assert_eq!(got, Duration::from_secs(seconds), "input {text:?}");
        }
    }

    #[test]
    fn malformed_durations_name_the_key() {
        for text in [
            "",
            "90",
            "s",
            "1.5h",
            "-5m",
            "10 m",
            "10d",
            "1h30m",
            "99999999999999999999h",
        ] {
            let error =
                duration("limits.job_deadline", text, &RANGE).expect_err("invalid duration");
            assert!(
                error.to_string().starts_with("limits.job_deadline: "),
                "input {text:?}: {error}"
            );
        }
    }

    #[test]
    fn durations_outside_the_range_are_refused() {
        let error = duration("k", "59s", &RANGE).expect_err("below the range");
        assert_eq!(error.to_string(), "k: must be between 1m and 6h, got 59s");
        assert!(duration("k", "361m", &RANGE).is_err(), "above the range");
    }

    const SIZES: RangeInclusive<u64> = 0..=(1 << 40);

    #[test]
    fn sizes_in_each_unit() {
        for (text, bytes) in [
            ("0MiB", 0),
            ("64KiB", 64 << 10),
            ("512MiB", 512 << 20),
            ("10GiB", 10 << 30),
            ("1TiB", 1 << 40),
        ] {
            assert_eq!(
                size("k", text, &SIZES).expect(text),
                bytes,
                "input {text:?}"
            );
        }
    }

    #[test]
    fn malformed_sizes_name_the_key() {
        for text in [
            "",
            "512",
            "MiB",
            "1.5GiB",
            "-1MiB",
            "10 GiB",
            "10gib",
            "10GB",
            "10G",
            "1TiB2",
            "99999999999999999999TiB",
            "16777216TiB",
        ] {
            let error = size("max_upload_size", text, &SIZES).expect_err("invalid size");
            assert!(
                error.to_string().starts_with("max_upload_size: "),
                "input {text:?}: {error}"
            );
        }
    }

    #[test]
    fn sizes_outside_the_range_are_refused() {
        let error = size("k", "2TiB", &SIZES).expect_err("above the range");
        assert_eq!(
            error.to_string(),
            "k: must be between 0MiB and 1TiB, got 2TiB"
        );
        let error = size("k", "1023KiB", &((1 << 20)..=(1 << 40))).expect_err("below the range");
        assert_eq!(
            error.to_string(),
            "k: must be between 1MiB and 1TiB, got 1023KiB"
        );
    }

    #[test]
    fn integers_outside_the_range_are_refused() {
        assert_eq!(in_range("k", 1, &(1..=100)).expect("in range"), 1);
        let error = in_range("k", 0, &(1..=100)).expect_err("below the range");
        assert_eq!(error.to_string(), "k: must be between 1 and 100, got 0");
    }
}
