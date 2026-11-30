//! The MCP tools: list, search, read, draft, file, send, and mailboxes.
//! Every tool answers with JSON text. Every failure also answers with
//! words the caller reads: protocol errors hide their message from
//! agents, so mistakes come back as failed results instead.

use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use mailrs_domain::{Account, EpochMillis, MailSet, MessageMeta, Target, ThreadSummary};
use mailrs_store::threads::{self, ThreadFilter};
use mailrs_store::{labels, messages};
use mailrs_sync::mailbox::Standard;
use mailrs_sync::{MailAction, SearchQuery, TriageAction};
use rmcp::{
    ServerHandler,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    schemars::{self, JsonSchema},
    tool, tool_handler, tool_router,
};
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::id::MailId;
use crate::mail::Mail;
use crate::message::{self, Outgoing};

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 200;
/// How much of a body one read carries per side, in characters.
const BODY_CHARS: usize = 64_000;

/// The mail tools over one [`Mail`].
#[derive(Clone)]
pub struct MailServer {
    mail: Arc<Mail>,
}

impl MailServer {
    pub fn new(mail: Arc<Mail>) -> Self {
        MailServer { mail }
    }
}

#[tool_router]
impl MailServer {
    #[tool(
        name = "mail_list",
        description = "List threads in a mailbox, or messages in a thread. Each thread row carries a preview mail id; pass the cursor to read on."
    )]
    async fn mail_list(&self, Parameters(args): Parameters<ListArgs>) -> CallToolResult {
        finished(self.list(args).await)
    }

    #[tool(
        name = "mail_search",
        description = "Search mail by Gmail-syntax text in one account or all of them. Answers message ids newest first; store_only says the servers were not asked."
    )]
    async fn mail_search(&self, Parameters(args): Parameters<SearchArgs>) -> CallToolResult {
        finished(self.search(args).await)
    }

    #[tool(
        name = "mail_read",
        description = "Read one message by mail id: headers, text, and attachments. Leaves the message unread unless mark_read is true."
    )]
    async fn mail_read(&self, Parameters(args): Parameters<ReadArgs>) -> CallToolResult {
        finished(self.read(args).await)
    }

    #[tool(
        name = "mail_draft",
        description = "Save a draft without sending it. Answers the draft's ids."
    )]
    async fn mail_draft(&self, Parameters(args): Parameters<DraftArgs>) -> CallToolResult {
        finished(self.draft(args).await)
    }

    #[tool(
        name = "mail_send",
        description = "Send a message now. Pass confirm true; without it the call refuses."
    )]
    async fn mail_send(&self, Parameters(args): Parameters<SendArgs>) -> CallToolResult {
        finished(self.send(args).await)
    }

    #[tool(
        name = "mail_file",
        description = "File one message by mail id. The action is archive, trash, untrash, junk, notjunk, read, unread, star, unstar, mute, unmute, label:ID, unlabel:ID, or move:MAILBOX. Pass confirm true."
    )]
    async fn mail_file(&self, Parameters(args): Parameters<FileArgs>) -> CallToolResult {
        finished(self.file(args).await)
    }

    #[tool(
        name = "mail_mailboxes",
        description = "List an account's mailboxes and labels with the ids that listing and filing take."
    )]
    async fn mail_mailboxes(&self, Parameters(args): Parameters<MailboxesArgs>) -> CallToolResult {
        finished(self.mailboxes(args).await)
    }
    #[tool(
        name = "mail_confirm",
        description = "Say what mail_file or mail_send is about to do, with the mail's subject and sender, so the agent can ask its person before confirming."
    )]
    async fn mail_confirm(&self, Parameters(args): Parameters<ConfirmArgs>) -> CallToolResult {
        finished(self.confirm(args).await)
    }
}

#[tool_handler]
impl ServerHandler for MailServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("penguin-mail", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Search, list, read, file, draft and send Penguin Mail mail. A mail id looks like \
                 <account>/<message>, as the reader's Copy Mail ID writes it. Writes need confirm true.",
            )
    }
}

