//! UTC ISO-8601 clock adapter honoring `SYMPHONY_NOW` for deterministic testing.

use std::env;
use std::time::{SystemTime, UNIX_EPOCH};

use super::error::{ClockError, UsageOrEnvError};

const SECONDS_PER_DAY: i64 = 86_400;
const SECONDS_PER_HOUR: i64 = 3_600;
const SECONDS_PER_MINUTE: i64 = 60;
const MAX_EPOCH_DIGITS: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
enum ClockOverride {
    EpochSeconds(u64),
    VerbatimIso(String),
}

/// Clock adapter producing UTC ISO-8601 timestamps and Git commit dates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockAdapter {
    override_value: Option<ClockOverride>,
}

impl ClockAdapter {
    /// Creates a clock adapter using the host UTC system clock.
    pub const fn system() -> Self {
        Self {
            override_value: None,
        }
    }

    /// Creates a clock adapter reading the `SYMPHONY_NOW` environment variable.
    ///
    /// An unset or empty `SYMPHONY_NOW` uses the live UTC system clock.
    ///
    /// # Errors
    ///
    /// Returns [`ClockError::UsageOrEnv`] if `SYMPHONY_NOW` is set to an invalid value.
    pub fn from_env() -> Result<Self, ClockError> {
        match env::var("SYMPHONY_NOW") {
            Ok(raw) if !raw.is_empty() => Self::from_override(raw),
            Ok(_) | Err(env::VarError::NotPresent) => Ok(Self::system()),
            Err(env::VarError::NotUnicode(_)) => {
                Err(ClockError::UsageOrEnv(UsageOrEnvError::InvalidInput {
                    name: String::from("SYMPHONY_NOW"),
                    reason: String::from("value is not valid UTF-8"),
                }))
            }
        }
    }

    /// Creates a clock adapter from an explicit `SYMPHONY_NOW` value.
    ///
    /// Accepts either 1–12 ASCII decimal digits (Unix epoch seconds) or an
    /// ISO-8601 UTC/offset timestamp string.
    ///
    /// # Errors
    ///
    /// Returns [`ClockError::UsageOrEnv`] if `raw` is empty or malformed.
    pub fn from_override(raw: impl Into<String>) -> Result<Self, ClockError> {
        let value = raw.into();
        if value.is_empty() {
            return Err(ClockError::UsageOrEnv(UsageOrEnvError::InvalidInput {
                name: String::from("SYMPHONY_NOW"),
                reason: String::from("override must not be empty"),
            }));
        }

        if value.len() <= MAX_EPOCH_DIGITS && value.bytes().all(|b| b.is_ascii_digit()) {
            let secs = value.parse::<u64>().map_err(|_| {
                ClockError::UsageOrEnv(UsageOrEnvError::InvalidInput {
                    name: String::from("SYMPHONY_NOW"),
                    reason: String::from("epoch seconds overflow"),
                })
            })?;
            return Ok(Self {
                override_value: Some(ClockOverride::EpochSeconds(secs)),
            });
        }

        if !is_valid_iso_timestamp(&value) {
            return Err(ClockError::UsageOrEnv(UsageOrEnvError::InvalidInput {
                name: String::from("SYMPHONY_NOW"),
                reason: format!(
                    "expected Unix epoch seconds (1-12 digits) or ISO-8601 timestamp, got '{value}'"
                ),
            }));
        }

        Ok(Self {
            override_value: Some(ClockOverride::VerbatimIso(value)),
        })
    }

    /// Returns the current timestamp formatted as UTC ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`).
    #[must_use]
    pub fn now_iso(&self) -> String {
        symphony_core::ports::ClockPort::now_iso_utc(self)
    }

    /// Returns the Git date associated with the wall-clock override, if any.
    #[must_use]
    pub fn commit_date(&self) -> String {
        symphony_core::ports::ClockPort::commit_date(self)
    }
}

impl symphony_core::ports::ClockPort for ClockAdapter {
    fn now_iso_utc(&self) -> String {
        match &self.override_value {
            Some(ClockOverride::EpochSeconds(secs)) => format_unix_utc(*secs),
            Some(ClockOverride::VerbatimIso(iso)) => iso.clone(),
            None => format_unix_utc(system_unix_seconds()),
        }
    }

