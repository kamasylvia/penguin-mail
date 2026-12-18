//! What an OpenPGP key or S/MIME certificate import came to, in words,
//! shared by the GTK dialog and the GPUI shell.

use mailrs_domain::translate::{fill, fill_plural, gettext};
use mailrs_pgp::gnupg::{Change, Import};

/// Which engine a file goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pgp,
    Smime,
}

/// Why an import brought nothing in, in the reader's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The passphrase was wrong or never came. Trying again makes sense.
    Passphrase(String),
    /// Anything else: not a key, an unreadable file, a program that would
    /// not run.
    Other(String),
}

/// What the dialog after an import says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub heading: String,
    pub body: String,
    /// One row per key or certificate, the first [`SHOWN`] of them.
    pub lines: Vec<Line>,
    /// How many more came in than the rows show.
    pub more: usize,
    /// Whether to offer Try Again.
    pub retry: bool,
}

/// One key or certificate on the dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// The name on it, or its address, or its fingerprint.
    pub title: String,
    /// The address, when the title is the name.
    pub subtitle: Option<String>,
    /// What the import did for it.
    pub status: String,
}

/// How many rows the dialog shows before it counts the rest.
pub const SHOWN: usize = 6;

/// The dialog's words for one import of `kind`.
pub fn report(kind: Kind, outcome: Result<&[Import], Failure>) -> Report {
    let found = match outcome {
        Ok(found) => found,
        Err(failure) => {
            let (body, retry) = match failure {
                Failure::Passphrase(reason) => (reason, true),
                Failure::Other(reason) => (reason, false),
            };
            return Report {
                heading: match kind {
                    Kind::Pgp => gettext("Key Not Imported"),
                    Kind::Smime => gettext("Certificate Not Imported"),
                },
                body,
                lines: Vec::new(),
                more: 0,
                retry,
            };
        }
    };
    let changed = found
        .iter()
        .filter(|import| import.change != Change::Unchanged)
        .count();
    let secret = found
        .iter()
        .any(|import| import.secret && import.change == Change::New);
    let count = changed.to_string();
    let heading = match (kind, changed) {
        (_, 0) => gettext("Already Imported"),
        (Kind::Pgp, _) => fill_plural(
            "Key Imported",
            "{count} Keys Imported",
            changed,
            &[("count", &count)],
        ),
        (Kind::Smime, _) => fill_plural(
            "Certificate Imported",
            "{count} Certificates Imported",
            changed,
            &[("count", &count)],
        ),
    };
    let body = match (kind, changed, secret) {
        (Kind::Pgp, 0, _) => gettext("gpg already holds everything in this file."),
        (Kind::Smime, 0, _) => gettext("gpgsm already holds everything in this file."),
        (Kind::Pgp, _, true) => gettext(
            "You can sign and decrypt with the secret key now. gpg asks for its passphrase \
             the first time.",
        ),
        (Kind::Smime, _, true) => gettext("You can sign and decrypt with the secret key now."),
        (Kind::Pgp, _, false) => fill_plural(
            "You can encrypt to this person and check their signatures.",
            "You can encrypt to these people and check their signatures.",
            changed,
            &[],
        ),
        (Kind::Smime, _, false) => fill_plural(
            "Penguin Mail can check signatures made with this certificate.",
            "Penguin Mail can check signatures made with these certificates.",
            changed,
            &[],
        ),
    };
    Report {
        heading,
        body,
        lines: found.iter().take(SHOWN).map(line).collect(),
        more: found.len().saturating_sub(SHOWN),
        retry: false,
    }
}

/// The row for one key or certificate.
pub(crate) fn line(import: &Import) -> Line {
    let (title, subtitle) = match (&import.name, &import.address) {
        (Some(name), address) => (name.clone(), address.clone()),
        (None, Some(address)) => (address.clone(), None),
        (None, None) => (short(&import.fingerprint), None),
    };
    let status = match (import.change, import.secret) {
        (Change::New, true) => gettext("New, with secret key"),
        (Change::New, false) => gettext("New"),
        (Change::Updated, _) => gettext("Updated"),
        (Change::Unchanged, _) => gettext("Already here"),
    };
    Line {
        title,
        subtitle,
        status,
    }
}

/// The last sixteen hex digits of a fingerprint in groups of four, the
/// way GnuPG prints a long key id, for a key that names nobody.
fn short(fingerprint: &str) -> String {
    let tail = fingerprint
        .get(fingerprint.len().saturating_sub(16)..)
        .unwrap_or(fingerprint);
    tail.as_bytes()
        .chunks(4)
        .map(|group| String::from_utf8_lossy(group).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The row under the others when more came in than they show.
pub fn more_text(more: usize) -> String {
    fill_plural(
        "And {count} more",
        "And {count} more",
        more,
        &[("count", &more.to_string())],
    )
}

/// The words for a file that could not be read from disk.
pub fn unreadable(file: &str, reason: &str) -> Failure {
    Failure::Other(fill(
        &gettext("Could not read {file}: {reason}"),
        &[("file", file), ("reason", reason)],
    ))
}
