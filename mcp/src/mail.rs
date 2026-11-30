//! The store and one sync handle per account, connected when a tool
//! first needs it. Like the command line's one-off commands, the server
//! never runs the sync engine: reads go to the store first and fetch past
//! it on demand, and writes go through [`MailActions`](mailrs_sync::MailActions)
//! without touching the undo stack.

use std::collections::HashMap;
use std::sync::Arc;

use mailrs_domain::{Account, AccountId, Provider, Target};
use mailrs_store::{Db, accounts, messages};
use mailrs_sync::config::Config;
use mailrs_sync::passwords::Secrets;
use mailrs_sync::{
    AccountSync, Accounts, BackendError, Clients, Connected, Connector, History, Lacks, MailAction,
    MailActions, OneClick, Outcome,
};
use tokio::sync::Mutex;

use crate::error::Error;
use crate::id::MailId;

/// The mail store with lazily connected accounts.
pub struct Mail {
    db: Db,
    config: Config,
    syncs: Mutex<HashMap<AccountId, Arc<AccountSync>>>,
}

impl Mail {
    pub fn open(db: Db, config: Config) -> Self {
        Mail {
            db,
            config,
            syncs: Mutex::new(HashMap::new()),
        }
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    /// The account `name` picks: a numeric id or an email address.
    pub async fn account_named(&self, name: &str) -> Result<Account, Error> {
        if let Ok(id) = name.parse::<AccountId>() {
            return self.account(id).await;
        }
        let owned = name.to_string();
        self.db
            .read(move |c| accounts::account_by_email(c, &owned))
            .await?
            .ok_or_else(|| Error::UnknownAccount(name.to_string()))
    }

    /// The account with this id.
    pub async fn account(&self, id: AccountId) -> Result<Account, Error> {
        self.db
            .read(move |c| accounts::account(c, id))
            .await?
            .ok_or_else(|| Error::UnknownAccount(id.to_string()))
    }

    /// Every account that holds mail.
    pub async fn mail_accounts(&self) -> Result<Vec<Account>, Error> {
        Ok(mailrs_domain::mail_accounts(
            &self.db.read(accounts::list_accounts).await?,
        ))
    }

    /// The thread `id` lives in, or [`Error::UnknownMail`] when the store
    /// holds no such message.
    pub async fn resolve(&self, id: &MailId) -> Result<String, Error> {
        let account_id = id.account_id;
        let message_id = id.message_id.clone();
        self.db
            .read(move |c| messages::thread_id_of(c, account_id, &message_id))
            .await?
            .ok_or_else(|| Error::UnknownMail(id.to_string()))
    }

    /// The account's sync handle, connecting on first use and keeping the
    /// connection for later calls.
    pub async fn sync_for(&self, account_id: AccountId) -> Result<Arc<AccountSync>, Error> {
        if let Some(hit) = self.syncs.lock().await.get(&account_id).cloned() {
            return Ok(hit);
        }
        let account = self.account(account_id).await?;
        let services = connect(&self.connector(), &account).await?;
        let engine = self.config.engine_config();
        let (events, _) = async_channel::unbounded();
        let sync = Arc::new(
            AccountSync::new(account.id, services, self.db.clone(), events)
                .with_limits(engine.window_days, engine.body_cache_bytes),
        );
        self.syncs
            .lock()
            .await
            .insert(account_id, Arc::clone(&sync));
        Ok(sync)
    }

    /// Runs `action` on `targets` without recording undo, carrying on past
    /// failures the way a search-times action does.
    pub async fn file(&self, targets: &[Target], action: MailAction) -> Result<Outcome, Error> {
        let mut syncs = HashMap::new();
        for target in targets {
            if let std::collections::hash_map::Entry::Vacant(slot) = syncs.entry(target.account_id)
            {
                slot.insert(self.sync_for(target.account_id).await?);
            }
        }
        let actions = MailActions::new(Arc::new(Ready { syncs }), self.db.clone(), OneClick::Web);
        Ok(actions.run(targets, action, History::Skip).await)
    }

    fn connector(&self) -> Connector {
        Connector {
            db: self.db.clone(),
            config: self.config.clone(),
            clients: Clients::built_in(),
            secrets: Secrets::keyring(),
            goa: mailrs_sync::goa::session(),
        }
    }
}

/// The accounts a call connected, for [`MailActions`].
struct Ready {
    syncs: HashMap<AccountId, Arc<AccountSync>>,
}

impl Accounts for Ready {
    fn account(&self, account_id: AccountId) -> Option<Arc<AccountSync>> {
        self.syncs.get(&account_id).cloned()
    }
}

/// The account's services, or what the person can do about an account
/// that needs a new sign-in.
async fn connect(
    connector: &Connector,
    account: &Account,
) -> Result<mailrs_sync::AccountServices, Error> {
    let email = &account.email;
    let connected = connector.connect(account).await?;
    match connected {
        Connected::Ready(services) => Ok(services),
        Connected::NeedsSignIn(lacks) => Err(Error::SignIn(match (account.provider, lacks) {
            (Provider::Gmail, Lacks::Client) => {
                format!("{email} needs to sign in again: run `penguin-mail-cli account add`")
            }
            (Provider::Gmail, Lacks::Secret) => format!("{email}: {}", BackendError::NeedsReauth),
            (Provider::Microsoft, Lacks::Client) => {
                format!(
                    "{email}: this build has no Microsoft client, so it cannot sync this account"
                )
            }
            _ => format!("{email}: needs to sign in again in Penguin Mail"),
        })),
    }
}

#[cfg(test)]
mod tests {
    use mailrs_domain::{Address, Memberships, MessageMeta};
    use mailrs_store::messages::{Change, apply};

