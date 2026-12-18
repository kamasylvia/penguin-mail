//! The menu one message of an open conversation carries.
//!
//! A thread on screen is several messages, and a reader who wants only the
//! third one out of the inbox has no button for it: the header acts on the
//! whole conversation. A right click inside a message opens this menu, and
//! every item in it changes that message alone, the way a per-message label
//! change does in Gmail.
//!
//! [`groups`] decides which items a message gets, with no widget in sight:
//! the mailbox says whether Delete moves mail or erases it, and the
//! message's own marks word the read and flag items. What the items then
//! do is [`MESSAGE_ACTIONS`](super::shortcuts::MESSAGE_ACTIONS), each
//! carrying the message id as its target, so one archive goes on the undo
//! stack like any other.

use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;
use mailrs_domain::translate::{fill, gettext};
use mailrs_domain::{FlagColor, Target};
#[cfg(test)]
use mailrs_domain::Folder;
#[cfg(test)]
use mailrs_sync::Offers;

use super::MainWindow;
use super::press::{Button, Press, Scope};
use super::reach::Reach;
use super::triage::Marks;
#[cfg(test)]
use crate::open_thread::OpenThread;
#[cfg(test)]
use crate::ui::Mailbox;
use crate::ui::conversation::{Action, ConversationView};
pub(crate) use crate::shared::window::message_menu::*;


/// The menu model for `message`, every item carrying its id.
fn menu_model(message: &Message, groups: &[Vec<Item>]) -> gio::Menu {
    let message_id = &message.id;
    let menu = gio::Menu::new();
    for (index, group) in groups.iter().enumerate() {
        let section = gio::Menu::new();
        for item in group {
            let Some(action) = item.action() else {
                section.append_submenu(Some(&item.label()), &flag_colors(message_id));
                continue;
            };
            let entry = gio::MenuItem::new(Some(&item.label()), None);
            entry.set_action_and_target_value(Some(action), Some(&message_id.to_variant()));
            section.append_item(&entry);
        }
        menu.append_section((index == 0).then(|| heading(message)).as_deref(), &section);
    }
    menu
}

/// The colours the flag button offers, worded for one message.
fn flag_colors(message_id: &str) -> gio::Menu {
    let menu = gio::Menu::new();
    let colors = gio::Menu::new();
    for color in FlagColor::ALL {
        let entry = gio::MenuItem::new(Some(&color.name()), None);
        entry.set_action_and_target_value(
            Some("win.message-flag-color"),
            Some(&(color.as_str(), message_id).to_variant()),
        );
        colors.append_item(&entry);
    }
    menu.append_section(None, &colors);
    let clear = gio::Menu::new();
    let entry = gio::MenuItem::new(Some(&gettext("Clear Flag")), None);
    entry.set_action_and_target_value(
        Some("win.message-flag-color"),
        Some(&("none", message_id).to_variant()),
    );
    clear.append_item(&entry);
    menu.append_section(None, &clear);
    menu
}

impl MainWindow {
    /// Opens the menu for one message of `view`, at the point the reader
    /// asked from.
    pub(super) fn open_message_menu(
        self: &Rc<Self>,
        view: &Rc<ConversationView>,
        message_id: &str,
        x: f64,
        y: f64,
    ) {
        let Some(message) = view.find(|open| message_of(open, message_id)) else {
            return;
        };
        let Some(target) = self.message_target(view, message_id) else {
            return;
        };
        let offers = self.offers(target.account_id);
        let model = menu_model(&message, &groups(&message, &self.mailbox_of(view), offers));
        view.popup_message_menu(&model, x, y);
    }

    /// Runs an archive, trash or mark on one message. It reads the same
    /// table the header buttons read, with that message's own marks in
    /// place of the conversation's.
    pub(super) fn organize_message(
        self: &Rc<Self>,
        view: &Rc<ConversationView>,
        action: &Action,
        message_id: &str,
    ) {
        if let Some(button) = Button::of(action) {
            self.press_message(view, message_id, Press::Button(button));
        }
    }

    /// Flags one message in `color`, or takes its flag off with `None`.
    pub(super) fn flag_message(
        self: &Rc<Self>,
        view: &Rc<ConversationView>,
        message_id: &str,
        color: Option<FlagColor>,
    ) {
        self.press_message(view, message_id, Press::Flag(color));
    }

    /// Carries out `press` on one message of `view`. A thread of one
    /// message leaves the mailbox with that message; a longer one stays,
    /// and so does the reader.
    fn press_message(self: &Rc<Self>, view: &Rc<ConversationView>, message_id: &str, press: Press) {
        let Some(message) = view.find(|open| message_of(open, message_id)) else {
            return;
        };
        let Some(target) = self.message_target(view, message_id) else {
            return;
        };
        let reach = Reach {
            targets: vec![target],
            marks: Marks {
                unread: message.unread,
                flagged: message.flagged,
            },
            muted: false,
            mailbox: self.mailbox_of(view),
        };
        let scope = Scope::Message {
            alone: message.alone,
        };
        self.press_on(view, reach, scope, press);
    }