impl MailServer {
    async fn list(&self, args: ListArgs) -> Result<String, Error> {
        let limit = limit_of(args.limit);
        let offset = offset_of(args.cursor.as_deref())?;
        if let Some(thread) = args.thread {
            return self
                .thread_window(args.account, &thread, offset, limit)
                .await;
        }
        let set = set_named(args.mailbox.as_deref().unwrap_or("inbox"));
        let db = self.mail.db().clone();
        let rows = match args.account {
            Some(name) => {
                let account = self.mail.account_named(&name).await?;
                let filter = ThreadFilter::account(account.id, set);
                db.read(move |c| threads::list_threads(c, &filter, offset, limit + 1))
                    .await?
            }
            None => {
                let filter = ThreadFilter::unified(set);
                db.read(move |c| threads::list_threads(c, &filter, offset, limit + 1))
                    .await?
            }
        };
        let (rows, next_cursor) = split_probe(rows, offset, limit);
        json(&ThreadList {
            threads: rows.iter().map(ThreadItem::of).collect(),
            next_cursor,
        })
    }

    async fn thread_window(
        &self,
        account: Option<String>,
        thread: &str,
        offset: i64,
        limit: i64,
    ) -> Result<String, Error> {
        let account_id = match account {
            Some(name) => self.mail.account_named(&name).await?.id,
            None => {
                let owned = thread.to_string();
                let db = self.mail.db().clone();
                db.read(move |c| threads::account_of(c, &owned))
                    .await?
                    .ok_or_else(|| Error::UnknownMail(format!("thread {thread}")))?
            }
        };
        let owned = thread.to_string();
        let db = self.mail.db().clone();
        let all = db
            .read(move |c| messages::thread_messages(c, account_id, &owned))
            .await?;
        let start = offset.min(all.len() as i64) as usize;
        let end = (start as i64 + limit + 1).min(all.len() as i64) as usize;
        let (page, next_cursor) = split_probe(all[start..end].to_vec(), offset, limit);
        json(&MessageList {
            messages: page.iter().map(MessageItem::of).collect(),
            next_cursor,
        })
    }

    async fn search(&self, args: SearchArgs) -> Result<String, Error> {
        let limit = limit_of(args.limit) as usize;
        let accounts = match args.account {
            Some(name) => vec![self.mail.account_named(&name).await?],
            None => self.mail.mail_accounts().await?,
        };
        let mut hits: Vec<MessageMeta> = Vec::new();
        let mut store_only = false;
        let mut skipped = Vec::new();
        for account in accounts {
            let sync = match self.mail.sync_for(account.id).await {
                Ok(sync) => sync,
                Err(err) => {
                    skipped.push(Skipped {
                        account: account.email.clone(),
                        reason: err.to_string(),
                    });
                    continue;
                }
            };
            let found = match sync
                .search_listing(&SearchQuery::Native(args.query.clone()), limit)
                .await
            {
                Ok(found) => found,
                Err(err) => {
                    skipped.push(Skipped {
                        account: account.email.clone(),
                        reason: err.to_string(),
                    });
                    continue;
                }
            };
            store_only |= found.store_only;
            let ids: Vec<String> = found.refs.iter().map(|hit| hit.id.clone()).collect();
            let id = account.id;
            let db = self.mail.db().clone();
            let mut metas = db.read(move |c| messages::by_ids(c, id, &ids)).await?;
            hits.append(&mut metas);
        }
        hits.sort_by_key(|hit| std::cmp::Reverse(hit.date));
        hits.truncate(limit);
        json(&SearchOut {
            hits: hits.iter().map(MessageItem::of).collect(),
            store_only,
            skipped,
        })
    }

