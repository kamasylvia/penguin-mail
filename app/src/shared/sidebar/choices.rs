//! Every mailbox a person may put in Favorites, for the sidebar and the
//! Favorites editor.
use mailrs_sync::mailbox::folder_name;

/// How the sidebar and window show a `Folder`.
pub trait FolderLook {
    fn name(self) -> String;
}

impl FolderLook for Folder {
    fn name(self) -> String {
        folder_name(self)
    }

}

use mailrs_domain::translate::gettext;
use mailrs_domain::{Account, Folder, Label};
use mailrs_sync::Mailbox;
use mailrs_sync::mailbox::Standard;

#[derive(Clone)]
pub struct MailboxChoice {
    pub key: String,
    pub mailbox: Mailbox,
    pub name: String,
}

/// Every mailbox a person may put in Favorites. Account addresses make
/// keys stable even if the local numeric account ids change.
pub fn mailbox_choices(
    accounts: &[(Account, Vec<Label>)],
    smart: &[mailrs_domain::SmartMailbox],
    vips: &[(String, String)],
) -> Vec<MailboxChoice> {
    let mut choices = Vec::new();
    let mut add = |key: String, mailbox: Mailbox, name: String| {
        choices.push(MailboxChoice { key, mailbox, name });
    };
    for which in Standard::ALL {
        add(
            format!("all:{}", which.key()),
            Mailbox::Unified(which),
            which.unified_name(),
        );
    }
    for folder in Folder::ALL {
        add(
            format!("all:{folder:?}"),
            Mailbox::Folder {
                account_id: None,
                folder,
            },
            folder.name(),
        );
    }
    for (key, mailbox, name) in [
        ("outbox", Mailbox::Outbox, gettext("Outbox")),
        (
            "scheduled",
            Mailbox::Scheduled,
            gettext("Send Later"),
        ),
        ("reminders", Mailbox::Reminders, gettext("Remind Me")),
        ("follow-up", Mailbox::FollowUp, gettext("Follow Up")),
    ] {
        add(key.into(), mailbox, name);
    }
    if !vips.is_empty() {
        add(
            "vips".into(),
            Mailbox::Vips {
                emails: vips.iter().map(|(email, _)| email.clone()).collect(),
                name: gettext("VIPs"),
            },
            gettext("VIPs"),
        );
    }
    for folder in smart {
        add(
            format!("smart:{}", folder.id),
            Mailbox::Smart(folder.clone()),
            folder.name.clone(),
        );
    }
    for (account, labels) in accounts {
        let root = format!("account:{}", account.email.to_ascii_lowercase());
        for which in Standard::ALL {
            add(
                format!("{root}:{}", which.key()),
                Mailbox::Standard {
                    account_id: account.id,
                    which,
                },
                which.name(),
            );
        }
        for folder in Folder::ALL {
            add(
                format!("{root}:{folder:?}"),
                Mailbox::Folder {
                    account_id: Some(account.id),
                    folder,
                },
                folder.name(),
            );
        }
        for label in labels.iter().filter(|label| {
            matches!(
                label.kind,
                mailrs_domain::LabelKind::User
                    | mailrs_domain::LabelKind::Group
                    | mailrs_domain::LabelKind::Tag
            )
        }) {
            add(
                format!("{root}:label:{}", label.id),
                Mailbox::Label {
                    account_id: account.id,
                    label_id: label.id.clone(),
                    name: label.name.replace('/', " › "),
                },
                label.name.clone(),
            );
        }
    }
    choices
}