    /// Opens the label list over one message, which adds and removes that
    /// message's labels rather than the conversation's.
    pub(super) fn label_message(self: &Rc<Self>, view: &Rc<ConversationView>, message_id: &str) {
        let Some(target) = self.message_target(view, message_id) else {
            return;
        };
        let applied = view
            .find(|open| {
                open.messages
                    .iter()
                    .find(|m| m.id == message_id)
                    .map(|m| m.held.mailboxes.iter().cloned().collect())
            })
            .unwrap_or_default();
        // No conversation to move on from: the thread keeps its other
        // messages, so the reader stays where they are.
        let popover = self.label_popover_for(vec![target], applied, None, self.mailbox_of(view));
        view.popup_where_menu_was(&popover);
    }

    /// Opens the tag list over one message, which adds and removes that
    /// message's tags rather than the conversation's.
    pub(super) fn tag_message(self: &Rc<Self>, view: &Rc<ConversationView>, message_id: &str) {
        let Some(target) = self.message_target(view, message_id) else {
            return;
        };
        let applied = view
            .find(|open| {
                open.messages
                    .iter()
                    .find(|m| m.id == message_id)
                    .map(|m| m.held.mailboxes.iter().cloned().collect())
            })
            .unwrap_or_default();
        let popover = self.tag_popover_for(vec![target], applied, None);
        view.popup_where_menu_was(&popover);
    }

    /// Puts one sender's address on the clipboard.
    pub(super) fn copy_sender_address(
        self: &Rc<Self>,
        view: &Rc<ConversationView>,
        message_id: &str,
    ) {
        let Some(address) = view.find(|open| message_of(open, message_id)?.sender) else {
            return;
        };
        view.page.clipboard().set_text(&address);
        self.toast(&fill(
            &gettext("Copied {address}"),
            &[("address", &address)],
        ));
    }

    /// Puts one message's mail id on the clipboard: the canonical name the
    /// MCP tools take back. A message that somehow has none, which a queued
    /// thread always is, leaves the Message-ID instead.
    pub(super) fn copy_mail_id(self: &Rc<Self>, view: &Rc<ConversationView>, message_id: &str) {
        let Some(id) = view.find(|open| copyable_id(open, message_id)) else {
            return;
        };
        view.page.clipboard().set_text(&id);
        self.toast(&fill(&gettext("Copied {id}"), &[("id", &id)]));
    }

