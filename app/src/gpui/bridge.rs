//! The GPUI shell's bridge to the sync core. It holds the same
//! `Arc<Core>` GTK holds: the store, the running engine, the lists, the
//! actions, and the change feed. Commands are plain async calls the
//! window awaits on GPUI background tasks; no window type crosses either
//! way.

use std::sync::Arc;

use anyhow::Result;
use mailrs_domain::translate::gettext;
use mailrs_domain::{Account, AccountId, ChangeEvent, MessageBody, Target};
use mailrs_store::{accounts, bodies, messages};
use mailrs_sync::{
    History, Listing, Loaded, MailAction, Mailbox, Outcome, Recorded, Scope, Undone, View,
};

use crate::core::{CalendarCopy, Contacts, Core, Events, GmailSettings, RunningEngine, Waiting};

/// The core handles the GPUI shell shares.
pub struct Bridge {
    core: Arc<Core>,
}

impl Bridge {
    /// Opens the store and starts syncing every account, as GTK does. The
    /// demo seeds a throwaway store.
    ///
    /// # Errors
    ///
    /// Returns when the lock is held, the store cannot open or migrate, or
    /// the demo cannot seed.
    pub fn open(demo: bool) -> Result<Self> {
        Ok(Bridge {
            core: Core::open(demo)?,
        })
    }

    /// The core, for windows that need it directly.
    #[allow(dead_code)]
    pub fn core(&self) -> &Arc<Core> {
        &self.core
    }

    /// Mail accounts in the order the store lists them.
    pub async fn accounts(&self) -> Result<Vec<Account>> {
        let core = Arc::clone(&self.core);
        let reader = Arc::clone(&core);
        core.call(async move { reader.db.read(accounts::list_accounts).await })
            .await
    }

    /// The first page of `mailbox`.
    pub async fn list(
        &self,
        mailbox: &Mailbox,
        scope: &Scope,
        view: &View,
    ) -> Result<Listing> {
        let core = Arc::clone(&self.core);
        let lists = core.lists();
        let (mailbox, scope, view) = (mailbox.clone(), scope.clone(), view.clone());
        core.call(async move { lists.list(&mailbox, &scope, &view, Loaded::nothing()).await })
        .await
    }

    /// Runs one mail action over targets, without recording undo, and
    /// answers what changed.
    pub async fn act(&self, targets: &[Target], action: MailAction) -> Result<Outcome> {
        let core = Arc::clone(&self.core);
        let actions = core.actions();
        let (targets, action) = (targets.to_vec(), action);
        core.call(async move { Ok::<_, anyhow::Error>(actions.run(&targets, action, History::Skip).await) })
        .await
    }

    /// Tells sync whether the main window is open, so an account looks at
    /// mailboxes other than its inbox less often while only the tray runs.
    pub fn set_window_open(&self, open: bool) {
        self.core.set_window_open(open);
    }

    /// Reader text for a thread, oldest message first, built from cached
    /// bodies. A message without a cached body shows its snippet.
    pub async fn thread_reader(
        &self,
        account_id: AccountId,
        thread_id: &str,
    ) -> Result<String> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        let thread_id = thread_id.to_string();
        core.call(async move {
            let held = db
                .read(move |c| messages::thread_messages(c, account_id, &thread_id))
                .await?;
            let from_label = gettext("From");
            let subject_label = gettext("Subject");
            let mut text = String::new();
            for msg in &held {
                let message_id = msg.id.clone();
                let body: Option<MessageBody> = db
                    .read(move |c| bodies::peek_body(c, account_id, &message_id))
                    .await?;
                if !text.is_empty() {
                    text.push_str("\n\n---\n\n");
                }
                let from = msg.from.as_ref().map_or("", |a| a.display());
                text.push_str(&from_label);
                text.push_str(": ");
                text.push_str(from);
                text.push('\n');
                text.push_str(&subject_label);
                text.push_str(": ");
                text.push_str(&msg.subject);
                text.push_str("\n\n");
                let body_text =
                    body.and_then(|b| b.text).unwrap_or_else(|| msg.snippet.clone());
                text.push_str(&body_text);
            }
            Ok::<_, anyhow::Error>(text)
        })
        .await
    }

    /// The next change event, for the window's feed listener.
    pub async fn next_event(&self) -> Result<ChangeEvent, async_channel::RecvError> {
        self.core.events.recv().await
    }

    /// The next account whose sync started, for the window's feed listener.
    pub async fn next_started(&self) -> Result<AccountId, async_channel::RecvError> {
        self.core.started.recv().await
    }
}

