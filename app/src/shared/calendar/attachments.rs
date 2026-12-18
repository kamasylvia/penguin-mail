//! The files attached to a calendar event, as both windows word and draw
//! them: an icon for the file's type, its title, and its upload state.
//! The icon comes from the icon theme by mime type; Google's own
//! `iconLink` is never loaded, since a remote image tells its server who
//! looked and when.

use mailrs_domain::calendar::{Attachment, UploadProblem};
use mailrs_domain::translate::{fill, gettext};


/// The words a row shows for `file`: its title, or the name of the file it
/// waits to upload, or a stand-in when neither says anything.
pub fn title(file: &Attachment) -> String {
    let title = file.title.trim();
    if !title.is_empty() {
        return title.to_string();
    }
    file.waiting
        .as_deref()
        .and_then(|path| std::path::Path::new(path).file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| gettext("Untitled file"))
}

/// The second line of a row for a file still waiting to upload: when it
/// goes, or why it did not. `None` for a file on Drive.
pub fn note(file: &Attachment) -> Option<String> {
    file.waiting.as_ref()?;
    Some(match &file.problem {
        None => gettext("Uploads when you are back online"),
        Some(UploadProblem::NeedsAccess) => gettext("Waiting for access"),
        Some(UploadProblem::NotFound) => gettext("File not found"),
        Some(UploadProblem::Refused(reason)) => fill(
            &gettext("Could not upload: {reason}"),
            &[("reason", reason)],
        ),
    })
}

/// Whether the event's guests can open `file`, for a file the app uploaded
/// on an event with guests. `None` otherwise.
pub fn share_note(file: &Attachment, has_guests: bool) -> Option<String> {
    match (file.share, has_guests) {
        (Some(true), true) => Some(gettext("Guests can open this file")),
        (Some(false), true) => Some(gettext("Not shared with the guests")),
        _ => None,
    }
}
/// The words a screen reader hears for a row that opens `file`.
pub fn open_words(file: &Attachment) -> String {
    fill(
        &gettext("Open {file} in the browser"),
        &[("file", &title(file))],
    )
}
