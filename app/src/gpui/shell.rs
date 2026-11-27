//! The GPUI shell's read-only mail window. Three panes: mailbox list,
//! message list, and reader. All reads run synchronously off local SQLite,
//! which answers in milliseconds. Background tasks and the change feed join
//! with the first write.

use std::sync::Arc;

use gpui_kit::component::button::*;
use gpui_kit::component::label::Label;
use gpui_kit::*;
use gpui_kit::component::StyledExt;

use mailrs_domain::translate::gettext;
use mailrs_domain::{Account, mail_accounts};
use mailrs_sync::mailbox::Standard;
use mailrs_sync::{Listing, Mailbox, Scope, View, now_millis};

use super::bridge::Bridge;

/// Mail, message list, and reader over one [`Bridge`].
pub struct MailShell {
    bridge: Arc<Bridge>,
    accounts: Vec<Account>,
    scope: Scope,
    mailboxes: Vec<Mailbox>,
    selected_mailbox: usize,
    listing: Listing,
    selected_thread: Option<usize>,
    body_text: String,
    error: Option<String>,
}

impl MailShell {
    /// Preloads accounts, the unified inbox, and its first thread.
    pub fn new(bridge: Arc<Bridge>) -> Self {
        let mut shell = MailShell {
            bridge,
            accounts: Vec::new(),
            scope: Scope::default(),
            mailboxes: Vec::new(),
            selected_mailbox: 0,
            listing: Listing::default(),
            selected_thread: None,
            body_text: String::new(),
            error: None,
        };
        shell.reload_all();
        shell
    }

    fn reload_all(&mut self) {
        self.error = None;
        let accounts = match self.bridge.accounts() {
            Ok(accounts) => accounts,
            Err(err) => {
                self.error = Some(err.to_string());
                return;
            }
        };
        self.scope = Scope::of_mail_accounts(&accounts);
        let mail = mail_accounts(&accounts);
        let mut mailboxes = Vec::with_capacity(mail.len() + 1);
        mailboxes.push(Mailbox::Unified(Standard::Inbox));
        for account in &mail {
            mailboxes.push(Mailbox::Standard {
                account_id: account.id,
                which: Standard::Inbox,
            });
        }
        self.accounts = accounts;
        self.mailboxes = mailboxes;
        self.selected_mailbox = 0;
        self.load_listing();
    }

    fn select_mailbox(&mut self, index: usize) {
        if index >= self.mailboxes.len() || index == self.selected_mailbox {
            return;
        }
        self.selected_mailbox = index;
        self.load_listing();
    }

    fn load_listing(&mut self) {
        let Some(mailbox) = self.mailboxes.get(self.selected_mailbox) else {
            self.listing = Listing::default();
            self.selected_thread = None;
            self.body_text.clear();
            return;
        };
        let view = View {
            now: now_millis(),
            ..View::default()
        };
        match self.bridge.list(mailbox, &self.scope, &view) {
            Ok(listing) => {
                self.listing = listing;
                self.selected_thread = None;
                self.body_text.clear();
                if !self.listing.rows.is_empty() {
                    self.select_thread(0);
                }
            }
            Err(err) => {
                self.error = Some(err.to_string());
            }
        }
    }

    fn select_thread(&mut self, index: usize) {
        let Some(row) = self.listing.rows.get(index) else {
            return;
        };
        match self.bridge.thread_reader(row.account_id, &row.id) {
            Ok(text) => {
                self.selected_thread = Some(index);
                self.body_text = text;
            }
            Err(err) => {
                self.error = Some(err.to_string());
            }
        }
    }
}

impl Render for MailShell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut mailbox_pane = div()
            .v_flex()
            .w(px(220.))
            .p_2()
            .gap_1()
            .child(Label::new(gettext("Mailboxes")).id("mailboxes-heading"));
        for (index, mailbox) in self.mailboxes.iter().enumerate() {
            let selected = index == self.selected_mailbox;
            let label = match mailbox {
                Mailbox::Standard { account_id, .. } => {
                    let email = self
                        .accounts
                        .iter()
                        .find(|a| a.id == *account_id)
                        .map_or("", |a| a.email.as_str());
                    format!("{} ({email})", mailbox.title())
                }
                _ => mailbox.title(),
            };
            let mut button = Button::new(format!("mailbox-{index}")).label(label);
            if selected {
                button = button.primary();
            }
            button = button.on_click(cx.listener(move |this, _, _, cx| {
                this.select_mailbox(index);
                cx.notify();
            }));
            mailbox_pane = mailbox_pane.child(button);
        }

        let mut message_pane = div()
            .v_flex()
            .w(px(340.))
            .p_2()
            .gap_1()
            .child(Label::new(gettext("Messages")).id("messages-heading"));
        if self.listing.rows.is_empty() {
            message_pane = message_pane.child(
                Label::new(self.listing.empty.title.as_str()).id("messages-empty"),
            );
        } else {
            for (index, row) in self.listing.rows.iter().enumerate() {
                let selected = Some(index) == self.selected_thread;
                let mut button = Button::new(format!("thread-{index}"))
                    .label(format!("{}: {}", row.from, row.subject));
                if selected {
                    button = button.primary();
                }
                button = button.on_click(cx.listener(move |this, _, _, cx| {
                    this.select_thread(index);
                    cx.notify();
                }));
                message_pane = message_pane.child(button);
            }
        }

        let mut reader_pane = div()
            .v_flex()
            .flex_1()
            .p_2()
            .gap_1()
            .child(Label::new(gettext("Reader")).id("reader-heading"));
        if let Some(error) = &self.error {
            reader_pane =
                reader_pane.child(Label::new(error.as_str()).id("reader-error"));
        }
        if self.body_text.is_empty() {
            let empty = match self.selected_thread {
                Some(_) => gettext("No Preview"),
                None => gettext("No thread selected"),
            };
            reader_pane = reader_pane.child(Label::new(empty).id("reader-empty"));
        } else {
            reader_pane =
                reader_pane.child(Label::new(self.body_text.as_str()).id("reader-body"));
        }

        div()
            .h_flex()
            .size_full()
            .gap_2()
            .p_2()
            .child(mailbox_pane)
            .child(message_pane)
            .child(reader_pane)
    }
}
