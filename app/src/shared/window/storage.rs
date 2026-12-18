//! The storage banner's rules: what it says and when it shows.

use std::cell::Cell;

use mailrs_domain::AccountId;
use mailrs_domain::translate::{fill, gettext};
use mailrs_sync::Storage;
use mailrs_sync::Mailbox;
use mailrs_sync::mailbox::Standard;

/// What the banner says about `address`, or `None` while it has room.
pub(crate) fn banner_line(address: &str, storage: Storage) -> Option<String> {
    if !storage.past_warning() {
        return None;
    }
    Some(if storage.full() {
        fill(
            &gettext("{address} is full and may refuse new mail"),
            &[("address", address)],
        )
    } else {
        fill(
            &gettext("{address} is {percent}% full"),
            &[
                ("address", address),
                ("percent", &storage.percent().to_string()),
            ],
        )
    })
}

/// Whether a banner the person took down stays down. `when_full` says
/// whether the account was full then. Any other level is new news: full
/// after nearly full, nearly full again after full, or room again.
pub(crate) fn stays_dismissed(when_full: bool, storage: Storage) -> bool {
    storage.past_warning() && storage.full() == when_full
}

/// Whether the band for `account` shows over `mailbox`: All Inboxes and
/// the account's own mailboxes, but not a search, which is about what
/// was asked for.
pub(crate) fn shows_in(mailbox: &Mailbox, account: AccountId) -> bool {
    match mailbox {
        Mailbox::Unified(Standard::Inbox) => true,
        Mailbox::Search { .. } => false,
        _ => mailbox.account() == Some(account),
    }
}

/// The band's words with a break allowed before the address's "@", for a
/// list too narrow for the whole address. Only for show: the label is not
/// selectable, so the hidden character never reaches a clipboard.
pub(crate) fn breakable(line: &str) -> String {
    line.replacen('@', "\u{200b}@", 1)
}

/// Whether the account was full when its band last changed, and whether
/// the person closed the band at that level. Closing lasts until the next
/// launch or the next level, as Review Storage's dismissal does: a band
/// closed while nearly full comes back once the account is full, and the
/// other way round.
#[derive(Default)]
pub(crate) struct Level {
    pub(crate) full: Cell<bool>,
    closed: Cell<bool>,
}

impl Level {
    pub(crate) fn set_full(&self, full: bool) {
        if self.full.replace(full) != full {
            self.closed.set(false);
        }
    }

    pub(crate) fn close(&self) {
        self.closed.set(true);
    }

    pub(crate) fn closed(&self) -> bool {
        self.closed.get()
    }
}
