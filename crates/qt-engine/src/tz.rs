//! Time zones.
//!
//! New York time without a time-zone database: the reference asks `Intl.DateTimeFormat` with
//! `timeZone: "America/New_York"` (feeds.js `nyOffsetHours`, providers.js `nyWallToUtc`), so
//! these never follow the computer's zone. US daylight saving rules since 1987 are enough for
//! market data:
//!   2007+      second Sunday of March 02:00 local -> first Sunday of November 02:00 local
//!   1987-2006  first Sunday of April 02:00 local -> last Sunday of October 02:00 local
//!
//! The computer's own zone ("local time" for `Date.parse` of a string without a zone): the `TZ`
//! variable when set, else the system setting (/etc/localtime), as Node reads it; the rules come
//! from the system tz database through `jiff`. Tests can replace it in-process with
//! [`with_local_zone`] instead of changing `TZ` under other threads.

use crate::series::{civil_from_days, days_from_civil};
use jiff::tz::{AmbiguousOffset, TimeZone};
use std::sync::{Mutex, RwLock};

static LOCAL_OVERRIDE: RwLock<Option<TimeZone>> = RwLock::new(None);
static OVERRIDE_USERS: Mutex<()> = Mutex::new(());

/// The zone `Date` calls local: the test override, else `TZ`, else the system's (UTC if unknown).
pub fn local_zone() -> TimeZone {
    if let Some(z) = LOCAL_OVERRIDE.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return z.clone();
    }
    TimeZone::system()
}

/// While alive, local time is the IANA zone it was made with (process-wide). Only one exists at a
/// time: making a second waits until the first is dropped, so parallel tests can't see each
/// other's zone. Hold it across `.await` in async tests (the runtime's workers then see it too).
pub struct LocalZoneGuard {
    _one_at_a_time: std::sync::MutexGuard<'static, ()>,
}

impl LocalZoneGuard {
    /// Panics on an unknown zone name.
    pub fn new(name: &str) -> LocalZoneGuard {
        let lock = OVERRIDE_USERS.lock().unwrap_or_else(|e| e.into_inner());
        let zone = TimeZone::get(name).unwrap_or_else(|e| panic!("unknown time zone {name}: {e}"));
        *LOCAL_OVERRIDE.write().unwrap_or_else(|e| e.into_inner()) = Some(zone);
        LocalZoneGuard { _one_at_a_time: lock }
    }
}

