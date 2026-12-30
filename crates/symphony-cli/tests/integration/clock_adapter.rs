//! Integration tests for [`symphony_cli::adapters::ClockAdapter`].

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails loudly"
)]

use symphony_cli::adapters::{ClockAdapter, ClockError, EXIT_USAGE_OR_ENV, UsageOrEnvError};

#[test]
fn epoch_zero_formats_unix_epoch_in_utc_iso_and_git_commit_date() {
    // Oracle: common.sh symphony_now_iso / symphony_commit_date for SYMPHONY_NOW=0.
    let clock = ClockAdapter::from_override("0").expect("epoch zero should parse");

    assert_eq!(clock.now_iso(), "1970-01-01T00:00:00Z");
    assert_eq!(clock.commit_date(), "0 +0000");
}

#[test]
fn epoch_leap_day_2024_and_2000_format_accurately() {
    // Oracle: Gregorian leap year rules (2000 and 2024 are leap years; 2100 is not).
    let y2000 = ClockAdapter::from_override("951827696").expect("2000 leap day should parse");
    assert_eq!(y2000.now_iso(), "2000-02-29T12:34:56Z");
    assert_eq!(y2000.commit_date(), "951827696 +0000");

    let y2024 = ClockAdapter::from_override("1709251199").expect("2024 leap day should parse");
    assert_eq!(y2024.now_iso(), "2024-02-29T23:59:59Z");
    assert_eq!(y2024.commit_date(), "1709251199 +0000");

    let y2100 = ClockAdapter::from_override("4107542400").expect("2100-03-01 should parse");
    assert_eq!(y2100.now_iso(), "2100-03-01T00:00:00Z");
}

#[test]
fn iso_override_string_is_preserved_for_now_and_commit_date() {
    // Oracle: common.sh passes non-epoch ISO SYMPHONY_NOW through verbatim.
    let clock = ClockAdapter::from_override("2026-12-28T00:00:00Z")
        .expect("ISO-8601 timestamp should parse");

    assert_eq!(clock.now_iso(), "2026-12-28T00:00:00Z");
    assert_eq!(clock.commit_date(), "2026-12-28T00:00:00Z");
}

#[test]
fn system_clock_returns_valid_utc_iso_8601_timestamp() {
    // Oracle: YYYY-MM-DDTHH:MM:SSZ (20 ASCII bytes).
    let clock = ClockAdapter::system();
    let iso = clock.now_iso();
    let bytes = iso.as_bytes();

    assert_eq!(bytes.len(), 20, "unexpected timestamp length: {iso}");
    assert_eq!(bytes.get(4), Some(&b'-'));
    assert_eq!(bytes.get(7), Some(&b'-'));
    assert_eq!(bytes.get(10), Some(&b'T'));
    assert_eq!(bytes.get(13), Some(&b':'));
    assert_eq!(bytes.get(16), Some(&b':'));
    assert_eq!(bytes.get(19), Some(&b'Z'));
}

#[test]
fn malformed_override_is_rejected_with_usage_or_env_exit_two() {
    // Oracle: invalid SYMPHONY_NOW must fail closed with exit 2.
    let err = ClockAdapter::from_override("not-a-timestamp\ninjection")
        .expect_err("malformed SYMPHONY_NOW must fail");

    assert_eq!(err.exit_code(), EXIT_USAGE_OR_ENV);
    assert!(matches!(
        err,
        ClockError::UsageOrEnv(UsageOrEnvError::InvalidInput { .. })
    ));

    let empty_err = ClockAdapter::from_override("").expect_err("empty SYMPHONY_NOW must fail");
    assert_eq!(empty_err.exit_code(), EXIT_USAGE_OR_ENV);

    let bad_month = ClockAdapter::from_override("2026-13-01T00:00:00Z")
        .expect_err("month 13 must fail validation");
    assert_eq!(bad_month.exit_code(), EXIT_USAGE_OR_ENV);
}

#[test]
fn iso_override_accepts_fractional_seconds_verbatim_and_rejects_malformed_fractions() {
    // Oracle: PR #29 review — Git and Bash accept fractional ISO-8601 timestamps verbatim.
    for valid in [
        "2026-12-28T00:00:00.123Z",
        "2026-12-28T00:00:00.123456789+02:00",
        "2026-12-28 00:00:00.5 -0500",
    ] {
        let clock = ClockAdapter::from_override(valid)
            .unwrap_or_else(|err| panic!("expected '{valid}' to be accepted, got {err}"));
        assert_eq!(clock.now_iso(), valid);
        assert_eq!(clock.commit_date(), valid);
    }

    for invalid in [
        "2026-12-28T00:00:00.Z",
        "2026-12-28T00:00:00.123",
        "2026-12-28T00:00:00.12.3Z",
    ] {
        let err = ClockAdapter::from_override(invalid)
            .expect_err(&format!("expected '{invalid}' to be rejected"));
        assert_eq!(err.exit_code(), EXIT_USAGE_OR_ENV);
    }
}

#[test]
fn port_and_adapter_preserve_fractional_and_offset_dates() {
    use symphony_core::ports::ClockPort;
    for raw in [
        "2026-12-30T01:02:03.456-08:00",
        "2026-12-30T01:02:03.001Z",
        "2026-12-30 01:02:03 +0530",
    ] {
        let clock = ClockAdapter::from_override(raw).expect("legacy date");
        assert_eq!(clock.now_iso(), raw);
        assert_eq!(clock.commit_date(), raw);
        assert_eq!(ClockPort::now_iso_utc(&clock), raw);
        assert_eq!(ClockPort::commit_date(&clock), raw);
    }
}
