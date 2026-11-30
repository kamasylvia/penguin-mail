//! One stored message, named so a person can copy it and an agent can
//! send it back: `{account_id}/{message_id}`. The account id is a plain
//! integer, so the name splits at its first slash whatever the message id
//! holds: a Gmail hex id, an IMAP `mailbox/uidvalidity/uid`, a JMAP or
//! Graph id, or a `pop3/uidl`. The reader's Copy Mail ID writes this same
//! string, byte for byte.

use std::fmt;
use std::str::FromStr;

use mailrs_domain::{AccountId, Target};

use crate::Error;

/// The canonical name of one stored message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailId {
    pub account_id: AccountId,
    pub message_id: String,
}

impl MailId {
    pub fn new(account_id: AccountId, message_id: impl Into<String>) -> Self {
        MailId {
            account_id,
            message_id: message_id.into(),
        }
    }

    /// The target a mail action runs on, in `thread_id`.
    pub fn target(&self, thread_id: String) -> Target {
        Target {
            account_id: self.account_id,
            thread_id,
            message_id: Some(self.message_id.clone()),
        }
    }
}

impl fmt::Display for MailId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.account_id, self.message_id)
    }
}

impl FromStr for MailId {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (account, message) = s
            .split_once('/')
            .ok_or_else(|| Error::BadId(s.to_string()))?;
        let account_id = account
            .parse::<AccountId>()
            .map_err(|_| Error::BadId(s.to_string()))?;
        if message.is_empty() {
            return Err(Error::BadId(s.to_string()));
        }
        Ok(MailId::new(account_id, message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imap_location_round_trips() {
        let id: MailId = "3/INBOX/12345/678".parse().unwrap();
        assert_eq!(id.account_id, 3);
        assert_eq!(id.message_id, "INBOX/12345/678");
        assert_eq!(id.to_string(), "3/INBOX/12345/678");
    }

    #[test]
    fn nested_mailbox_slashes_survive() {
        let id: MailId = "3/Archive/2025/12345/678".parse().unwrap();
        assert_eq!(id.message_id, "Archive/2025/12345/678");
        assert_eq!(id.to_string(), "3/Archive/2025/12345/678");
    }

    #[test]
    fn gmail_hex_round_trips() {
        let id: MailId = "1/18f3ab02c4d5e6f7".parse().unwrap();
        assert_eq!(id.account_id, 1);
        assert_eq!(id.to_string(), "1/18f3ab02c4d5e6f7");
    }

    #[test]
    fn pop3_id_round_trips() {
        let id: MailId = "2/pop3/uidlxyz".parse().unwrap();
        assert_eq!(id.to_string(), "2/pop3/uidlxyz");
    }

    #[test]
    fn bad_shapes_fail() {
        for bad in ["", "no-slash", "/INBOX/1/2", "x/abc", "3/", "3.5/abc"] {
            assert!(bad.parse::<MailId>().is_err(), "{bad:?} parses");
        }
    }
}
