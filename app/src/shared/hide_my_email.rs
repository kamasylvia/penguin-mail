//! The Hide My Email page's words and account filter, shared by the GTK
//! dialog and the GPUI shell.

use mailrs_domain::translate::{fill, gettext};
use mailrs_domain::{Account, AccountId};
use mailrs_sync::Offers;
use mailrs_sync::masked::{MaskedAddress, MaskedState};

/// What the list says a hidden address is for.
pub(crate) fn about() -> String {
    gettext(
        "Gmail delivers mail sent to these addresses to your inbox. Each one shows \
         which site shared your address, and you can turn one off when the spam \
         starts. Your real address is part of each one, so anyone who removes the tag \
         can still reach you, and your replies come from your main address.",
    )
}

/// What the list says when masked addresses sit beside plus addresses.
pub(crate) fn about_masked() -> String {
    gettext(
        "Addresses that hide your own. Each one shows which site you gave it to, \
         and you can turn one off when the spam starts.",
    )
}

/// The accounts that can take a hidden address: a server that makes
/// masked addresses, or rules on the server, one that labels a plus
/// address's mail and one that sends it to the Trash once it is turned
/// off ([`crate::offered::hides_addresses`]).
pub(crate) fn with_rules(accounts: Vec<Account>, offers: impl Fn(AccountId) -> Offers) -> Vec<Account> {
    accounts
        .into_iter()
        .filter(|a| crate::offered::hides_addresses(offers(a.id)))
        .collect()
}

/// `address` with a break allowed before its `@`, so a narrow row wraps it
/// there rather than in the middle of a word. The break is no part of the
/// address, so whatever shows it is named with the plain address for
/// screen readers.
pub(crate) fn breakable(address: &str) -> String {
    address.replacen('@', "\u{200b}@", 1)
}

/// A masked address's subtitle: the site, the note, the day it was made,
/// then what its state means.
pub(crate) fn masked_details(masked: &MaskedAddress) -> String {
    let mut details = vec![masked.site.clone()];
    if !masked.note.is_empty() {
        details.push(masked.note.clone());
    }
    details.extend(masked.created.map(created_on));
    match masked.state {
        MaskedState::Disabled => details.push(gettext("Off: mail to it is dropped")),
        MaskedState::Pending => details.push(gettext("Waiting for its first message")),
        MaskedState::Enabled | MaskedState::Deleted => {}
    }
    details.retain(|d| !d.is_empty());
    details.join(" · ")
}
pub(crate) fn created_on(ts: mailrs_domain::EpochMillis) -> String {
    crate::format::local(ts)
        .map(|when| {
            fill(
                &gettext("Created {date}"),
                &[(
                    "date",
                    &crate::format::day_month(when.date_naive(), chrono::Local::now().date_naive()),
                )],
            )
            // One line holds the whole date, however the subtitle wraps.
            .replace(' ', "\u{a0}")
        })
        .unwrap_or_default()
}
