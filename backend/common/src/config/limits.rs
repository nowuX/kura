use std::{ops::RangeInclusive, time::Duration};

use serde::Deserialize;

use super::{ConfigError, value};

/// The `[limits]` table of `api`'s `kura.toml`. A missing key takes the
/// release default, so a better default reaches every instance that never set it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// Active sessions per user; a new sign-in ends the least recently used one.
    pub sessions_per_user: u32,
    /// Days without use before a session expires.
    pub session_lifetime_days: u32,
    /// API keys per user; one more is refused.
    pub api_keys_per_user: u32,
    /// Open event streams per user; another closes the oldest.
    pub sse_streams_per_user: u32,
    /// Uploads in progress at once per user.
    pub uploads_per_user: u32,
    /// Maximum run time of a `codec` job, sent with each job.
    pub job_deadline: Duration,
}

const SESSIONS_PER_USER: RangeInclusive<u32> = 1..=100;
const SESSION_LIFETIME_DAYS: RangeInclusive<u32> = 1..=365;
const API_KEYS_PER_USER: RangeInclusive<u32> = 1..=1000;
const SSE_STREAMS_PER_USER: RangeInclusive<u32> = 1..=100;
const UPLOADS_PER_USER: RangeInclusive<u32> = 1..=64;
const JOB_DEADLINE: RangeInclusive<Duration> = Duration::from_mins(1)..=Duration::from_hours(6);

/// Six times the worst real case (design/configuration.md).
const DEFAULT_JOB_DEADLINE: Duration = Duration::from_mins(2);

impl Default for Limits {
    fn default() -> Self {
        Self {
            sessions_per_user: 10,
            session_lifetime_days: 30,
            api_keys_per_user: 50,
            sse_streams_per_user: 20,
            uploads_per_user: 16,
            job_deadline: DEFAULT_JOB_DEADLINE,
        }
    }
}

/// `[limits]` as written in the file; every key is optional.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LimitsFile {
    sessions_per_user: Option<u32>,
    session_lifetime_days: Option<u32>,
    api_keys_per_user: Option<u32>,
    sse_streams_per_user: Option<u32>,
    uploads_per_user: Option<u32>,
    job_deadline: Option<String>,
}

impl LimitsFile {
    pub(super) fn validate(self) -> Result<Limits, ConfigError> {
        let defaults = Limits::default();
        let integer = |key: &str, value: Option<u32>, default, range| {
            value.map_or(Ok(default), |v| value::in_range(key, v, range))
        };
        Ok(Limits {
            sessions_per_user: integer(
                "limits.sessions_per_user",
                self.sessions_per_user,
                defaults.sessions_per_user,
                &SESSIONS_PER_USER,
            )?,
            session_lifetime_days: integer(
                "limits.session_lifetime_days",
                self.session_lifetime_days,
                defaults.session_lifetime_days,
                &SESSION_LIFETIME_DAYS,
            )?,
            api_keys_per_user: integer(
                "limits.api_keys_per_user",
                self.api_keys_per_user,
                defaults.api_keys_per_user,
                &API_KEYS_PER_USER,
            )?,
            sse_streams_per_user: integer(
                "limits.sse_streams_per_user",
                self.sse_streams_per_user,
                defaults.sse_streams_per_user,
                &SSE_STREAMS_PER_USER,
            )?,
            uploads_per_user: integer(
                "limits.uploads_per_user",
                self.uploads_per_user,
                defaults.uploads_per_user,
                &UPLOADS_PER_USER,
            )?,
            job_deadline: self
                .job_deadline
                .map_or(Ok(defaults.job_deadline), |text| {
                    value::duration("limits.job_deadline", &text, &JOB_DEADLINE)
                })?,
        })
    }
}
