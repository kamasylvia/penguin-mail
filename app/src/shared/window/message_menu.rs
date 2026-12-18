//! Which items one message's menu carries, decided from the message and
//! mailbox with no widget in sight.

use mailrs_domain::translate::{fill, gettext};
use mailrs_domain::{Folder, Role, Target};
use mailrs_sync::Offers;
use mailrs_sync::Mailbox;

use crate::offered::Filing;
use crate::open_thread::OpenThread;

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

/// What the menu needs about one message of `open`. `None` when the thread
/// holds no such message, or when it is a queued message that Gmail has
/// never seen and none of these actions can reach.
pub(crate) fn message_of(open: &OpenThread, message_id: &str) -> Option<Message> {
    if open.queued.is_some() {
        return None;
    }
    let meta = open.messages.iter().find(|m| m.id == message_id)?;
    Some(Message {
        id: meta.id.clone(),
        unread: meta.is_unread(),
        flagged: meta.is_flagged(),
        answerable: !meta.in_role(Role::Drafts)
            && open.loose.as_ref().is_none_or(|loose| loose.has_account),
        sender: meta
            .from
            .as_ref()
            .map(|from| from.email.clone())
            .filter(|email| !email.trim().is_empty()),
        from: meta
            .from
            .as_ref()
            .map(|from| from.display().to_string())
            .filter(|shown| !shown.trim().is_empty()),
        alone: open.messages.len() == 1,
        loose: open.is_loose(),
    })
}

/// What an item of that menu applies to: the message alone, never the
/// conversation around it. `None` when the thread has moved on since the
/// menu opened.
pub(crate) fn target_of(open: &OpenThread, message_id: &str) -> Option<Target> {
    open.messages.iter().find(|m| m.id == message_id)?;
    Some(Target {
        account_id: open.account_id,
        thread_id: open.thread_id.clone(),
        message_id: Some(message_id.to_string()),
    })
}

/// The string copying `message_id` of `open` leaves behind: its mail id, or
/// its Message-ID when the thread holds no stored mail, as a queued or a
/// loose one does not. `None` when the thread has moved on since the menu
/// opened, or when even the Message-ID is missing.
pub(crate) fn copyable_id(open: &OpenThread, message_id: &str) -> Option<String> {
    if open.queued.is_some() || open.is_loose() {
        let meta = open.messages.iter().find(|m| m.id == message_id)?;
        return meta.rfc822_msgid.clone();
    }
    target_of(open, message_id)
        .map(|target| mailrs_mcp::MailId::new(target.account_id, message_id).to_string())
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

    /// The `win.` action the item activates, which takes the message id as
    /// its target so the item names the message it changes. `None` for
    /// Flag Color, which opens a submenu whose own items each carry a
    /// colour beside that id.
    pub(crate) fn action(self) -> Option<&'static str> {
        Some(match self {
            Item::Reply => "win.message-reply",
            Item::ReplyAll => "win.message-reply-all",
            Item::Forward => "win.message-forward",
            Item::Archive => "win.message-archive",
            Item::Trash | Item::DeleteForever => "win.message-trash",
            Item::MarkRead | Item::MarkUnread => "win.message-toggle-read",
            Item::Flag | Item::Unflag => "win.message-flag",
            Item::FlagColor => return None,
            Item::Label | Item::MoveToFolder => "win.message-label",
            Item::Tags => "win.message-tag",
            Item::Export => "win.message-export",
            Item::CopyAddress => "win.message-copy-address",
            Item::CopyMailId => "win.message-copy-mail-id",
        })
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