    /// What an action on one message of `view` applies to.
    fn message_target(&self, view: &ConversationView, message_id: &str) -> Option<Target> {
        view.find(|open| target_of(open, message_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Standard;
    use mailrs_domain::{Address, MessageMeta};
    use mailrs_gmail::labels as gmail;
    use std::collections::HashMap;

    const ACCOUNT: mailrs_domain::AccountId = 1;

    fn meta(id: &str, labels: &[&str]) -> MessageMeta {
        let mut meta = MessageMeta {
            account_id: ACCOUNT,
            id: id.to_string(),
            thread_id: "t1".to_string(),
            rfc822_msgid: None,
            from: Some(Address {
                name: Some("Ana".to_string()),
                email: format!("{id}@example.com"),
            }),
            to: Vec::new(),
            cc: Vec::new(),
            subject: "Kite plans".to_string(),
            date: 0,
            snippet: String::new(),
            size: 0,
            has_attachments: false,
            held: Default::default(),
            roles: vec![],
            list_unsubscribe: None,
            one_click: false,
        };
        let labels: Vec<String> = labels.iter().map(|l| l.to_string()).collect();
        mailrs_gmail::labels::set_label_ids(&mut meta, &labels);
        meta
    }

    fn open(messages: Vec<MessageMeta>) -> OpenThread {
        OpenThread::new(
            &Target::thread(ACCOUNT, "t1"),
            "Kite plans".to_string(),
            messages,
            HashMap::new(),
            vec!["me@example.com".to_string()],
        )
    }

    fn message() -> Message {
        Message {
            id: "m2".into(),
            unread: false,
            flagged: false,
            answerable: true,
            sender: Some("ana@example.com".into()),
            from: Some("Ana".into()),
            alone: false,
            loose: false,
        }
    }

    fn inbox() -> Mailbox {
        Mailbox::Unified(Standard::Inbox)
    }

    fn folder(folder: Folder) -> Mailbox {
        Mailbox::Folder {
            account_id: None,
            folder,
        }
    }

    fn items(message: &Message, mailbox: &Mailbox) -> Vec<Item> {
        groups(message, mailbox, Offers::EVERYTHING).concat()
    }

    #[test]
    fn a_loose_message_offers_replies_export_and_the_address_only() {
        let loose = Message {
            loose: true,
            ..message()
        };
        assert_eq!(
            items(&loose, &inbox()),
            vec![
                Item::Reply,
                Item::ReplyAll,
                Item::Forward,
                Item::Export,
                Item::CopyAddress
            ]
        );
    }

    #[test]
    fn a_loose_message_opened_with_no_account_offers_no_reply() {
        let loose = Message {
            loose: true,
            answerable: false,
            ..message()
        };
        assert_eq!(
            items(&loose, &inbox()),
            vec![Item::Export, Item::CopyAddress]
        );
    }

    #[test]
    fn an_item_names_the_message_it_was_opened_on_and_not_its_neighbours() {
        let thread = open(vec![
            meta("a", &[gmail::INBOX]),
            meta("b", &[gmail::INBOX]),
            meta("c", &[gmail::INBOX]),
        ]);
        assert_eq!(
            target_of(&thread, "b"),
            Some(Target {
                account_id: ACCOUNT,
                thread_id: "t1".to_string(),
                message_id: Some("b".to_string()),
            })
        );
        assert_eq!(target_of(&thread, "d"), None, "a message that is not there");
    }

    #[test]
    fn a_message_carries_its_own_marks_rather_than_the_threads() {
        let thread = open(vec![
            meta("a", &[gmail::UNREAD, gmail::STARRED]),
            meta("b", &[]),
        ]);
        let unread = message_of(&thread, "a").expect("the first message");
        assert!(unread.unread && unread.flagged && !unread.alone);
        assert_eq!(unread.sender.as_deref(), Some("a@example.com"));
        let read = message_of(&thread, "b").expect("the second message");
        assert!(!read.unread && !read.flagged);
    }

    #[test]
    fn a_thread_of_one_message_says_that_message_is_alone() {
        let thread = open(vec![meta("a", &[gmail::INBOX])]);
        assert!(message_of(&thread, "a").expect("the message").alone);
    }

    #[test]
    fn a_queued_message_has_no_menu_because_gmail_has_never_seen_it() {
        let mut thread = open(vec![meta("a", &[])]);
        thread.queued = Some(crate::open_thread::Unsent {
            line: "Sends in a minute".to_string(),
            stuck: false,
        });
        assert_eq!(message_of(&thread, "a"), None);
    }

    #[test]
    fn the_heading_names_the_sender_of_the_message_the_menu_opened_on() {
        assert!(heading(&message()).contains("Ana"));
        let anonymous = Message {
            from: None,
            ..message()
        };
        assert!(!heading(&anonymous).trim().is_empty());
    }

    #[test]
    fn a_message_in_the_inbox_gets_every_item() {
        assert_eq!(
            items(&message(), &inbox()),
            vec![
                Item::Reply,
                Item::ReplyAll,
                Item::Forward,
                Item::Archive,
                Item::Trash,
                Item::MarkUnread,
                Item::Flag,
                Item::FlagColor,
                Item::Label,
                Item::Export,
                Item::CopyAddress,
                Item::CopyMailId,
            ]
        );
    }

    #[test]
    fn delete_erases_a_message_that_is_already_in_the_trash() {
        assert!(items(&message(), &folder(Folder::Trash)).contains(&Item::DeleteForever));
        assert!(!items(&message(), &folder(Folder::Trash)).contains(&Item::Trash));
        assert!(items(&message(), &folder(Folder::Junk)).contains(&Item::Trash));
    }

    #[test]
    fn a_folder_account_moves_a_message_instead_of_labelling_it() {
        let folders = Offers {
            labels: false,
            ..Offers::EVERYTHING
        };
        let items: Vec<Item> = groups(&message(), &inbox(), folders).concat();
        assert!(items.contains(&Item::MoveToFolder));
        assert!(!items.contains(&Item::Label));
        let gmail: Vec<Item> = groups(&message(), &inbox(), Offers::EVERYTHING).concat();
        assert!(gmail.contains(&Item::Label));
    }

    #[test]
    fn a_tag_account_offers_tags_beside_move_to_folder() {
        let tags = Offers {
            labels: false,
            tags: true,
            ..Offers::EVERYTHING
        };
        let items: Vec<Item> = groups(&message(), &inbox(), tags).concat();
        assert!(items.contains(&Item::MoveToFolder) && items.contains(&Item::Tags));
        let gmail: Vec<Item> = groups(&message(), &inbox(), Offers::EVERYTHING).concat();
        assert!(!gmail.contains(&Item::Tags));
    }

    #[test]
    fn a_trash_that_cannot_erase_offers_no_delete() {
        let trash = Mailbox::Folder {
            account_id: Some(1),
            folder: Folder::Trash,
        };
        assert_eq!(delete_item(&trash, true), Some(Item::DeleteForever));
        assert_eq!(delete_item(&trash, false), None);
    }

    #[test]
    fn a_mailbox_that_lists_something_else_offers_no_delete() {
        for mailbox in [
            Mailbox::Scheduled,
            Mailbox::Outbox,
            Mailbox::Reminders,
            Mailbox::FollowUp,
        ] {
            let items = items(&message(), &mailbox);
            assert!(!items.contains(&Item::Trash), "{mailbox:?}");
            assert!(!items.contains(&Item::DeleteForever), "{mailbox:?}");
            assert!(items.contains(&Item::Archive), "{mailbox:?}");
        }
    }

    #[test]
    fn the_read_and_flag_items_follow_the_message_rather_than_the_thread() {
        let unread = Message {
            unread: true,
            flagged: true,
            ..message()
        };
        let items = items(&unread, &inbox());
        assert!(items.contains(&Item::MarkRead));
        assert!(!items.contains(&Item::MarkUnread));
        assert!(items.contains(&Item::Unflag));
        assert!(!items.contains(&Item::Flag));
    }

    #[test]
    fn a_draft_has_nobody_to_answer() {
        let draft = Message {
            answerable: false,
            ..message()
        };
        let items = items(&draft, &inbox());
        assert!(!items.contains(&Item::Reply));
        assert!(!items.contains(&Item::ReplyAll));
        assert!(!items.contains(&Item::Forward));
        assert!(items.contains(&Item::Archive));
    }

    #[test]
    fn a_message_with_no_sender_offers_no_address_to_copy() {
        let anonymous = Message {
            sender: None,
            from: None,
            ..message()
        };
        assert!(!items(&anonymous, &inbox()).contains(&Item::CopyAddress));
        assert!(items(&anonymous, &inbox()).contains(&Item::Export));
    }

    #[test]
    fn every_item_a_menu_shows_says_what_it_does_and_names_an_action() {
        let states = [
            message(),
            Message {
                unread: true,
                flagged: true,
                ..message()
            },
            Message {
                answerable: false,
                ..message()
            },
        ];
        for message in states {
            for mailbox in [inbox(), folder(Folder::Trash), Mailbox::Reminders] {
                for item in items(&message, &mailbox) {
                    assert!(!item.label().trim().is_empty(), "{item:?}");
                    let names_an_action = item
                        .action()
                        .is_none_or(|action| action.starts_with("win.message-"));
                    assert!(names_an_action, "{item:?}");
                }
            }
        }
    }
    #[test]
    fn copying_a_message_leaves_its_mail_id() {
        let thread = open(vec![meta("INBOX/9/42", &[gmail::INBOX])]);
        let id = copyable_id(&thread, "INBOX/9/42").expect("the mail id");
        assert_eq!(id, "1/INBOX/9/42");
        let back = id
            .parse::<mailrs_mcp::MailId>()
            .expect("the id parses back");
        assert_eq!(back.account_id, ACCOUNT);
        assert_eq!(back.message_id, "INBOX/9/42");
        assert_eq!(copyable_id(&thread, "missing"), None);
    }

    #[test]
    fn copying_a_queued_message_leaves_its_message_id() {
        let mut with_id = meta("queued-7", &[]);
        with_id.rfc822_msgid = Some("<q7@example.com>".to_string());
        let mut thread = open(vec![with_id]);
        thread.queued = Some(crate::open_thread::Unsent {
            line: "Sends in a minute".to_string(),
            stuck: false,
        });
        assert_eq!(
            copyable_id(&thread, "queued-7").as_deref(),
            Some("<q7@example.com>")
        );
        let mut thread = open(vec![meta("queued-8", &[])]);
        thread.queued = Some(crate::open_thread::Unsent {
            line: "Sends in a minute".to_string(),
            stuck: false,
        });
        assert_eq!(copyable_id(&thread, "queued-8"), None);
    }

    #[test]
    fn copying_a_loose_message_leaves_its_message_id() {
        let mut with_id = meta("loose-1", &[]);
        with_id.rfc822_msgid = Some("<kites@example.com>".to_string());
        let mut thread = open(vec![with_id]);
        thread.loose = Some(crate::open_thread::Loose {
            raw: std::sync::Arc::new(Vec::new()),
            account_id: ACCOUNT,
            has_account: true,
            origin: crate::open_thread::Origin::File("kites.eml".into()),
        });
        assert_eq!(
            copyable_id(&thread, "loose-1").as_deref(),
            Some("<kites@example.com>")
        );
    }
}
