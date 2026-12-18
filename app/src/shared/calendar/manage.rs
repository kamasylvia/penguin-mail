//! The calendar list's own words, shared by the GTK menus and the GPUI
//! shell.

use mailrs_domain::translate::{fill, fill_plural, gettext};

/// The colour a new calendar starts in: Blue, the fifth label colour.
pub(crate) const FIRST_COLOR: usize = 5;


/// The line under "Delete “Work”?", which says what goes with it.
pub(crate) fn delete_body(events: usize) -> String {
    match events {
        0 => gettext("The calendar is deleted on every device. This cannot be undone."),
        n => fill_plural(
            "The calendar and its {count} event are deleted on every device. This cannot be undone.",
            "The calendar and its {count} events are deleted on every device. This cannot be undone.",
            n,
            &[("count", &n.to_string())],
        ),
    }
}
/// The line under "New Calendar", for the account at `address`.
pub fn new_calendar_body(address: &str) -> String {
    fill(
        &gettext("A calendar of your own on {account}, on every device."),
        &[("account", address)],
    )
}