    async fn read(&self, args: ReadArgs) -> Result<String, Error> {
        let id: MailId = args.id.parse()?;
        let account_id = id.account_id;
        let one = vec![id.message_id.clone()];
        let db = self.mail.db().clone();
        let meta = db
            .read(move |c| messages::by_ids(c, account_id, &one))
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| Error::UnknownMail(id.to_string()))?;
        let sync = self.mail.sync_for(id.account_id).await?;
        let body = sync.body(&id.message_id).await?;
        if args.mark_read.unwrap_or(false) {
            let target = id.target(meta.thread_id.clone());
            self.mail
                .file(&[target], MailAction::Triage(TriageAction::MarkRead))
                .await?;
        }
        json(&ReadOut::of(&id, &meta, &body))
    }

    async fn draft(&self, args: DraftArgs) -> Result<String, Error> {
        let account = self.mail.account_named(&args.account).await?;
        let raw = self.raw(&account, &args)?;
        let sync = self.mail.sync_for(account.id).await?;
        let saved = sync
            .save_draft(raw, args.thread_id.clone(), args.draft_id.clone())
            .await?;
        json(&DraftOut {
            draft_id: saved.draft_id,
            message_id: saved.message_id,
            thread_id: saved.thread_id,
        })
    }

    async fn send(&self, args: SendArgs) -> Result<String, Error> {
        if !args.confirm {
            return Err(Error::NeedsConfirmation("send this message"));
        }
        let account = self.mail.account_named(&args.draft.account).await?;
        let raw = self.raw(&account, &args.draft)?;
        let sync = self.mail.sync_for(account.id).await?;
        let sent = sync
            .send(
                raw,
                args.draft.thread_id.clone(),
                args.draft.draft_id.clone(),
            )
            .await?;
        json(&SendOut { message_id: sent })
    }

    async fn file(&self, args: FileArgs) -> Result<String, Error> {
        if !args.confirm {
            return Err(Error::NeedsConfirmation("file this mail"));
        }
        let id: MailId = args.id.parse()?;
        let thread_id = self.mail.resolve(&id).await?;
        let action = file_action(&args.action)?;
        let outcome = self
            .mail
            .file(&[id.target(thread_id)], MailAction::Triage(action))
            .await?;
        json(&FileOut {
            done: outcome.done.iter().map(target_name).collect(),
            failed: outcome
                .failed
                .iter()
                .map(|failure| FailedItem {
                    id: target_name(&failure.target),
                    reason: failure.error.clone(),
                })
                .collect(),
        })
    }

    async fn mailboxes(&self, args: MailboxesArgs) -> Result<String, Error> {
        let account = self.mail.account_named(&args.account).await?;
        let id = account.id;
        let db = self.mail.db().clone();
        let mailboxes = db.read(move |c| labels::list_labels(c, id)).await?;
        json(&MailboxesOut { mailboxes })
    }

    /// The bytes `args` carries, from the account's address.
    fn raw(&self, account: &Account, args: &DraftArgs) -> Result<Vec<u8>, Error> {
        let outgoing = Outgoing {
            from: account.email.clone(),
            to: args.to.clone(),
            cc: args.cc.clone().unwrap_or_default(),
            bcc: args.bcc.clone().unwrap_or_default(),
            subject: args.subject.clone().unwrap_or_default(),
            text: args.text.clone().unwrap_or_default(),
            in_reply_to: args.in_reply_to.clone(),
            references: args.references.clone(),
        };
        let date = chrono::Local::now().to_rfc2822();
        message::build(&outgoing, &date, &fresh_message_id(&account.email))
    }
    async fn confirm(&self, args: ConfirmArgs) -> Result<String, Error> {
        let id: MailId = args.id.parse()?;
        let account_id = id.account_id;
        let one = vec![id.message_id.clone()];
        let db = self.mail.db().clone();
        let meta = db
            .read(move |c| messages::by_ids(c, account_id, &one))
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| Error::UnknownMail(id.to_string()))?;
        let action = file_action(&args.action)?;
        json(&ConfirmOut {
            doing: action.describe(),
            id: id.to_string(),
            subject: meta.subject.clone(),
            from: meta.from.clone(),
            date: meta.date,
        })
    }
}

