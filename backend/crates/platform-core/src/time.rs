//! Process-wide timezone for day boundaries and human-readable stamps (§39).
//!
//! Storage stays UTC (TIMESTAMPTZ); this module only decides which calendar day
//! an instant belongs to and how file-name stamps are rendered. The value is
//! process-wide on purpose: §39 forbids per-tenant or per-user timezones.

use chrono::{DateTime, Days, NaiveDate, Offset, TimeZone, Utc};
use chrono_tz::Tz;
use std::sync::OnceLock;

static TIMEZONE: OnceLock<Tz> = OnceLock::new();

/// Parse an IANA name (e.g. `Asia/Shanghai`). This is the only accepted shape;
/// fixed offsets such as `+08:00` are rejected (§39.1).
pub fn parse_timezone(name: &str) -> Result<Tz, String> {
    name.trim()
        .parse::<Tz>()
        .map_err(|_| format!("unknown timezone `{name}`"))
}

/// Install the process-wide timezone. Startup calls this once, before any
/// handler or background task runs; a later call is rejected rather than
/// silently changing the meaning of "today" mid-flight.
pub fn set_timezone(tz: Tz) -> Result<(), Tz> {
    TIMEZONE.set(tz)
}

/// The configured timezone; UTC until set_timezone succeeds.
pub fn timezone() -> Tz {
    *TIMEZONE.get().unwrap_or(&Tz::UTC)
}

/// The natural date an instant falls on in `tz`.
pub fn local_date(tz: Tz, at: DateTime<Utc>) -> NaiveDate {
    at.with_timezone(&tz).date_naive()
}

/// Today in the configured timezone.
pub fn today() -> NaiveDate {
    local_date(timezone(), Utc::now())
}

/// UTC instant of local midnight for `date`.
///
/// A DST gap can skip midnight in a few zones; in that case the earliest
/// representable local time wins, falling back to UTC midnight.
pub fn start_of_day(tz: Tz, date: NaiveDate) -> DateTime<Utc> {
    let naive = date.and_hms_opt(0, 0, 0).expect("midnight is always valid");
    tz.from_local_datetime(&naive)
        .earliest()
        .or_else(|| tz.from_local_datetime(&naive).latest())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|| naive.and_utc())
}

/// Start of the next local day relative to `at` (used for `reset_at`).
pub fn next_midnight(tz: Tz, at: DateTime<Utc>) -> DateTime<Utc> {
    start_of_day(tz, local_date(tz, at) + Days::new(1))
}

/// File-name timestamp: `20261106T130000+0800`, or `...Z` when the offset is
/// zero (so a UTC deployment keeps the old name shape, §39.5).
pub fn stamp(tz: Tz, at: DateTime<Utc>) -> String {
    let local = at.with_timezone(&tz);
    if local.offset().fix().local_minus_utc() == 0 {
        local.format("%Y%m%dT%H%M%SZ").to_string()
    } else {
        local.format("%Y%m%dT%H%M%S%z").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shanghai() -> Tz {
        parse_timezone("Asia/Shanghai").unwrap()
    }

    #[test]
    fn rejects_unknown_and_offset_names() {
        assert!(parse_timezone("+08:00").is_err());
        assert!(parse_timezone("Mars/Olympus").is_err());
        assert!(parse_timezone(" Asia/Shanghai ").is_ok());
    }

    #[test]
    fn day_boundary_follows_the_configured_zone() {
        let at: DateTime<Utc> = "2026-01-01T16:30:00Z".parse().unwrap();
        assert_eq!(local_date(shanghai(), at).to_string(), "2026-01-02");
        let midnight = start_of_day(shanghai(), local_date(shanghai(), at));
        assert_eq!(midnight.to_rfc3339(), "2026-01-01T16:00:00+00:00");
        let reset = next_midnight(shanghai(), at);
        assert_eq!(reset.to_rfc3339(), "2026-01-02T16:00:00+00:00");
    }

    #[test]
    fn stamps_use_z_only_for_utc() {
        let at: DateTime<Utc> = "2026-11-06T05:00:00Z".parse().unwrap();
        assert_eq!(stamp(Tz::UTC, at), "20261106T050000Z");
        assert_eq!(stamp(shanghai(), at), "20261106T130000+0800");
    }
}
