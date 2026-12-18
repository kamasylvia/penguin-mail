//! What a thread row says as a person and a screen reader, shared by the
//! GTK list and the GPUI list.

use mailrs_domain::ThreadSummary;
use mailrs_domain::translate::{fill, gettext};

/// Whose face the row shows, as a name and an address: the recipient on
/// a row named after who its message goes to, else the newest sender.
/// The address keys the colour, the photo and the VIP star.
pub fn person(thread: &ThreadSummary) -> (&str, &str) {
    match thread.recipient.as_deref() {
        Some(to) => (to.display(), &to.email),
        None => (&thread.from, &thread.from_email),
    }
}
/// What the row says out loud. The dot, the bold and the calendar mark
/// are on screen, so the words say them too.
pub(crate) fn spoken(
    unread: bool,
    invitation: bool,
    sender: &str,
    subject: &str,
    snippet: &str,
) -> String {
    let pattern = match (unread, invitation) {
        (true, true) => gettext("Unread invitation, {sender}, {subject}, {snippet}"),
        (true, false) => gettext("Unread, {sender}, {subject}, {snippet}"),
        (false, true) => gettext("Invitation, {sender}, {subject}, {snippet}"),
        (false, false) => gettext("{sender}, {subject}, {snippet}"),
    };
    fill(
        &pattern,
        &[
            ("sender", sender),
            ("subject", subject),
            ("snippet", snippet),
        ],
    )
}
/// `text` as one paragraph. A label clamps its lines within each
/// paragraph, so a preview that kept the body's line breaks would show
/// every line of it.
pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