/// The mailbox `key` names: a standard key, or a server id as
/// `mail_mailboxes` lists it.
fn set_named(key: &str) -> MailSet {
    Standard::from_key(key)
        .map(Standard::set)
        .unwrap_or_else(|| MailSet::Mailbox(key.to_string()))
}

/// A `mail_file` action: the triage vocabulary, plus a move by mailbox id.
fn file_action(action: &str) -> Result<TriageAction, Error> {
    if let Some(mailbox) = action.strip_prefix("move:") {
        if mailbox.is_empty() {
            return Err(Error::BadAction(
                "`move:` needs a mailbox id after the colon".to_string(),
            ));
        }
        return Ok(TriageAction::MoveTo(mailbox.to_string()));
    }
    TriageAction::from_str(action).map_err(Error::BadAction)
}

/// A target back in mail-id words.
fn target_name(target: &Target) -> String {
    match &target.message_id {
        Some(message) => MailId::new(target.account_id, message).to_string(),
        None => format!("{}/thread:{}", target.account_id, target.thread_id),
    }
}

fn limit_of(limit: Option<u32>) -> i64 {
    limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as i64
}

fn offset_of(cursor: Option<&str>) -> Result<i64, Error> {
    match cursor {
        None => Ok(0),
        Some(cursor) => {
            let at = cursor
                .parse::<i64>()
                .map_err(|_| Error::Invalid(format!("bad cursor {cursor:?}")))?;
            if at < 0 {
                return Err(Error::Invalid(format!("bad cursor {cursor:?}")));
            }
            Ok(at)
        }
    }
}

/// The page a `limit + 1` probe holds, and the cursor to the rest.
fn split_probe<T>(mut rows: Vec<T>, offset: i64, limit: i64) -> (Vec<T>, Option<String>) {
    let next = if rows.len() as i64 > limit {
        rows.pop();
        Some((offset + limit).to_string())
    } else {
        None
    };
    (rows, next)
}

/// The first `BODY_CHARS` characters and whether there were more.
fn snip(text: &str) -> (String, bool) {
    if text.chars().count() <= BODY_CHARS {
        return (text.to_string(), false);
    }
    (text.chars().take(BODY_CHARS).collect(), true)
}

fn json<T: serde::Serialize>(value: &T) -> Result<String, Error> {
    serde_json::to_string(value).map_err(|err| Error::Encode(err.to_string()))
}

fn finished(result: Result<String, Error>) -> CallToolResult {
    match result {
        Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
        Err(err) => CallToolResult::error(vec![ContentBlock::text(err.to_string())]),
    }
}

/// A message id no other call mints: nanoseconds, a counter, and the
/// sender's domain.
static MESSAGE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn fresh_message_id(from: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|past| past.as_nanos())
        .unwrap_or(0);
    let n = MESSAGE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let domain = from.rsplit('@').next().unwrap_or("penguin-mail");
    format!("{nanos}.{n}@{domain}")
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListArgs {
    #[schemars(
        description = "An account email or id. Without one, every account is listed together."
    )]
    pub account: Option<String>,
    #[schemars(
        description = "A standard mailbox key (inbox, flagged, sent, drafts, muted) or a server id from mail_mailboxes. Defaults to inbox."
    )]
    pub mailbox: Option<String>,
    #[schemars(
        description = "A thread id. With one, the call lists the thread's messages instead of threads."
    )]
    pub thread: Option<String>,
    #[schemars(description = "The previous answer's next cursor, to read on.")]
    pub cursor: Option<String>,
    #[schemars(description = "How many rows to return, at most 200. Defaults to 50.")]
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize)]
struct ThreadList {
    threads: Vec<ThreadItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
}

#[derive(Debug, Serialize)]
struct ThreadItem {
    thread_id: String,
    subject: String,
    from: String,
    date: EpochMillis,
    snippet: String,
    message_count: i64,
    unread: bool,
    starred: bool,
    has_attachments: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    preview_id: Option<String>,
}

