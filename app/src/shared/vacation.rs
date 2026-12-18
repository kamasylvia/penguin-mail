//! The automatic reply's own wording, shared by the GTK dialog and the
//! GPUI shell.

use mailrs_domain::Provider;
use mailrs_domain::translate::{fill, gettext};

/// The switch's subtitle: who answers while the person is away. An IMAP
/// account with no provider name has only "IMAP" to call its server, which
/// reads badly as a subject, so it says "Your mail server".
pub(crate) fn away_subtitle(provider_name: &str) -> String {
    let who = if provider_name == Provider::Imap.name() {
        gettext("Your mail server")
    } else {
        provider_name.to_string()
    };
    fill(
        &gettext("{provider} answers new mail while you are away, even when this computer is off"),
        &[("provider", &who)],
    )
}

/// The subject a save sends: what was typed when the row shows, and what
/// the reply already held when it does not, so a hidden row never blanks it.
pub(crate) fn subject_to_save(shown: bool, typed: &str, kept: &str) -> String {
    if shown {
        typed.to_string()
    } else {
        kept.to_string()
    }
}
