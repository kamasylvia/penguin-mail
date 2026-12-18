//! Reading a calendar file from disk, shared by the GTK file window, the
//! thread run and the GPUI shell.

use std::path::Path;

use mailrs_domain::invitation::{self, Invitation, Method};
use mailrs_domain::translate::gettext;

/// The largest file read. A calendar file is text, and a few hundred
/// kilobytes already holds years of events.
pub(crate) const MOST_BYTES: u64 = 4 * 1024 * 1024;

/// The events of a file, as the card offers them. A request asks somebody
/// to answer it, and a file has nobody to answer to, so it reads as an
/// event to keep like the rest.
pub fn events_of(text: &str) -> Vec<Invitation> {
    invitation::read_all(text)
        .into_iter()
        .map(|event| match event.method {
            Method::Request => Invitation {
                method: Method::Publish,
                ..event
            },
            _ => event,
        })
        .collect()
}

/// Why a file gave no events, in words for the window.
fn unreadable(path: &Path) -> Option<String> {
    let size = std::fs::metadata(path).map(|m| m.len());
    match size {
        Err(err) => Some(err.to_string()),
        Ok(size) if size > MOST_BYTES => Some(gettext("This file is too large to be a calendar.")),
        Ok(_) => None,
    }
}

/// Reads `path` into the events its card offers, or the words saying
/// why it could not be read. Both windows read a calendar file through
/// this, so the size ceiling, the mapping of a saved invitation and the
/// failure line stay the same.
pub(crate) fn read_events(path: &Path) -> Result<Vec<Invitation>, String> {
    match unreadable(path) {
        Some(why) => Err(why),
        None => std::fs::read(path)
            .map(|bytes| events_of(&String::from_utf8_lossy(&bytes)))
            .map_err(|err| err.to_string()),
    }
}