impl ThreadItem {
    fn of(row: &ThreadSummary) -> Self {
        ThreadItem {
            thread_id: row.id.clone(),
            subject: row.subject.clone(),
            from: row.from.clone(),
            date: row.last_message_at,
            snippet: row.snippet.clone(),
            message_count: row.message_count,
            unread: row.unread,
            starred: row.starred,
            has_attachments: row.has_attachments,
            preview_id: row
                .preview_message_id
                .as_ref()
                .or(row.message_id.as_ref())
                .map(|message| MailId::new(row.account_id, message).to_string()),
        }
    }
}

#[derive(Debug, Serialize)]
struct MessageList {
    messages: Vec<MessageItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
}

#[derive(Debug, Serialize)]
struct MessageItem {
    id: String,
    thread_id: String,
    subject: String,
    from: Option<mailrs_domain::Address>,
    date: EpochMillis,
    snippet: String,
    has_attachments: bool,
}

impl MessageItem {
    fn of(meta: &MessageMeta) -> Self {
        MessageItem {
            id: MailId::new(meta.account_id, &meta.id).to_string(),
            thread_id: meta.thread_id.clone(),
            subject: meta.subject.clone(),
            from: meta.from.clone(),
            date: meta.date,
            snippet: meta.snippet.clone(),
            has_attachments: meta.has_attachments,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchArgs {
    #[schemars(description = "Search text in Gmail's operators, as the search field reads it.")]
    pub query: String,
    #[schemars(
        description = "An account email or id. Without one, every account with mail is searched."
    )]
    pub account: Option<String>,
    #[schemars(description = "How many hits to return, at most 200. Defaults to 50.")]
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize)]
struct SearchOut {
    hits: Vec<MessageItem>,
    store_only: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    skipped: Vec<Skipped>,
}

