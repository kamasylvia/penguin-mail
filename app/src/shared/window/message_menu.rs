//! Which items one message's menu carries, decided from the message and
//! mailbox with no widget in sight.

use mailrs_domain::translate::{fill, gettext};
use mailrs_domain::Folder;
use mailrs_sync::Offers;
use mailrs_sync::Mailbox;

use crate::offered::Filing;

/// One message of the open thread, as far as its menu cares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Message {
    pub id: String,
    pub unread: bool,
    pub flagged: bool,
    /// Something can go out in answer: the message is no draft, which
    /// nobody has received yet, and a loose one was opened with an
    /// account to send from.
    pub answerable: bool,
    /// The sender's address, for Copy Address. `None` when the message
    /// names no sender.
    pub sender: Option<String>,
    /// The sender as the message header shows them, for the heading over
    /// the menu.
    pub from: Option<String>,
    /// The only message of its thread, so a change to it takes the whole
    /// conversation out of the mailbox on screen.
    pub alone: bool,
    /// A message from its own bytes, in no mailbox, so nothing files,
    /// marks or labels it.
    pub loose: bool,
}




/// One entry of a message's menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Item {
    Reply,
    ReplyAll,
    Forward,
    Archive,
    Trash,
    DeleteForever,
    MarkRead,
    MarkUnread,
    Flag,
    Unflag,
    /// Opens the seven colours the flag button offers, plus Clear Flag.
    FlagColor,
    Label,
    /// Label's place on an account that files in folders: the same picker,
    /// which there moves the message into one folder.
    MoveToFolder,
    /// Opens the tags of an account that keeps them beside its folders.
    Tags,
    Export,
    CopyAddress,
    CopyMailId,
}

impl Item {
    /// The words the reader sees. They name no message: the heading over
    /// the menu says which one it opened on, and a screen reader reads
    /// that heading before the items under it.
    pub(crate) fn label(self) -> String {
        match self {
            Item::Reply => gettext("Reply"),
            Item::ReplyAll => gettext("Reply All"),
            Item::Forward => gettext("Forward"),
            Item::Archive => gettext("Archive"),
            Item::Trash => gettext("Move to Trash"),
            Item::DeleteForever => gettext("Delete Forever"),
            Item::MarkRead => gettext("Mark as Read"),
            Item::MarkUnread => gettext("Mark as Unread"),
            Item::Flag => gettext("Flag"),
            Item::Unflag => gettext("Unflag"),
            Item::FlagColor => gettext("Flag Color"),
            Item::Label => Filing::Labels.menu_item(),
            Item::MoveToFolder => Filing::Folders.menu_item(),
            Item::Tags => gettext("Tags…"),
            Item::Export => gettext("Export…"),
            Item::CopyAddress => gettext("Copy Address"),
            Item::CopyMailId => gettext("Copy Mail ID"),
        }
    }

}

/// The menu for `message` in `mailbox`, on an account that `offers` what
/// it does, in groups the menu draws apart. An item that would do nothing
/// here is left out rather than greyed.
pub(crate) fn groups(message: &Message, mailbox: &Mailbox, offers: Offers) -> Vec<Vec<Item>> {
    let mut groups = Vec::new();
    if message.answerable {
        groups.push(vec![Item::Reply, Item::ReplyAll, Item::Forward]);
    }
    let mut out = vec![Item::Export];
    if message.sender.is_some() {
        out.push(Item::CopyAddress);
    }
    if message.loose {
        groups.push(out);
        return groups;
    }
    // Copy Mail ID sits with the other copies rather than in `out`: a loose
    // message has no stored id, so it must not offer one.
    let mut filing = vec![Item::Archive];
    filing.extend(delete_item(mailbox, offers.delete_forever));
    filing.push(match message.unread {
        true => Item::MarkRead,
        false => Item::MarkUnread,
    });
    groups.push(filing);
    let mut marks = vec![
        match message.flagged {
            true => Item::Unflag,
            false => Item::Flag,
        },
        Item::FlagColor,
        match offers.labels {
            true => Item::Label,
            false => Item::MoveToFolder,
        },
    ];
    if offers.tags {
        marks.push(Item::Tags);
    }
    groups.push(marks);
    out.push(Item::CopyMailId);
    groups.push(out);
    groups
}

/// What Delete comes to on one message. In the Trash there is nowhere
/// further to move it, so it is erased, on a server that `erases`; on one
/// that cannot, the item stays out. A mailbox that lists something other
/// than mail has Delete call that off for the whole conversation, which is
/// no change to one message, so the item stays out there too.
pub(crate) fn delete_item(mailbox: &Mailbox, erases: bool) -> Option<Item> {
    match mailbox {
        Mailbox::Scheduled | Mailbox::Outbox | Mailbox::Reminders | Mailbox::FollowUp => None,
        _ if mailbox.folder() == Some(Folder::Trash) => erases.then_some(Item::DeleteForever),
        _ => Some(Item::Trash),
    }
}

/// The heading over the menu. The items under it are worded as the header
/// buttons are, so this line is what says the menu changes one message and
/// which one, to a reader and to a screen reader alike.
pub(crate) fn heading(message: &Message) -> String {
    match &message.from {
        Some(from) => fill(&gettext("Message from {sender}"), &[("sender", from)]),
        None => gettext("This Message"),
    }
}