    use super::*;

    fn meta(account_id: AccountId, id: &str, thread: &str) -> MessageMeta {
        MessageMeta {
            account_id,
            id: id.to_string(),
            thread_id: thread.to_string(),
            rfc822_msgid: Some("<m1@example.com>".to_string()),
            from: Some(Address {
                name: None,
                email: "ann@example.com".to_string(),
            }),
            to: vec![],
            cc: vec![],
            subject: "Hi".to_string(),
            date: 1_764_000_000_000,
            snippet: "Hello.".to_string(),
            size: 10,
            has_attachments: false,
            held: Memberships::default(),
            roles: vec![],
            list_unsubscribe: None,
            one_click: false,
        }
    }

    async fn stored() -> (tempfile::TempDir, Mail, MailId) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("mailrs.db")).unwrap();
        let account_id = db
            .write(|c| accounts::insert_account(c, "me@example.com", 1_764_000_000_000))
            .await
            .unwrap();
        let id = MailId::new(account_id, "INBOX/9/42");
        let change = Change::Upsert {
            meta: Box::new(meta(account_id, "INBOX/9/42", "thread-1")),
            generation: 1,
        };
        db.write(move |c| apply(c, account_id, &[change]))
            .await
            .unwrap();
        let mail = Mail::open(db, Config::default());
        (dir, mail, id)
    }

    #[tokio::test]
    async fn resolve_finds_the_thread() {
        let (_dir, mail, id) = stored().await;
        assert_eq!(mail.resolve(&id).await.unwrap(), "thread-1");
        assert_eq!(
            id.target("thread-1".to_string()).message_id,
            Some(id.message_id.clone())
        );
    }

    #[tokio::test]
    async fn resolve_misses_unknown_mail() {
        let (_dir, mail, _) = stored().await;
        let missing = MailId::new(1, "INBOX/9/43");
        assert!(matches!(
            mail.resolve(&missing).await,
            Err(Error::UnknownMail(_))
        ));
    }

    #[tokio::test]
    async fn account_answers_to_email_and_id() {
        let (_dir, mail, id) = stored().await;
        assert_eq!(
            mail.account_named("me@example.com").await.unwrap().id,
            id.account_id
        );
        assert_eq!(
            mail.account_named(&id.account_id.to_string())
                .await
                .unwrap()
                .email,
            "me@example.com"
        );
        assert!(matches!(
            mail.account_named("nobody@example.com").await,
            Err(Error::UnknownAccount(_))
        ));
    }
}
