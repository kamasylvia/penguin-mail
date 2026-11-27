//! The GPUI shell's bridge to the sync core. It holds the `Send + Sync`
//! subset GTK's `Core` also shares: the store and the lists over an empty
//! engine. The spike starts no sync and takes no writes, so reads never need
//! more. The engine and the change feed join with the first write.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use mailrs_domain::translate::gettext;
use mailrs_domain::{Account, AccountId, MessageBody};
use mailrs_store::{Db, StoreError, accounts, bodies, messages};
use mailrs_sync::config::{data_dir, migrate_old_dirs, secure_dirs};
use mailrs_sync::lock::{LockError, SyncLock};
use mailrs_sync::{Listing, Loaded, Mailbox, Scope, View, now_millis};

use crate::core::{Lists, RunningEngine, StoreNotUpdated};
use crate::demo::folder::DemoFolder;

/// The core handles the GPUI shell shares. All reads. No engine runs.
pub struct Bridge {
    db: Db,
    lists: Arc<Lists>,
    _demo_folder: Option<DemoFolder>,
    _sync_lock: Option<SyncLock>,
}

impl Bridge {
    /// Opens the store and prepares read-only listing. The demo seeds a
    /// throwaway store. A real store takes the sync lock, as GTK does.
    ///
    /// # Errors
    ///
    /// Returns when the lock is held, the store cannot open or migrate, or
    /// the demo cannot seed.
    pub fn open(demo: bool) -> Result<Self> {
        let demo_folder = demo
            .then(DemoFolder::make)
            .transpose()
            .context("could not make the demo's folder")?;
        let dir: PathBuf = if let Some(folder) = &demo_folder {
            folder.path().to_path_buf()
        } else {
            migrate_old_dirs();
            secure_dirs();
            data_dir()?
        };
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("could not create {}", dir.display()))?;
        let sync_lock = match (!demo).then(|| SyncLock::take(&dir)).transpose() {
            Ok(lock) => lock,
            Err(LockError::Held) => bail!(gettext(
                "Another copy of Penguin Mail, or penguin-mail-cli sync, is syncing your \
                 mail. Stop it, then open Penguin Mail again."
            )),
            Err(err) => return Err(err.into()),
        };
        let db_path = dir.join("mailrs.db");
        let db = match Db::open(&db_path) {
            Ok(db) => db,
            Err(err @ StoreError::Migration { .. }) => {
                tracing::error!(error = %err, "the mail store could not be updated");
                return Err(StoreNotUpdated {
                    message: gettext(
                        "Penguin Mail could not update its mail store, and kept the old one.",
                    ),
                }
                .into());
            }
            Err(err) => return Err(err.into()),
        };
        if demo {
            // The seed fills the store from in-memory fakes. The spike
            // starts no engine and restarts no sync, so the fakes leave with
            // this scope.
            let runtime = runtime()?;
            let _seeded: crate::demo::DemoMail =
                runtime.block_on(crate::demo::seed(&db, now_millis()))?;
        }
        let engine = Arc::new(RunningEngine::default());
        let lists = Arc::new(Lists::new(Arc::clone(&engine), db.clone()));
        Ok(Bridge {
            db,
            lists,
            _demo_folder: demo_folder,
            _sync_lock: sync_lock,
        })
    }

    /// Mail accounts in the order the store lists them.
    ///
    /// # Errors
    ///
    /// Returns when the store read fails.
    pub fn accounts(&self) -> Result<Vec<Account>> {
        let runtime = runtime()?;
        runtime
            .block_on(self.db.read(accounts::list_accounts))
            .map_err(Into::into)
    }

    /// The first page of `mailbox`.
    ///
    /// # Errors
    ///
    /// Returns when the listing read fails.
    pub fn list(&self, mailbox: &Mailbox, scope: &Scope, view: &View) -> Result<Listing> {
        let runtime = runtime()?;
        runtime
            .block_on(self.lists.list(mailbox, scope, view, Loaded::nothing()))
            .map_err(Into::into)
    }

    /// Reader text for a thread, oldest message first, built from cached
    /// bodies. A message without a cached body shows its snippet.
    ///
    /// # Errors
    ///
    /// Returns when the store read fails.
    pub fn thread_reader(&self, account_id: AccountId, thread_id: &str) -> Result<String> {
        let thread_id = thread_id.to_string();
        let runtime = runtime()?;
        runtime
            .block_on(async {
                let held = self
                    .db
                    .read(move |c| messages::thread_messages(c, account_id, &thread_id))
                    .await?;
                let from_label = gettext("From");
                let subject_label = gettext("Subject");
                let mut text = String::new();
                for msg in &held {
                    let message_id = msg.id.clone();
                    let body: Option<MessageBody> = self
                        .db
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
                Ok::<_, StoreError>(text)
            })
            .map_err(Into::into)
    }
}

// A short-lived runtime for one command. The spike makes few local reads and
// runs no engine or feed, so sharing one runtime buys nothing. A long-lived
// runtime joins with the first write.
fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("could not start the async runtime")
}