impl Drop for LocalZoneGuard {
    fn drop(&mut self) {
        *LOCAL_OVERRIDE.write().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// Run `f` with local time set to the IANA zone `name` (see [`LocalZoneGuard`]).
pub fn with_local_zone<R>(name: &str, f: impl FnOnce() -> R) -> R {
    let _zone = LocalZoneGuard::new(name);
    f()
}

/// Local wall-clock milliseconds since 1970 -> UTC milliseconds, as V8 does (`DateCache::ToUTC`,
/// ICU `UCAL_TZ_LOCAL_FORMER`): a wall time that happens twice is read with the offset in force
/// before the change (the earlier instant), one skipped by a change likewise with the offset
/// before it (so 02:30 on a spring-forward night is 03:30 summer time).
pub fn local_to_utc_ms(local_ms: f64) -> f64 {
    if !local_ms.is_finite() {
        return f64::NAN;
    }
    local_ms - local_offset_ms(&local_zone(), local_ms)
}

/// The zone's offset (ms) for a local wall time. Years outside jiff's -9999..=9999 are moved by
/// whole 400-year Gregorian cycles (same weekdays, same rules) into range first.
fn local_offset_ms(zone: &TimeZone, local_ms: f64) -> f64 {
    let days = (local_ms / 86_400_000.0).floor() as i64;
    let in_day = (local_ms - days as f64 * 86_400_000.0) as i64;
    let (mut y, m, d) = civil_from_days(days);
    while y > 9000 {
        y -= 400;
    }
    while y < -9000 {
        y += 400;
    }
    let dt = jiff::civil::DateTime::new(
        y as i16,
        m as i8,
        d as i8,
        (in_day / 3_600_000) as i8,
        (in_day / 60_000 % 60) as i8,
        (in_day / 1000 % 60) as i8,
        (in_day % 1000 * 1_000_000) as i32,
    );
    let Ok(dt) = dt else { return 0.0 };
    let off = match zone.to_ambiguous_timestamp(dt).offset() {
        AmbiguousOffset::Unambiguous { offset } => offset,
        AmbiguousOffset::Gap { before, .. } | AmbiguousOffset::Fold { before, .. } => before,
    };
    off.seconds() as f64 * 1000.0
}

/// Day of week for days since 1970-01-01 (0 = Sunday).
fn weekday(days: i64) -> i64 {
    (days + 4).rem_euclid(7)
}

/// The n-th (1-based) Sunday of a month, as days since 1970-01-01.
fn nth_sunday(y: i64, m: i64, n: i64) -> i64 {
    let first = days_from_civil(y, m, 1);
    let to_sun = (7 - weekday(first)) % 7;
    first + to_sun + 7 * (n - 1)
}

fn last_sunday(y: i64, m: i64) -> i64 {
    let next = if m == 12 { days_from_civil(y + 1, 1, 1) } else { days_from_civil(y, m + 1, 1) };
    let last = next - 1;
    last - weekday(last)
}

/// New York's offset behind UTC in hours (4 in summer, 5 in winter) at a UTC instant in seconds.
pub fn ny_offset_at(utc_sec: f64) -> i32 {
    let days = (utc_sec / 86400.0).floor() as i64;
    let (y, _, _) = civil_from_days(days);
    let (start, end) = if y >= 2007 {
        (nth_sunday(y, 3, 2), nth_sunday(y, 11, 1))
    } else {
        (nth_sunday(y, 4, 1), last_sunday(y, 10))
    };
    // 02:00 EST = 07:00 UTC when summer time starts; 02:00 EDT = 06:00 UTC when it ends.
    let start_utc = start as f64 * 86400.0 + 7.0 * 3600.0;
    let end_utc = end as f64 * 86400.0 + 6.0 * 3600.0;
    if utc_sec >= start_utc && utc_sec < end_utc {
        4
    } else {
        5
    }
}

/// The New York hour (0..23, `hourCycle: "h23"`) at a UTC instant in seconds.
pub fn ny_hour_at(utc_sec: f64) -> i32 {
    let local = utc_sec - ny_offset_at(utc_sec) as f64 * 3600.0;
    (local.rem_euclid(86400.0) / 3600.0).floor() as i32
}

/// feeds.js `nyOffsetHours(sec)`: the offset for the UTC day of `sec`, measured at 12:00 UTC.
pub fn ny_offset_hours(sec: f64) -> i32 {
    let day = (sec / 86400.0).floor();
    12 - ny_hour_at(day * 86400.0 + 12.0 * 3600.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without an override, local time is `TZ` when it names a zone (run under several `TZ`s by
    /// tests/run-all.sh).
    #[test]
    fn local_zone_reads_tz() {
        let _no_override = OVERRIDE_USERS.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(tz) = std::env::var("TZ") {
            let tz = tz.trim_start_matches(':');
            if TimeZone::get(tz).is_ok() {
                assert_eq!(local_zone().iana_name(), Some(tz), "TZ={tz}");
            }
        }
    }

    #[test]
    fn local_zone_follows_v8() {
        let wall = |y: i64, mo: i64, d: i64, h: i64, mi: i64| (days_from_civil(y, mo, d) * 86_400_000 + (h * 60 + mi) * 60_000) as f64;
        with_local_zone("America/New_York", || {
            // ordinary winter and summer times
            assert_eq!(local_to_utc_ms(wall(2026, 1, 4, 0, 0)), wall(2026, 1, 4, 5, 0));
            assert_eq!(local_to_utc_ms(wall(2026, 7, 4, 9, 30)), wall(2026, 7, 4, 13, 30));
            // skipped 02:30 (spring forward): the offset before, EST -> 07:30 UTC
            assert_eq!(local_to_utc_ms(wall(2026, 3, 8, 2, 30)), wall(2026, 3, 8, 7, 30));
            // repeated 01:30 (fall back): the earlier one, EDT -> 05:30 UTC
            assert_eq!(local_to_utc_ms(wall(2026, 11, 1, 1, 30)), wall(2026, 11, 1, 5, 30));
            // far years go through the 400-year cycle
            assert_eq!(local_to_utc_ms(wall(12026, 7, 4, 9, 30)) - wall(12026, 7, 4, 9, 30), wall(2026, 7, 4, 13, 30) - wall(2026, 7, 4, 9, 30));
        });
        with_local_zone("Asia/Kolkata", || assert_eq!(local_to_utc_ms(wall(2026, 7, 4, 9, 30)), wall(2026, 7, 4, 4, 0)));
        with_local_zone("UTC", || assert_eq!(local_to_utc_ms(wall(2026, 7, 4, 9, 30)), wall(2026, 7, 4, 9, 30)));
    }

    #[test]
    fn dst_edges() {
        // 2026-03-08 is the second Sunday of March: 06:59 UTC is EST, 07:00 UTC is EDT.
        let d = days_from_civil(2026, 3, 8) as f64 * 86400.0;
        assert_eq!(ny_offset_at(d + 6.0 * 3600.0 + 59.0 * 60.0), 5);
        assert_eq!(ny_offset_at(d + 7.0 * 3600.0), 4);
        // 2026-11-01: 05:59 UTC is EDT, 06:00 UTC is EST.
        let d = days_from_civil(2026, 11, 1) as f64 * 86400.0;
        assert_eq!(ny_offset_at(d + 5.0 * 3600.0 + 59.0 * 60.0), 4);
        assert_eq!(ny_offset_at(d + 6.0 * 3600.0), 5);
        assert_eq!(ny_offset_hours(days_from_civil(2026, 7, 1) as f64 * 86400.0), 4);
        assert_eq!(ny_offset_hours(days_from_civil(2026, 1, 1) as f64 * 86400.0), 5);
        assert_eq!(ny_hour_at(days_from_civil(2026, 1, 1) as f64 * 86400.0 + 14.5 * 3600.0), 9);
    }
}
