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
use mailrs_sync::{History, Listing, Loaded, MailAction, Mailbox, Outcome, Scope, View};

use crate::core::Core;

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
