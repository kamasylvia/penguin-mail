//! What can go wrong between a tool call and the mail store.

/// A tool call's failure. The server reports every one as words the
/// caller reads: protocol errors hide their message from agents, so even
/// client mistakes come back as failed results.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A mail id that is not `<account>/<message>`.
    #[error("bad mail id {0:?}: use <account>/<message>, as Copy Mail ID writes it")]
    BadId(String),
    /// No account by that email or id.
    #[error("no account {0}")]
    UnknownAccount(String),
    /// A well-formed id the store does not hold.
    #[error("no mail {0}")]
    UnknownMail(String),
    /// A write called without `confirm: true`.
    #[error("pass confirm true to {0}")]
    NeedsConfirmation(&'static str),
    /// A `mail_file` action outside the documented vocabulary.
    #[error("{0}")]
    BadAction(String),
    /// A draft or send request that cannot become a message.
    #[error("{0}")]
    BadMessage(String),
    /// A parameter outside its documented shape, such as a bad cursor.
    #[error("{0}")]
    Invalid(String),
    /// The account needs a new sign-in before the server can reach it.
    #[error("{0}")]
    SignIn(String),
    /// The store refused the read or write.
    #[error("store: {0}")]
    Store(#[from] mailrs_store::StoreError),
    /// A sync call failed: the network, the server, or the account's state.
    #[error("{0}")]
    Sync(#[from] mailrs_sync::SyncError),
    /// An answer that would not serialize.
    #[error("cannot encode the answer: {0}")]
    Encode(String),
}
