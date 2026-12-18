//! What a Gmail account's Preferences page says about its sign-in, shared
//! by the GTK page and the GPUI shell.

use mailrs_domain::translate::gettext;
use mailrs_domain::{GmailSignIn, MailRoute, SignInClient};

use crate::offered;

/// One line of a Gmail account's page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// What the account's sign-in gives: every Gmail feature, or mail,
    /// calendar and contacts only.
    Features { every: bool },
    /// An account that reads its mail through this computer's sign-in has
    /// no filters, aliases or automatic reply, and says so.
    Limits { text: String },
    /// The account signs in through the person's own Google project.
    OwnProject,
    /// Something the account does on gmail.com only, with the link.
    Gap {
        text: String,
        link: &'static str,
        label: String,
    },
}

/// The lines under an account's address, from how it signs in.
pub fn lines(sign_in: &GmailSignIn) -> Vec<Line> {
    let mut lines = Vec::new();
    let on_goa = sign_in.on_online_accounts();
    match sign_in.route() {
        MailRoute::GmailApi => lines.push(Line::Features { every: true }),
        MailRoute::Imap => {
            lines.push(Line::Features { every: false });
            if on_goa {
                lines.push(Line::Limits {
                    text: gettext(
                        "Filters, aliases and the automatic reply need Gmail's own connection, which this computer's Google sign-in doesn't offer.",
                    ),
                });
            } else {
                lines.push(Line::Gap {
                    text: offered::filters_gap(),
                    link: offered::FILTERS_LINK,
                    label: offered::filters_link_label(),
                });
                lines.push(Line::Gap {
                    text: offered::reply_gap(),
                    link: offered::SETTINGS_LINK,
                    label: offered::settings_link_label(),
                });
            }
        }
    }
    if sign_in.client() == SignInClient::Own {
        lines.push(Line::OwnProject);
    }
    lines
}
