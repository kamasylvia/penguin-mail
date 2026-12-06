//! What the month grid keeps out of the shell: which days each occurrence
//! shows on.

use chrono::{DateTime, Datelike, Days, NaiveDate, TimeZone, Utc};
use mailrs_domain::calendar::Occurrence;

/// The days of a month grid each occurrence shows on, as places in
/// `occurrences`, by day: `first` is the grid's first day and `days` its
/// length. An event that ends at midnight ends the day before, since the
/// end is exclusive; an all-day span covers each of its days.
pub fn days_of(
    first: NaiveDate,
    days: u32,
    occurrences: &[Occurrence],
    zone: &impl TimeZone,
) -> Vec<Vec<usize>> {
    let mut rows: Vec<Vec<usize>> = vec![Vec::new(); days as usize];
    for (index, occurrence) in occurrences.iter().enumerate() {
        let Some(start) = local(occurrence.start, zone) else {
            continue;
        };
        let Some(end) = local(occurrence.end, zone) else {
            continue;
        };
        let start = start.date_naive();
        let end = match end.time() == chrono::NaiveTime::MIN {
            true => end.date_naive() - Days::new(1),
            false => end.date_naive(),
        };
        let mut day = start.max(first);
        while day <= end {
            let at = (day - first).num_days();
            if at >= 0 && at < i64::from(days) {
                rows[at as usize].push(index);
            }
            match day.checked_add_days(Days::new(1)) {
                Some(next) => day = next,
                None => break,
            }
        }
    }
    rows
}

fn local<Z: TimeZone>(at: mailrs_domain::EpochMillis, zone: &Z) -> Option<DateTime<Z>> {
    DateTime::<Utc>::from_timestamp_millis(at).map(|utc| utc.with_timezone(zone))
}

/// The month a grid's first day belongs to, for dimming the days around it.
pub fn grid_month(first: NaiveDate) -> u32 {
    (first + Days::new(7)).month()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::{Local, NaiveDate, TimeZone};

    use super::days_of;
    use mailrs_domain::calendar::{Event, Occurrence};
    use mailrs_domain::{AccountId, EpochMillis};

    fn occurrence(start: (i32, u32, u32), end: (i32, u32, u32), all_day: bool) -> Occurrence {
        let at = |(y, m, d): (i32, u32, u32)| {
            let hour = match all_day {
                true => 0,
                false => 9,
            };
            Local
                .with_ymd_and_hms(y, m, d, hour, 0, 0)
                .single()
                .map(|at| at.timestamp_millis())
                .unwrap_or(0)
        };
        let event = Event {
            title: "Probe".to_string(),
            all_day,
            start: at(start),
            end: at(end),
            ..Event::default()
        };
        Occurrence {
            account_id: AccountId::from(1),
            event: Arc::new(event),
            start: at(start),
            end: at(end),
        }
    }

    fn first() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 1).unwrap()
    }

    /// An event that ends at the next midnight ends the day before: a
    /// one-day all-day event shows once, not twice.
    #[test]
    fn an_exclusive_midnight_end_stops_at_the_day_before() {
        let rows = days_of(first(), 31, &[occurrence((2026, 12, 6), (2026, 12, 7), true)], &Local);
        assert_eq!(rows[5], vec![0]);
        assert!(rows[6].is_empty());
    }

    /// A span across days shows on each of them.
    #[test]
    fn a_span_shows_on_every_day_it_covers() {
        let rows = days_of(first(), 31, &[occurrence((2026, 12, 8), (2026, 12, 10), true)], &Local);
        assert_eq!(rows[7], vec![0]);
        assert_eq!(rows[8], vec![0]);
        assert!(rows[9].is_empty());
    }

    /// A timed event shows on the day it starts and ends, once.
    #[test]
    fn a_timed_event_shows_once() {
        let rows = days_of(first(), 31, &[occurrence((2026, 12, 6), (2026, 12, 6), false)], &Local);
        assert_eq!(rows[5], vec![0]);
        assert!(rows[6].is_empty());
    }

    /// Days outside the grid are not drawn, so an event reaching past it
    /// stops at its edge.
    #[test]
    fn days_outside_the_grid_are_dropped() {
        let rows = days_of(first(), 7, &[occurrence((2026, 11, 29), (2026, 12, 3), true)], &Local);
        assert_eq!(rows.len(), 7);
        // 29 November to 2 December, clipped to the grid that starts on 1.
        assert_eq!(rows[0], vec![0]);
        assert_eq!(rows[1], vec![0]);
        assert!(rows[2].is_empty());
    }
}