#[derive(Debug, Serialize)]
struct Skipped {
    account: String,
    reason: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadArgs {
    #[schemars(description = "The mail id, as Copy Mail ID writes it.")]
    pub id: String,
    #[schemars(description = "Mark the message read. Defaults to false: reading leaves no mark.")]
    pub mark_read: Option<bool>,
}

#[derive(Debug, Serialize)]
struct ReadOut {
    id: String,
    thread_id: String,
    from: Option<mailrs_domain::Address>,
    to: Vec<mailrs_domain::Address>,
    cc: Vec<mailrs_domain::Address>,
    subject: String,
    date: EpochMillis,
    #[serde(skip_serializing_if = "Option::is_none")]
    message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    html: Option<String>,
    truncated: bool,
    attachments: Vec<AttachmentItem>,
}

impl ReadOut {
    fn of(id: &MailId, meta: &MessageMeta, body: &mailrs_domain::MessageBody) -> Self {
        let (text, text_cut) = body.text.as_deref().map(snip).unzip();
        let (html, html_cut) = body.html.as_deref().map(snip).unzip();
        ReadOut {
            id: id.to_string(),
            thread_id: meta.thread_id.clone(),
            from: meta.from.clone(),
            to: meta.to.clone(),
            cc: meta.cc.clone(),
            subject: meta.subject.clone(),
            date: meta.date,
            message_id: meta.rfc822_msgid.clone(),
            text,
            html,
            truncated: text_cut.unwrap_or(false) || html_cut.unwrap_or(false),
            attachments: body
                .attachments
                .iter()
                .map(|part| AttachmentItem {
                    part_id: part.part_id.clone(),
                    filename: part.filename.clone(),
                    mime_type: part.mime_type.clone(),
                    size: part.size,
                })
                .collect(),
        }
    }
}

#[derive(Debug, Serialize)]
struct AttachmentItem {
    part_id: String,
    filename: String,
    mime_type: String,
    size: i64,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DraftArgs {
    #[schemars(description = "The sending account's email or id.")]
    pub account: String,
    #[schemars(description = "Recipients as bare addresses.")]
    pub to: Vec<String>,
    #[schemars(description = "Carbon-copy recipients as bare addresses.")]
    pub cc: Option<Vec<String>>,
    #[schemars(description = "Blind-carbon-copy recipients as bare addresses.")]
    pub bcc: Option<Vec<String>>,
    #[schemars(description = "The subject line.")]
    pub subject: Option<String>,
    #[schemars(description = "The message text, without attachments.")]
    pub text: Option<String>,
    #[schemars(description = "The <message id> this answers, for a reply.")]
    pub in_reply_to: Option<String>,
    #[schemars(description = "The References header, for a reply deeper in a thread.")]
    pub references: Option<String>,
    #[schemars(description = "The thread to file the draft under.")]
    pub thread_id: Option<String>,
    #[schemars(description = "A draft id to replace rather than adding another draft.")]
    pub draft_id: Option<String>,
}

#[derive(Debug, Serialize)]
struct DraftOut {
    draft_id: String,
    message_id: String,
    thread_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SendArgs {
    #[serde(flatten)]
    pub draft: DraftArgs,
    #[schemars(description = "Must be true: without it the call refuses to send.")]
    pub confirm: bool,
}

#[derive(Debug, Serialize)]
struct SendOut {
    message_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FileArgs {
    #[schemars(description = "The mail id, as Copy Mail ID writes it.")]
    pub id: String,
    #[schemars(
        description = "One of archive, trash, untrash, junk, notjunk, read, unread, star, unstar, mute, unmute, label:ID, unlabel:ID, move:MAILBOX."
    )]
    pub action: String,
    #[schemars(description = "Must be true: without it the call refuses to file.")]
    pub confirm: bool,
}

#[derive(Debug, Serialize)]
struct FileOut {
    done: Vec<String>,
    failed: Vec<FailedItem>,
}

#[derive(Debug, Serialize)]
struct FailedItem {
    id: String,
    reason: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MailboxesArgs {
    #[schemars(description = "The account's email or id.")]
    pub account: String,
}

#[derive(Debug, Serialize)]
struct MailboxesOut {
    mailboxes: Vec<mailrs_domain::Label>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ConfirmArgs {
    #[schemars(description = "The mail id, as Copy Mail ID writes it.")]
    pub id: String,
    #[schemars(
        description = "One of archive, trash, untrash, junk, notjunk, read, unread, star, unstar, mute, unmute, label:ID, unlabel:ID, move:MAILBOX."
    )]
    pub action: String,
}

#[derive(Debug, Serialize)]
struct ConfirmOut {
    doing: String,
    id: String,
    subject: String,
    from: Option<mailrs_domain::Address>,
    date: EpochMillis,
}

#[cfg(test)]
mod tests {
    use mailrs_domain::{Address, MailboxKind, Memberships, MessageMeta, RemoteMailbox, Role};
    use mailrs_store::messages::{Change, apply};
    use mailrs_store::{Db, accounts, mailboxes};
    use mailrs_sync::config::Config;

    use super::*;

    #[test]
    fn limits_clamp() {
        assert_eq!(limit_of(None), 50);
        assert_eq!(limit_of(Some(0)), 1);
        assert_eq!(limit_of(Some(500)), 200);
        assert_eq!(limit_of(Some(7)), 7);
    }

    #[test]
    fn cursors_parse() {
        assert_eq!(offset_of(None).unwrap(), 0);
        assert_eq!(offset_of(Some("120")).unwrap(), 120);
        assert!(offset_of(Some("next")).is_err());
        assert!(offset_of(Some("-1")).is_err());
    }

    #[test]
    fn probe_splits_the_page() {
        let (page, next) = split_probe(vec![1, 2, 3], 0, 2);
        assert_eq!(page, vec![1, 2]);
        assert_eq!(next, Some("2".to_string()));
        let (page, next) = split_probe(vec![1, 2], 0, 2);
        assert_eq!(page, vec![1, 2]);
        assert_eq!(next, None);
    }

