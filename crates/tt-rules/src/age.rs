//! How old something is, in words, and when official data counts as stale.
//!
//! "3 minutes ago" on every page that shows synced data; the 20-minute line
//! after which rankings stop looking live during an event; and how far a
//! Chromebook's clock is from the server's.

use chrono::{DateTime, TimeDelta, Utc};

/// How stale upstream data may be before it is shown as suspect.
///
/// Twenty minutes is roughly two quals cycles.
pub const STALE_AFTER: TimeDelta = TimeDelta::minutes(20);

/// Whether a timestamp is old enough that a viewer should be warned.
pub fn is_stale(synced_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    match synced_at {
        Some(t) => now.signed_duration_since(t) > STALE_AFTER,
        // Never synced is the most stale thing there is.
        None => true,
    }
}

/// "just now", "5 minutes ago", "2 hours ago", "3 days ago".
///
/// Relative rather than a clock time, so it needs no timezone: neither the Pi's
/// zone nor the event's enters into it (docs/reference/TIMEZONE_HANDLING.md). A negative age
/// -- a clock stepped backwards -- reads as "just now" rather than nonsense.
pub fn describe_age(age: TimeDelta) -> String {
    let minutes = age.num_minutes();
    if minutes < 1 {
        return "just now".into();
    }
    let (n, unit) = if minutes < 60 {
        (minutes, "minute")
    } else if age.num_hours() < 24 {
        (age.num_hours(), "hour")
    } else {
        (age.num_days(), "day")
    };
    let plural = if n == 1 { "" } else { "s" };
    format!("{n} {unit}{plural} ago")
}

/// A tablet's clock more than this far from the server's is flagged (S12).
pub const CLOCK_TOLERANCE: TimeDelta = TimeDelta::minutes(1);

/// A tablet's clock against the server's, from `offset_ms` = server time minus
/// tablet time: `"clock in step"`, `"clock 3 s ahead"`, `"clock 4 min behind"`.
/// And whether it is past [`CLOCK_TOLERANCE`]. Within a second is in step:
/// the measurement is only good to half a round trip.
pub fn describe_offset(offset_ms: i64) -> (String, bool) {
    let off = TimeDelta::milliseconds(offset_ms).abs();
    if off < TimeDelta::seconds(1) {
        return ("clock in step".into(), false);
    }
    // The server ahead means the tablet is behind.
    let way = if offset_ms > 0 { "behind" } else { "ahead" };
    let amount = if off < TimeDelta::minutes(1) {
        format!("{} s", off.num_seconds())
    } else if off < TimeDelta::hours(1) {
        format!("{} min", off.num_minutes())
    } else {
        format!("{} h", off.num_hours())
    };
    (format!("clock {amount} {way}"), off > CLOCK_TOLERANCE)
}

/// How old a synced value is, and whether to warn about it (I12). One
/// struct, so every page that shows an upstream number says its age the same
/// way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Freshness {
    /// `"12 minutes ago"`.
    pub age: String,
    /// Shown amber: old enough that it may have moved since.
    pub stale: bool,
}

impl Freshness {
    /// `event_running`: whether the event's numbers are still changing. Past
    /// [`STALE_AFTER`] during an event, a ranking that looks live causes bad
    /// picks. Before or after it nothing upstream moves, so an old sync is not
    /// suspect and a permanent amber badge would teach people to ignore it.
    pub fn of(synced_at: DateTime<Utc>, now: DateTime<Utc>, event_running: bool) -> Self {
        Self {
            age: describe_age(now - synced_at),
            stale: event_running && is_stale(Some(synced_at), now),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sync_is_stale_only_while_the_event_is_running() {
        let now = DateTime::parse_from_rfc3339("2026-03-14T15:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let ago = |minutes| now - TimeDelta::minutes(minutes);
        assert_eq!(
            Freshness::of(ago(20), now, true),
            Freshness {
                age: "20 minutes ago".into(),
                stale: false
            }
        );
        assert!(Freshness::of(ago(21), now, true).stale);
        assert!(
            !Freshness::of(ago(600), now, false).stale,
            "the event is over: nothing upstream will move"
        );
    }

    #[test]
    fn ages_read_in_the_largest_whole_unit() {
        let age = |seconds| describe_age(TimeDelta::seconds(seconds));
        assert_eq!(age(0), "just now");
        assert_eq!(age(59), "just now");
        assert_eq!(age(60), "1 minute ago");
        assert_eq!(age(59 * 60 + 59), "59 minutes ago");
        assert_eq!(age(60 * 60), "1 hour ago");
        assert_eq!(age(23 * 3600 + 3599), "23 hours ago");
        assert_eq!(age(24 * 3600), "1 day ago");
        assert_eq!(age(3 * 86_400), "3 days ago");
    }

    #[test]
    fn a_clock_stepped_backwards_reads_as_just_now() {
        assert_eq!(describe_age(TimeDelta::minutes(-5)), "just now");
    }
    use chrono::TimeZone;

    fn at(minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, 14, 12, minute, 0).unwrap()
    }

    #[test]
    fn never_synced_counts_as_stale() {
        assert!(is_stale(None, at(0)));
    }

    #[test]
    fn staleness_turns_over_at_twenty_minutes() {
        assert!(!is_stale(Some(at(0)), at(20)));
        assert!(is_stale(Some(at(0)), at(21)));
    }

    #[test]
    fn a_clock_offset_reads_as_ahead_or_behind_and_past_a_minute_is_flagged() {
        assert_eq!(describe_offset(400), ("clock in step".into(), false));
        assert_eq!(describe_offset(3_200), ("clock 3 s behind".into(), false));
        assert_eq!(describe_offset(-45_000), ("clock 45 s ahead".into(), false));
        assert_eq!(
            describe_offset(60_000),
            ("clock 1 min behind".into(), false),
            "a minute is the edge"
        );
        assert_eq!(
            describe_offset(-240_000),
            ("clock 4 min ahead".into(), true)
        );
        assert_eq!(
            describe_offset(3 * 3_600_000),
            ("clock 3 h behind".into(), true),
            "a wrong zone"
        );
    }
}
