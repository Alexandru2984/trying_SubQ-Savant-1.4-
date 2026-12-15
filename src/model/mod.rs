//! Generic metric and snapshot models shared by collectors, UI and exporters.

pub mod availability;
pub mod devices;
pub mod metric;
pub mod snapshot;
pub mod units;

pub use availability::Availability;
pub use metric::{Metric, MetricKind};
pub use units::Unit;

/// Current Unix time in milliseconds.
pub fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// Format Unix milliseconds as `YYYY-MM-DD HH:MM:SS UTC`.
///
/// Implemented directly to avoid a timezone dependency; the result is UTC and
/// is labeled as such wherever it is displayed.
pub fn format_unix_ms_utc(ms: u64) -> String {
    let total_seconds = ms / 1000;
    let days = (total_seconds / 86_400) as i64;
    let seconds_of_day = total_seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        seconds_of_day / 3600,
        (seconds_of_day % 3600) / 60,
        seconds_of_day % 60
    )
}

/// Howard Hinnant's days-to-civil algorithm (proleptic Gregorian).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    (year + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod time_tests {
    use super::format_unix_ms_utc;

    #[test]
    fn unix_time_formatting_is_utc_and_correct() {
        assert_eq!(format_unix_ms_utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(format_unix_ms_utc(1_000), "1970-01-01 00:00:01 UTC");
        // 2026-12-15 00:00:00 UTC
        assert_eq!(
            format_unix_ms_utc(1_797_292_800_000),
            "2026-12-15 00:00:00 UTC"
        );
        // Leap day.
        assert_eq!(
            format_unix_ms_utc(1_709_164_800_000),
            "2024-02-29 00:00:00 UTC"
        );
    }
}
