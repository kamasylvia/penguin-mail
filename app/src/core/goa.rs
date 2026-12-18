//! What `Core` knows about the desktop's Online Accounts: the list it
//! last read, and linking an account to it.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};

use anyhow::{Result, anyhow, bail};
use mailrs_domain::Account;
use mailrs_domain::translate::gettext;
use mailrs_sync::goa::{self, GoaAccount, GoaError};
#[cfg(test)]
use mailrs_sync::goa::GoaChange;
use mailrs_sync::now_millis;
use mailrs_sync::sign_in::goa_link;

use super::{Core, Reach, start_again};


/// What the app last read from Online Accounts.
#[derive(Default)]
pub(super) struct GoaState {
    /// The last list, or why there was none.
    list: Mutex<Option<Result<Vec<GoaAccount>, GoaError>>>,
    /// Reads that failed in a row.
    failures: AtomicU32,
}

impl GoaState {
    fn keep(&self, list: &Result<Vec<GoaAccount>, GoaError>) {
        match list {
            Ok(_) => self.failures.store(0, Ordering::SeqCst),
            Err(_) => {
                self.failures.fetch_add(1, Ordering::SeqCst);
            }
        }
        let copy = match list {
            Ok(list) => Ok(list.clone()),
            Err(GoaError::Unreachable(text)) => Err(GoaError::Unreachable(text.clone())),
            Err(other) => Err(GoaError::Other(other.to_string())),
        };
        *self.list.lock().unwrap_or_else(PoisonError::into_inner) = Some(copy);
    }

}


impl Core {
    /// The Google accounts Online Accounts holds, read now. Answers
    /// `Unreachable` after the daemon fails to answer in time.
    pub async fn goa_accounts(&self) -> Result<Vec<GoaAccount>, GoaError> {
        let (goa, state) = (self.goa.clone(), self.goa_state.clone());
        let read = self
            .runtime
            .spawn(async move {
                let list = goa.google_accounts().await;
                state.keep(&list);
                list
            })
            .await;
        read.unwrap_or_else(|err| Err(GoaError::Other(err.to_string())))
    }

    /// Whether the list last read holds `email`; `None` when it could not
    /// be read or has not been yet.
    pub fn goa_holds(&self, email: &str) -> Option<bool> {
        let list = self
            .goa_state
            .list
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match list.as_ref()? {
            Ok(list) => Some(goa::find(list, None, email).is_some()),
            Err(_) => None,
        }
    }

    /// Links `goa_account` to Penguin Mail: a new address becomes an
    /// account and starts. An address already held is refused.
    pub async fn link_goa(&self, goa_account: GoaAccount) -> Result<Account> {
        if self.demo {
            bail!(gettext("The demo cannot sign in through Online Accounts."));
        }
        let connector = self.connector();
        let (reach, engine, db) = (
            Reach {
                connector: self.connector(),
                demo: self.demo_mail.clone(),
            },
            self.engine
                .current()
                .ok_or_else(|| anyhow!("sync is not running"))?,
            self.db.clone(),
        );
        let account = self
            .call(async move {
                let account = goa_link::link(&connector, &goa_account, now_millis()).await?;
                if let Err(err) = start_again(&reach, &engine, &db, &account, false).await {
                    tracing::warn!(account = account.id, error = %err, "could not start the linked account");
                }
                Ok::<_, anyhow::Error>(account)
            })
            .await?;
        self.finish_google_setup();
        Ok(account)
    }

}


#[cfg(test)]
/// Whether `change` should restart `account`, linked to `saved`. A change
/// to a property the mail does not depend on, such as a token refresh,
/// does not.
fn concerns(
    change: &GoaChange,
    before: Option<&[GoaAccount]>,
    account: &Account,
    saved: Option<&str>,
) -> bool {
    match change {
        GoaChange::Added(a) => goa::find(std::slice::from_ref(a), saved, &account.email).is_some(),
        GoaChange::Changed(a) => {
            goa::find(std::slice::from_ref(a), saved, &account.email).is_some()
                && !before
                    .and_then(|list| list.iter().find(|old| old.id == a.id))
                    .is_some_and(|old| same_for_mail(old, a))
        }
        GoaChange::Removed { id } => saved == Some(id.as_str()),
    }
}

#[cfg(test)]
/// Whether `old` and `new` read mail the same way.
fn same_for_mail(old: &GoaAccount, new: &GoaAccount) -> bool {
    old.identity == new.identity
        && old.mail_disabled == new.mail_disabled
        && old.attention_needed == new.attention_needed
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailrs_domain::{AccountState, Provider};

    fn dana() -> (Account, Option<String>) {
        let account = Account {
            id: 4,
            email: "dana@example.com".into(),
            state: AccountState::Ok,
            provider: Provider::Gmail,
            provider_name: None,
        };
        (account, Some("account_1_0".into()))
    }

    fn asking(attention: bool) -> Vec<GoaAccount> {
        vec![GoaAccount {
            id: "account_1_0".into(),
            identity: "dana@example.com".into(),
            presentation: "dana@example.com".into(),
            mail_disabled: false,
            attention_needed: attention,
        }]
    }

    #[test]
    fn a_token_refresh_restarts_nothing_and_a_mail_switch_does() {
        let (account, saved) = dana();
        let before = asking(false);
        let same = GoaChange::Changed(before[0].clone());
        assert!(!concerns(&same, Some(&before), &account, saved.as_deref()));
        let off = GoaChange::Changed(GoaAccount {
            mail_disabled: true,
            ..before[0].clone()
        });
        assert!(concerns(&off, Some(&before), &account, saved.as_deref()));
        assert!(concerns(&same, None, &account, saved.as_deref()));
    }

    #[test]
    fn failures_count_in_a_row_and_a_good_read_resets_them() {
        let state = GoaState::default();
        let down = || Err(GoaError::Unreachable("x".into()));
        state.keep(&down());
        state.keep(&down());
        assert_eq!(state.failures.load(Ordering::SeqCst), 2);
        state.keep(&Ok(asking(false)));
        assert_eq!(state.failures.load(Ordering::SeqCst), 0);
    }
}
