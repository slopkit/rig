//! UTC timestamps in the shapes the CLI and runtime put on the wire.
//!
//! Cards, analytics events, registry locks, and S3 signing all render the same
//! clock, so Hinnant's civil-date conversion and the three format strings live
//! here instead of once per caller.

use std::time::{SystemTime, UNIX_EPOCH};

const SECONDS_PER_DAY: i64 = 86_400;

/// Current UTC time as JavaScript's `Date.prototype.toISOString()`
/// (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
pub fn now_rfc3339_millis() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    rfc3339_millis(now.as_secs() as i64, now.subsec_millis())
}

/// Current UTC time at second precision (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn now_rfc3339_secs() -> String {
    rfc3339_secs(unix_secs())
}

/// Current UTC time as an AWS `x-amz-date` (`YYYYMMDDTHHMMSSZ`).
pub fn now_amz_date() -> String {
    amz_date(unix_secs())
}

/// Current UTC time in milliseconds since the Unix epoch — the numeric clock
/// behind token expiry, analytics durations, and store timestamps.
pub fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// Format an instant as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn rfc3339_millis(secs: i64, millis: u32) -> String {
    let days = secs.div_euclid(SECONDS_PER_DAY);
    let rem = secs.rem_euclid(SECONDS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Format an instant as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn rfc3339_secs(secs: i64) -> String {
    let days = secs.div_euclid(SECONDS_PER_DAY);
    let rem = secs.rem_euclid(SECONDS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Format an instant as an AWS `x-amz-date` (`YYYYMMDDTHHMMSSZ`).
pub fn amz_date(secs: i64) -> String {
    let days = secs.div_euclid(SECONDS_PER_DAY);
    let rem = secs.rem_euclid(SECONDS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// Days since Unix epoch to civil (`proleptic Gregorian`) date.
/// Howard Hinnant's `civil_from_days`.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_from_days_handles_known_epochs() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
    }

    #[test]
    fn rfc3339_millis_matches_javascript_to_iso_string() {
        assert_eq!(rfc3339_millis(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(rfc3339_millis(1_700_000_000, 0), "2023-11-14T22:13:20.000Z");
        assert_eq!(
            rfc3339_millis(1_786_060_800, 123),
            "2026-08-07T00:00:00.123Z"
        );
    }

    #[test]
    fn rfc3339_secs_drops_the_fraction() {
        assert_eq!(rfc3339_secs(1_700_000_000), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn amz_date_is_the_aws_x_amz_date_shape() {
        assert_eq!(amz_date(1_700_000_000), "20231114T221320Z");
    }
}
