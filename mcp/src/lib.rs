//! Headless mail for external agents: the library behind the
//! `penguin-mail-mcp` server. [`Mail`] opens the store and connects
//! accounts one at a time, [`MailId`](id::MailId) names one stored message,
//! and [`MailServer`](server::MailServer) serves the tools over MCP.

pub mod error;
pub mod id;
pub mod mail;
pub mod message;
pub mod server;

pub use error::Error;
pub use id::MailId;
pub use mail::Mail;
pub use server::MailServer;
