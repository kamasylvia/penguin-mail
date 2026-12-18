//! The key of an event as a view names it, shared by the calendar's
//! blocks and the run that points popovers at them.

#[cfg(test)]
use mailrs_domain::AccountId;
#[cfg(test)]
use mailrs_domain::calendar::Occurrence;

/// Which event a block draws: its account, calendar and id. The view
/// finds a block by it to point a popover at an event it opens by name.
#[cfg(test)]
pub type EventKey = (AccountId, String, String);

/// The key of the event `o` is an occurrence of.
#[cfg(test)]
pub fn key_of(o: &Occurrence) -> EventKey {
    (o.account_id, o.event.calendar.clone(), o.event.id.clone())
}
