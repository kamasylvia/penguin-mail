//! The calendar grid rules the run reads: whether an occurrence sits in
//! the all-day strip rather than the timed grid.

#[cfg(test)]
use mailrs_domain::calendar::Occurrence;

/// Whether `o` draws in the all-day strip: all day itself, or running
/// whole days in the local zone.
#[cfg(test)]
pub fn in_strip(o: &Occurrence) -> bool {
    o.event.all_day || super::layout::whole_days(o.start, o.end, &chrono::Local).is_some()
}
