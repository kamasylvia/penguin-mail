//! The invitation card's own wording and propose-time arithmetic, shared
//! by the GTK card and the GPUI strip.

use chrono::{DateTime, Days, Local, TimeDelta};
use mailrs_domain::EpochMillis;
use mailrs_domain::invitation::{Invitation, Method};
use mailrs_domain::translate::{fill, fill_plural, gettext};

/// What goes between two parts of one line on the card.
pub(crate) const DOT: &str = " · ";

/// The times the propose list offers, each the same meeting moved whole.
/// A day and a week go through the local calendar rather than through
/// arithmetic on the instant, so the hour stays put across a clock change.
pub(crate) fn nearby(starts_at: EpochMillis) -> Vec<(String, EpochMillis)> {
    let Some(start) = DateTime::from_timestamp_millis(starts_at).map(|at| at.with_timezone(&Local))
    else {
        return Vec::new();
    };
    [
        (
            gettext("Half an Hour Later"),
            Some(start + TimeDelta::minutes(30)),
        ),
        (gettext("An Hour Later"), Some(start + TimeDelta::hours(1))),
        (
            gettext("Same Time Tomorrow"),
            start.checked_add_days(Days::new(1)),
        ),
        (
            gettext("Same Time Next Week"),
            start.checked_add_days(Days::new(7)),
        ),
    ]
    .into_iter()
    .filter_map(|(label, at)| Some((label, at?.timestamp_millis())))
    .collect()
}

/// "You have Design crit then", for an event the user already has while
/// this one runs. Two clashes name both; more than two name the first and
/// count the rest, since the point is that the hour is taken.
pub(crate) fn clash(busy: &[String]) -> Option<String> {
    Some(match busy {
        [] => return None,
        [one] => fill(&gettext("You have {event} then"), &[("event", one)]),
        [one, two] => fill(
            &gettext("You have {event} and {other} then"),
            &[("event", one), ("other", two)],
        ),
        [one, rest @ ..] => fill_plural(
            "You have {event} and {count} more then",
            "You have {event} and {count} more then",
            rest.len(),
            &[("event", one), ("count", &rest.len().to_string())],
        ),
    })
}

/// "Priya Raman, organizer", or nothing when the organizer is missing.
pub(crate) fn organizer_line(event: &Invitation) -> Option<String> {
    let who = event.organizer.as_ref()?;
    Some(match event.method {
        Method::Reply => fill(
            &gettext("Reply to the invitation from {organizer}"),
            &[("organizer", who.display())],
        ),
        // The calendar's popover words its people line the same way.
        _ => fill(&gettext("{name}, organizer"), &[("name", who.display())]),
    })
}

/// The parts of one line on the card that have words, with a dot
/// between each two.
pub(crate) fn joined(parts: &[Option<String>]) -> String {
    parts
        .iter()
        .flatten()
        .map(|part| part.trim())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(DOT)
}