    /// Returns the timestamp formatted for `GIT_AUTHOR_DATE` / `GIT_COMMITTER_DATE`.
    ///
    /// Matches `common.sh`: numeric `SYMPHONY_NOW` formats as `<epoch> +0000`,
    /// ISO-8601 overrides pass through verbatim, and live time formats as UTC ISO-8601.
    fn commit_date(&self) -> String {
        match &self.override_value {
            Some(ClockOverride::EpochSeconds(secs)) => format!("{secs} +0000"),
            Some(ClockOverride::VerbatimIso(iso)) => iso.clone(),
            None => format_unix_utc(system_unix_seconds()),
        }
    }
}

fn system_unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |dur| dur.as_secs())
}

/// Converts non-negative Unix seconds into `YYYY-MM-DDTHH:MM:SSZ` using
/// Howard Hinnant's civil-from-days algorithm with checked arithmetic.
fn format_unix_utc(unix_seconds: u64) -> String {
    let secs_i64 = i64::try_from(unix_seconds).unwrap_or(i64::MAX);
    let days = secs_i64.div_euclid(SECONDS_PER_DAY);
    let sec_of_day = secs_i64.rem_euclid(SECONDS_PER_DAY);

    let hour = sec_of_day.div_euclid(SECONDS_PER_HOUR);
    let minute = sec_of_day
        .rem_euclid(SECONDS_PER_HOUR)
        .div_euclid(SECONDS_PER_MINUTE);
    let second = sec_of_day.rem_euclid(SECONDS_PER_MINUTE);

    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn civil_from_days(days_since_unix_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_unix_epoch.saturating_add(719_468);
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe.saturating_add(era.saturating_mul(400));
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y.saturating_add(1) } else { y };
    let month = u32::try_from(m).unwrap_or(1);
    let day = u32::try_from(d).unwrap_or(1);
    (year, month, day)
}

fn is_valid_iso_timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() < 20 || !bytes.iter().all(u8::is_ascii) {
        return false;
    }
    let Some(date_part) = value.get(0..10) else {
        return false;
    };
    let Some(sep) = bytes.get(10).copied() else {
        return false;
    };
    let Some(time_part) = value.get(11..19) else {
        return false;
    };
    let Some(rest) = value.get(19..) else {
        return false;
    };
    let tz_part = if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if frac_len == 0 {
            return false;
        }
        let Some(tz) = after_dot.get(frac_len..) else {
            return false;
        };
        tz
    } else {
        rest
    };

    if !matches!(sep, b'T' | b' ') {
        return false;
    }
    if !is_valid_date_part(date_part) || !is_valid_time_part(time_part) {
        return false;
    }
    is_valid_tz_part(tz_part)
}

fn is_valid_date_part(date_part: &str) -> bool {
    let bytes = date_part.as_bytes();
    if bytes.len() != 10 || bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return false;
    }
    let (Some(y_str), Some(m_str), Some(d_str)) = (
        date_part.get(0..4),
        date_part.get(5..7),
        date_part.get(8..10),
    ) else {
        return false;
    };
    let (Ok(_year), Ok(month), Ok(day)) = (
        y_str.parse::<u32>(),
        m_str.parse::<u32>(),
        d_str.parse::<u32>(),
    ) else {
        return false;
    };
    (1..=12).contains(&month) && (1..=31).contains(&day)
}

fn is_valid_time_part(time_part: &str) -> bool {
    let bytes = time_part.as_bytes();
    if bytes.len() != 8 || bytes.get(2) != Some(&b':') || bytes.get(5) != Some(&b':') {
        return false;
    }
    let (Some(h_str), Some(m_str), Some(s_str)) = (
        time_part.get(0..2),
        time_part.get(3..5),
        time_part.get(6..8),
    ) else {
        return false;
    };
    let (Ok(hour), Ok(minute), Ok(second)) = (
        h_str.parse::<u32>(),
        m_str.parse::<u32>(),
        s_str.parse::<u32>(),
    ) else {
        return false;
    };
    hour <= 23 && minute <= 59 && second <= 60
}

fn is_valid_tz_part(tz_part: &str) -> bool {
    if tz_part == "Z" {
        return true;
    }
    let trimmed = tz_part.strip_prefix(' ').unwrap_or(tz_part);
    let Some(rest) = trimmed
        .strip_prefix('+')
        .or_else(|| trimmed.strip_prefix('-'))
    else {
        return false;
    };
    matches!(
        rest.as_bytes(),
        [h1, h2, b':', m1, m2] | [h1, h2, m1, m2]
            if h1.is_ascii_digit()
                && h2.is_ascii_digit()
                && m1.is_ascii_digit()
                && m2.is_ascii_digit()
    )
}