    #[test]
    fn actions_parse() {
        assert_eq!(file_action("archive").unwrap(), TriageAction::Archive);
        assert_eq!(
            file_action("label:INBOX").unwrap(),
            TriageAction::AddLabel("INBOX".to_string())
        );
        assert_eq!(
            file_action("move:Archive").unwrap(),
            TriageAction::MoveTo("Archive".to_string())
        );
        assert!(file_action("burn").is_err());
        assert!(file_action("move:").is_err());
    }

    #[test]
    fn long_bodies_cut_at_a_character() {
        let (cut, truncated) = snip(&"é".repeat(BODY_CHARS + 1));
        assert!(truncated);
        assert_eq!(cut.chars().count(), BODY_CHARS);
        let (kept, truncated) = snip("short");
        assert!(!truncated);
        assert_eq!(kept, "short");
    }

    #[test]
    fn message_ids_differ() {
        let one = fresh_message_id("me@example.com");
        let two = fresh_message_id("me@example.com");
        assert_ne!(one, two);
        assert!(one.ends_with("@example.com"));
    }

    fn meta(account_id: mailrs_domain::AccountId, id: &str, thread: &str) -> MessageMeta {
        MessageMeta {
            account_id,
            id: id.to_string(),
            thread_id: thread.to_string(),
            rfc822_msgid: Some(format!("<{id}@example.com>")),
            from: Some(Address {
                name: None,
                email: "ann@example.com".to_string(),
            }),
            to: vec![],
            cc: vec![],
            subject: format!("Subject {thread}"),
            date: 1_764_000_000_000,
            snippet: "Hello.".to_string(),
            size: 10,
            has_attachments: false,
            held: Memberships {
                mailboxes: vec!["INBOX".to_string()],
                keywords: vec![],
                categories: vec![],
            },
            roles: vec![],
            list_unsubscribe: None,
            one_click: false,
        }
    }

    async fn seeded() -> (tempfile::TempDir, MailServer) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("mailrs.db")).unwrap();
        let account_id = db
            .write(|c| accounts::insert_account(c, "me@example.com", 0))
            .await
            .unwrap();
        db.write(move |c| {
            mailboxes::upsert(
                c,
                account_id,
                &RemoteMailbox {
                    id: "INBOX".to_string(),
                    name: "INBOX".to_string(),
                    kind: MailboxKind::System,
                    role: Some(Role::Inbox),
                    color: None,
                    hidden: false,
                },
            )
        })
        .await
        .unwrap();
        for (id, thread) in [("INBOX/9/1", "thread-1"), ("INBOX/9/2", "thread-2")] {
            let change = Change::Upsert {
                meta: Box::new(meta(account_id, id, thread)),
                generation: 1,
            };
            db.write(move |c| apply(c, account_id, &[change]))
                .await
                .unwrap();
        }
        let server = MailServer::new(Arc::new(Mail::open(db, Config::default())));
        (dir, server)
    }

    fn text_of(result: &CallToolResult) -> String {
        assert_ne!(result.is_error, Some(true));
        let [ContentBlock::Text(text)] = &result.content[..] else {
            panic!("not one text block: {:?}", result.content);
        };
        text.text.clone()
    }

    fn failed(result: &CallToolResult) -> String {
        assert_eq!(result.is_error, Some(true));
        let [ContentBlock::Text(text)] = &result.content[..] else {
            panic!("not one text block: {:?}", result.content);
        };
        text.text.clone()
    }

    #[tokio::test]
    async fn list_shows_both_threads() {
        let (_dir, server) = seeded().await;
        let result = server
            .mail_list(Parameters(ListArgs {
                account: Some("me@example.com".to_string()),
                mailbox: None,
                thread: None,
                cursor: None,
                limit: None,
            }))
            .await;
        let text = text_of(&result);
        assert!(text.contains("thread-1"), "{text}");
        assert!(text.contains("thread-2"), "{text}");
        assert!(text.contains("1/INBOX/9/1"), "{text}");
    }