/// The handles the screens read: undo, mail settings, contacts, invitations,
/// calendars, the outbox, the rules engine, and what PGP offers here. GTK reads
/// them off `Core`; the GPUI screens reach them through the bridge. The shell
/// reads none of them yet, so one allow covers the block rather than one per
/// accessor.
#[allow(dead_code)]
impl Bridge {
    /// Reverses the action on top of the undo stack. `None` when the stack
    /// is empty.
    pub async fn undo(&self) -> Option<Undone> {
        self.core.undo().await
    }

    /// Reverses the one action `recorded` names, wherever it sits on the
    /// undo stack. `None` when it is no longer there.
    pub async fn undo_this(&self, recorded: Recorded) -> Option<Undone> {
        self.core.undo_this(recorded).await
    }

    /// The Gmail settings of every account: automatic replies, rules,
    /// blocked senders, and hidden addresses. Settings changes run through
    /// this handle on [`Core::call`], the same calls the GTK dialogs make.
    pub fn gmail_settings(&self) -> Arc<GmailSettings> {
        self.core.gmail_settings()
    }

    /// The accounts' Google contacts: names, photos, and the rest.
    pub fn contacts(&self) -> Arc<Contacts> {
        self.core.contacts()
    }

    /// The invitations in mail: what one says, and the answer the user
    /// sends back.
    pub fn invitations(&self) -> Arc<Events> {
        self.core.invitations()
    }

    /// The account's calendars and the events on them.
    pub fn calendar(&self) -> Arc<mailrs_sync::Calendar<RunningEngine>> {
        self.core.calendar()
    }

    /// The local copy of every account's calendars, kept fresh on a timer.
    pub fn calendar_copy(&self) -> Arc<CalendarCopy> {
        self.core.calendar_copy()
    }

    /// The messages waiting to go out: Send Later, and whatever could not
    /// be sent when it was written. Sends run through this handle on
    /// [`Core::call`], the same calls the GTK outbox rows make.
    pub fn outbox(&self) -> Arc<Waiting> {
        self.core.outbox()
    }

    /// Whether the account's rules, or some of them, run on this computer.
    pub fn rules_here(&self, account_id: AccountId) -> bool {
        self.core.rules_here(account_id)
    }

    /// Runs the account's local rules over its new Inbox mail.
    pub async fn run_rules(&self, account_id: AccountId) -> Result<mailrs_sync::rules::Ran> {
        self.core.run_rules(account_id).await
    }

    /// Sends rule changes that waited for a ManageSieve server.
    pub async fn send_rule_changes(
        &self,
        account_id: AccountId,
    ) -> Result<mailrs_sync::SentRules> {
        self.core.send_rule_changes(account_id).await
    }

    /// Whether this computer has a gpg to run. Without one the protection
    /// cards offer nothing about OpenPGP.
    pub fn has_gpg(&self) -> bool {
        self.core.has_gpg()
    }

    /// Whether this computer has a gpgsm to run, for the S/MIME half of
    /// the same controls.
    pub fn has_gpgsm(&self) -> bool {
        self.core.has_gpgsm()
    }

    /// Checks every account now instead of at its next tick.
    pub fn poke_all(&self) {
        self.core.poke_all();
    }
}
