//! The files attached to a calendar event, as both windows word and draw
//! them: an icon for the file's type, its title, and its upload state.
//! The icon comes from the icon theme by mime type; Google's own
//! `iconLink` is never loaded, since a remote image tells its server who
//! looked and when.

use mailrs_domain::calendar::{Attachment, UploadProblem};
use mailrs_domain::translate::{fill, gettext};
use mailrs_sync::{BackendError, Permitted, SyncError};

/// What became of a file the editor tried to upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Uploaded {
    /// On Drive, linked.
    Done(Attachment),
    /// The account has not granted Drive.
    NeedsPermission,
    /// The network or the rate limit stopped it: the file stays waiting,
    /// and the queue uploads it with the event.
    Later,
    /// Anything else, in words to show.
    Failed(String),
}

/// The editor's reading of an upload's answer.
pub fn uploaded(answer: Result<Permitted<Attachment>, SyncError>) -> Uploaded {
    match answer {
        Ok(Permitted::Done(file)) => Uploaded::Done(file),
        Ok(Permitted::NeedsPermission) | Err(SyncError::Backend(BackendError::NeedsPermission)) => {
            Uploaded::NeedsPermission
        }
        Err(SyncError::Backend(err)) if err.is_transient() => Uploaded::Later,
        Err(err) => Uploaded::Failed(err.to_string()),
    }
}

/// The theme icon for a file of type `mime`. Google's own types and the
/// office formats share the office icons; anything else falls back on its
/// top-level type, and an unknown type on the paper clip.
pub fn icon_name(mime: &str) -> &'static str {
    let mime = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let (top, sub) = mime.split_once('/').unwrap_or((mime.as_str(), ""));
    let has = |words: &[&str]| words.iter().any(|w| sub.contains(w));
    if top == "application" && has(&["google-apps.folder"]) {
        "inode-directory-symbolic"
    } else if top == "application" && has(&["google-apps.drawing"]) {
        "x-office-drawing-symbolic"
    } else if has(&["spreadsheet", "ms-excel"]) || mime == "text/csv" {
        "x-office-spreadsheet-symbolic"
    } else if has(&["presentation", "ms-powerpoint"]) {
        "x-office-presentation-symbolic"
    } else if top == "application"
        && (has(&[
            "google-apps.document",
            "wordprocessing",
            "opendocument.text",
            "msword",
        ]) || sub == "pdf")
    {
        "x-office-document-symbolic"
    } else if top == "application"
        && has(&["zip", "gzip", "x-tar", "x-7z", "x-rar", "x-bzip", "x-xz"])
    {
        "package-x-generic-symbolic"
    } else {
        match top {
            "image" => "image-x-generic-symbolic",
            "audio" => "audio-x-generic-symbolic",
            "video" => "video-x-generic-symbolic",
            "text" => "text-x-generic-symbolic",
            _ => "mail-attachment-symbolic",
        }
    }
}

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