    #[tokio::test]
    async fn list_pages_one_row_at_a_time() {
        let (_dir, server) = seeded().await;
        let first = server
            .mail_list(Parameters(ListArgs {
                account: Some("me@example.com".to_string()),
                mailbox: None,
                thread: None,
                cursor: None,
                limit: Some(1),
            }))
            .await;
        let text = text_of(&first);
        assert!(text.contains("next_cursor"), "{text}");
        let second = server
            .mail_list(Parameters(ListArgs {
                account: Some("me@example.com".to_string()),
                mailbox: None,
                thread: None,
                cursor: Some("1".to_string()),
                limit: Some(1),
            }))
            .await;
        let more = text_of(&second);
        assert!(!more.contains("next_cursor"), "{more}");
        assert_ne!(text, more);
    }

    #[tokio::test]
    async fn thread_window_lists_its_messages() {
        let (_dir, server) = seeded().await;
        let result = server
            .mail_list(Parameters(ListArgs {
                account: None,
                mailbox: None,
                thread: Some("thread-1".to_string()),
                cursor: None,
                limit: None,
            }))
            .await;
        let text = text_of(&result);
        assert!(text.contains("1/INBOX/9/1"), "{text}");
        assert!(!text.contains("thread-2"), "{text}");
    }

    #[tokio::test]
    async fn unknown_thread_reads_as_no_mail() {
        let (_dir, server) = seeded().await;
        let result = server
            .mail_list(Parameters(ListArgs {
                account: None,
                mailbox: None,
                thread: Some("thread-9".to_string()),
                cursor: None,
                limit: None,
            }))
            .await;
        assert!(failed(&result).contains("no mail"), "{result:?}");
    }

    #[tokio::test]
    async fn read_needs_a_stored_message() {
        let (_dir, server) = seeded().await;
        let result = server
            .mail_read(Parameters(ReadArgs {
                id: "1/INBOX/9/9".to_string(),
                mark_read: None,
            }))
            .await;
        assert!(failed(&result).contains("no mail"), "{result:?}");
    }

    #[tokio::test]
    async fn writes_refuse_without_confirm() {
        let (_dir, server) = seeded().await;
        let file = server
            .mail_file(Parameters(FileArgs {
                id: "1/INBOX/9/1".to_string(),
                action: "archive".to_string(),
                confirm: false,
            }))
            .await;
        assert!(failed(&file).contains("confirm"), "{file:?}");
        let send = server
            .mail_send(Parameters(SendArgs {
                draft: DraftArgs {
                    account: "me@example.com".to_string(),
                    to: vec!["you@example.com".to_string()],
                    cc: None,
                    bcc: None,
                    subject: None,
                    text: None,
                    in_reply_to: None,
                    references: None,
                    thread_id: None,
                    draft_id: None,
                },
                confirm: false,
            }))
            .await;
        assert!(failed(&send).contains("confirm"), "{send:?}");
    }

    #[tokio::test]
    async fn mailboxes_names_the_inbox() {
        let (_dir, server) = seeded().await;
        let result = server
            .mail_mailboxes(Parameters(MailboxesArgs {
                account: "me@example.com".to_string(),
            }))
            .await;
        let text = text_of(&result);
        assert!(text.contains("INBOX"), "{text}");
    }
    #[tokio::test]
    async fn confirm_words_the_action() {
        let (_dir, server) = seeded().await;
        let result = server
            .mail_confirm(Parameters(ConfirmArgs {
                id: "1/INBOX/9/1".to_string(),
                action: "archive".to_string(),
            }))
            .await;
        let text = text_of(&result);
        assert!(text.contains("Archive"), "{text}");
        assert!(text.contains("Subject thread-1"), "{text}");
        assert!(text.contains("ann@example.com"), "{text}");
    }
}
