//! The GPUI shell's bridge to the sync core. It holds the same
//! `Arc<Core>` GTK holds: the store, the running engine, the lists, the
//! actions, and the change feed. Commands are plain async calls the
//! window awaits on GPUI background tasks; no window type crosses either
//! way.

use std::sync::Arc;

use anyhow::Result;
use mailrs_domain::{Account, AccountId, ChangeEvent, Label, MessageBody, Role, Target};
use mailrs_pgp::gnupg::Import;
use mailrs_smime::SmimeError;
use mailrs_store::{accounts, bodies, labels, messages};
use mailrs_sync::{
    Changed, Counts, History, Leave, Listing, Loaded, MailAction, Mailbox, Offers, Outcome, Recorded,
    Reopened, Scope, Stop, Undone, Unsubscribe, View,
};

use mailrs_domain::translate::{fill, gettext, with_reason};

use crate::core::{CalendarCopy, Contacts, Core, Events, GmailSettings, RunningEngine, Waiting};
use crate::ui::key_import::{Failure, Kind};

/// Hands a URL to the system's browser.
fn open_in_browser(url: &str) {
    let url = url.to_string();
    std::thread::spawn(move || {
        #[cfg(target_os = "macos")]
        let _ = std::process::Command::new("open").arg(&url).status();
        #[cfg(target_os = "linux")]
        let _ = std::process::Command::new("xdg-open").arg(&url).status();
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let _ = url;
    });
}

/// The core handles the GPUI shell shares.
pub struct Bridge {
    core: Arc<Core>,
}

/// One message's cached body for the reader.
#[derive(Debug, Clone, Default)]
pub struct ReaderBody {
    pub from: String,
    pub subject: String,
    pub html: Option<String>,
    /// Plain text, or the snippet when no body is cached.
    pub text: String,
    /// The store id, for per-message actions and Copy Mail ID.
    pub id: String,
    pub unread: bool,
    pub flagged: bool,
    /// The sender's address, for Copy Address. `None` when the message
    /// names no sender.
    pub sender: Option<String>,
    /// A draft, which nobody has received yet, so nothing answers it.
    pub draft: bool,
    /// The address the message asks a read receipt at, when it asks its
    /// own sender: GTK's rule for offering one, so a request naming
    /// anyone else offers nothing. `None` for a message that asks for
    /// nothing. Only the macOS reader draws the card, so the Linux
    /// build reads it in tests alone.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub receipt: Option<String>,
    /// The way off the sender's list, when the message offers one: a
    /// `List-Unsubscribe` header, or a link in the body that reads as
    /// leaving.
    pub unsubscribe: Option<Unsubscribe>,
    /// Who the message went to, for the address a request mail goes from.
    pub to: Vec<String>,
    pub cc: Vec<String>,
    /// What the engines made of the message, for the card above
    /// it. `None` for a message no engine has anything to say about.
    pub protection: Option<crate::protection::Mark>,
    /// The invitation the message carries, opened the way the thread run
    /// opens one. `None` for a message with no `text/calendar` part.
    pub invitation: Option<mailrs_sync::invitations::Opened>,
    /// The message's own `text/calendar` part, kept for handing an
    /// invitation to the desktop's calendar app when the account has no
    /// calendar of its own to add it to.
    pub calendar: Option<String>,
    /// The rows the attachment strip lists: every file but the pictures
    /// the body draws itself, which GTK leaves out too. Save All reads
    /// this list, so it saves exactly the rows on screen.
    pub strip: Vec<StripRow>,
    /// The pictures the message's own body draws by `cid:`, which the
    /// reader's page serves. Only the macOS reader has a web view, so the
    /// field exists where one does.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub drawn: Vec<mailrs_domain::Attachment>,
    /// When the message arrived, in the reader's date words. Empty when
    /// the store holds no date.
    pub date: String,
    /// When the message arrived, for the header's short time.
    pub at: mailrs_domain::EpochMillis,
    /// What the headers say about how the message came: delivery
    /// addresses, the sending and signing domains, and whether it
    /// crossed the network in the clear.
    pub provenance: mailrs_domain::Provenance,
}

/// One row of the attachment strip: the file, and where it sits in the
/// message's own attachment list. The place matters for a message an
/// engine opened: its bytes sit at that index, and the message names no
/// Gmail id to fetch one by, since Gmail's ids point at the ciphertext.
#[derive(Debug, Clone)]
pub struct StripRow {
    pub index: usize,
    pub file: mailrs_domain::Attachment,
}

/// What the calendar on this computer says about one invitation. The
/// shell reads it once the message carrying the invitation is on screen,
/// and draws the strip's hours, series line and calendar gate from it.
#[derive(Debug, Clone, Default)]
pub struct InvitationLook {
    /// Where the event sits in the local copy, for Show in Calendar.
    pub on_calendar: Option<mailrs_sync::Spot>,
    /// How the series runs, for an invitation to one of its occurrences.
    pub series: Option<String>,
    /// The hours around the event, with what else is on then.
    pub strip: Option<crate::open_thread::strip::Strip>,
    /// What else is on while the event runs, when no strip can say it.
    pub busy: Vec<String>,
    /// The calendars a file's events can go on.
    pub targets: Vec<crate::open_thread::AddTo>,
    /// Whether the card offers the calendar permission instead of a way
    /// in, because the account has a calendar and withheld it.
    pub pending: bool,
}

/// The hours around one invitation's event, from the calendar's copy on
/// this computer, the way GTK's thread run builds them for its card.
/// `None` for an event with no clock hour, an all-day event, and an
/// account whose copy was never read.
async fn strip_around(
    db: &mailrs_store::Db,
    account_id: AccountId,
    invitation: &mailrs_domain::invitation::Invitation,
    at: Option<mailrs_domain::EpochMillis>,
) -> Option<crate::open_thread::strip::Strip> {
    use crate::open_thread::strip;
    use mailrs_domain::invitation::When;
    let Some(When::At { starts_at, ends_at }) = invitation.when else {
        return None;
    };
    // An invitation with no end runs an hour, as the clash line assumes.
    // A series keeps its length on the occurrence the calendar found.
    let length = ends_at.unwrap_or(starts_at + 3_600_000) - starts_at;
    let start = at.unwrap_or(starts_at);
    let end = start + length;
    let span = strip::window(start, &chrono::Local)?;
    let read = (span.0.min(start), span.1.max(end));
    let found = db
        .read(move |c| {
            if !mailrs_store::calendar::synced(c, account_id)? {
                return Ok(None);
            }
            let around = mailrs_store::calendar::occurrences(
                c,
                &[account_id],
                read.0,
                read.1,
                mailrs_store::calendar::CalendarScope::Owned,
            )?;
            let colours: std::collections::HashMap<String, String> =
                mailrs_store::calendar::calendars(c, account_id)?
                    .into_iter()
                    .map(|calendar| (calendar.id, calendar.color))
                    .collect();
            Ok(Some((around, colours)))
        })
        .await
        .ok()??;
    let asked = strip::Asked {
        uid: &invitation.uid,
        start,
        end,
    };
    Some(strip::build(&asked, span, &found.0, &found.1, &chrono::Local))
}

/// What an engine cut out of a message, as the reader and a reply to it
/// need it: the body that was inside, the bytes of the files it names in
/// that same order, and whether the message arrived encrypted. Gmail holds
/// only the ciphertext, so these bytes live no longer than the reader.
#[derive(Debug, Clone)]
pub struct OpenedBody {
    pub body: MessageBody,
    pub files: Vec<Vec<u8>>,
    pub sealed: bool,
}

impl OpenedBody {
    /// The bytes of the file at `index`, when the message carries one
    /// there.
    pub fn bytes(&self, index: usize) -> Option<&[u8]> {
        self.files.get(index).map(Vec::as_slice)
    }
}

/// The part of the reader's view that a body decides: the words, the files
/// it carries, and the pictures it draws. What arrived in the clear and
/// what an engine opened go through the same rules, the way GTK draws both
/// from one `MessageBody`.
struct BodyView {
    html: Option<String>,
    text: String,
    unsubscribe: Option<Unsubscribe>,
    strip: Vec<StripRow>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    drawn: Vec<mailrs_domain::Attachment>,
    provenance: mailrs_domain::Provenance,
}

/// The reader's view of `body`, which `snippet` stands in for when the
/// store holds no words.
fn body_view(body: Option<&MessageBody>, snippet: &str) -> BodyView {
    BodyView {
        html: body.and_then(|body| body.html.clone()),
        text: body
            .and_then(|body| body.text.clone())
            .unwrap_or_else(|| snippet.to_string()),
        unsubscribe: body.and_then(|body| {
            mailrs_sync::unsubscribe::choose_with_body(
                body.list_unsubscribe.as_deref(),
                body.one_click_unsubscribe,
                body.html.as_deref(),
            )
        }),
        strip: body.map_or_else(Vec::new, strip_rows),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        drawn: body.map_or_else(Vec::new, drawn_rows),
        provenance: body
            .map(|body| body.provenance.clone())
            .unwrap_or_default(),
    }
}

impl ReaderBody {
    /// Draws what the engine opened in place of what arrived: the words and
    /// the files that were inside. The header and the card stay as the
    /// store read them.
    pub fn show_opened(&mut self, opened: &OpenedBody) {
        let view = body_view(Some(&opened.body), "");
        self.html = view.html;
        // The plain words, for the find bar and for a body with no HTML.
        self.text = crate::compose::body_text(&opened.body);
        self.unsubscribe = view.unsubscribe;
        self.strip = view.strip;
        if self.calendar.is_none() {
            self.calendar = opened.body.calendar.clone();
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            self.drawn = view.drawn;
        }
        self.provenance = view.provenance;
    }
}

/// What a reply or a forward starts from, before the composer adds its own
/// defaults: the words the message carries, the HTML and files a forward
/// carries, and whether the message arrived encrypted.
struct ReplySource {
    text: String,
    html: Option<String>,
    /// A forward's files with the bytes to send, when an engine opened the
    /// message and they came out with it. Empty otherwise, where they are
    /// fetched through the account.
    held: Vec<(mailrs_domain::Attachment, Vec<u8>)>,
    sealed: bool,
}

/// Reads what an answer to a message starts from, the way GTK's open
/// thread does: the body an engine opened, when there is one, and what the
/// store holds otherwise. `snippet` stands in when the store has no words.
fn answering(
    kind: crate::compose::ReplyKind,
    body: Option<&MessageBody>,
    opened: Option<&OpenedBody>,
    snippet: &str,
) -> ReplySource {
    let Some(opened) = opened else {
        return ReplySource {
            text: body
                .and_then(|body| body.text.clone())
                .unwrap_or_else(|| snippet.to_string()),
            html: body.and_then(|body| body.html.clone()),
            held: Vec::new(),
            sealed: false,
        };
    };
    ReplySource {
        text: crate::compose::body_text(&opened.body),
        // Only a forward has a place for the words as they looked, and only
        // its files travel with it.
        html: matches!(kind, crate::compose::ReplyKind::Forward)
            .then(|| opened.body.html.clone())
            .flatten(),
        held: match kind {
            crate::compose::ReplyKind::Forward => opened
                .body
                .attachments
                .iter()
                .cloned()
                .zip(opened.files.iter().cloned())
                .collect(),
            _ => Vec::new(),
        },
        sealed: opened.sealed,
    }
}

/// The rows the attachment strip lists: every file but the pictures the
/// message's own body draws, which GTK leaves out too, each with its place
/// in the message's attachment list. The test is
/// [`crate::render::shown_in_body`], so the GPUI strip and the GTK strip
/// agree on which files the body already shows.
fn strip_rows(body: &MessageBody) -> Vec<StripRow> {
    body.attachments
        .iter()
        .enumerate()
        .filter(|(_, attachment)| !crate::render::shown_in_body(attachment, body))
        .map(|(index, file)| StripRow {
            index,
            file: file.clone(),
        })
        .collect()
}

/// The pictures the message's own body draws, which the page serves by
/// `cid:` and the strip leaves out.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn drawn_rows(body: &MessageBody) -> Vec<mailrs_domain::Attachment> {
    body.attachments
        .iter()
        .filter(|attachment| crate::render::shown_in_body(attachment, body))
        .cloned()
        .collect()
}

/// What became of a draft handed to [`Bridge::send_draft`]: out, or
/// waiting in the Outbox under a row [`Bridge::wait_for_sent`] retries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    Sent,
    Waiting(i64),
}
/// What one event reminder check reads, in one trip through the store:
/// the occurrences of the shown calendars around `now`, those calendars
/// by account and id, and the reminders already put up. The shell's
/// check and the GTK window's read it the same way.
pub struct EventReminders {
    pub occurrences: Vec<mailrs_domain::calendar::Occurrence>,
    pub calendars:
        std::collections::HashMap<(AccountId, String), mailrs_domain::calendar::Calendar>,
    pub log: std::collections::HashMap<
        mailrs_store::event_reminders::Key,
        mailrs_store::event_reminders::Logged,
    >,
}

/// Where a new account's first download stands, and the mail each folder
/// holds yet, for the Account Added page.
pub struct AddedProgress {
    pub inbox: usize,
    pub sent: usize,
    pub archive: usize,
    pub remove: mailrs_domain::RemoveSetting,
    pub backfill_done: bool,
    pub pop3_first_check_done: bool,
}

/// What an account signing in again kept from before, read for its
/// prefilled password page: an IMAP or POP3 server pair, or a JMAP session.
pub enum SavedSignIn {
    Mail {
        proposal: crate::add_account::Proposal,
        smtp_password: String,
    },
    Jmap {
        proposal: crate::add_account::JmapProposal,
        asks_dav_password: bool,
        browser: bool,
    },
}

/// What the store keeps about one mail account's servers for Sign In Again.
enum SavedAgain {
    Mail(crate::add_account::Kept),
    Jmap(
        mailrs_store::jmap::JmapSaved,
        Vec<mailrs_store::services::ServiceKind>,
    ),
}

/// What Preferences says about one GnuPG program: the version it
/// reported, and what it holds for the addresses the person sends from,
/// in GTK's words. A program that could not be asked says why in `held`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Keyring {
    /// The version the program reported, or `None` when it would not say.
    pub version: Option<String>,
    /// The row's line: what it holds, or why it could not be asked.
    pub held: String,
}

/// GTK's toast for a draft the composer could not open.
fn could_not_open(reason: &impl std::fmt::Display) -> String {
    with_reason(&gettext("Could not open the draft: {reason}"), reason, &[])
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

    /// Mail accounts in the saved order, the way GTK's account lists read
    /// them: unlisted accounts keep the store's relative order at the end.
    pub async fn accounts(&self) -> Result<Vec<Account>> {
        let core = Arc::clone(&self.core);
        let reader = Arc::clone(&core);
        let mut accounts =
            core.call(async move { reader.db.read(accounts::list_accounts).await }).await?;
        let settings = self.settings();
        accounts.sort_by_key(|account| settings.account_rank(&account.email));
        Ok(accounts)
    }

    /// Every address every account may send from, accounts in sidebar
    /// order and each account's own address first, as GTK's From row
    /// lists them.
    pub async fn identities(&self) -> Result<Vec<crate::compose::Identity>> {
        let settings = self.settings();
        let accounts = mailrs_domain::mail_accounts(&self.accounts().await?);
        let emails: Vec<&str> = accounts.iter().map(|a| a.email.as_str()).collect();
        let mut identities = Vec::new();
        for email in settings.ordered(&emails) {
            let Some(account) = accounts.iter().find(|a| a.email == email) else {
                continue;
            };
            for sender in settings.senders(email) {
                let name = sender.name.clone().or_else(|| {
                    // Gmail gives no name for an alias it has none for; the
                    // account's own name is the right stand-in.
                    sender
                        .email
                        .eq_ignore_ascii_case(email)
                        .then(|| settings.display_name(email))
                        .flatten()
                });
                identities.push(crate::compose::Identity {
                    suffixes: sender.suffixes,
                    account_id: account.id,
                    account_email: email.to_string(),
                    signature: settings.signature_for(email, &sender.email).to_string(),
                    address: mailrs_domain::Address {
                        name,
                        email: sender.email.clone(),
                    },
                    default: sender.default,
                    masks: self
                        .core
                        .account(account.id)
                        .is_some_and(|sync| sync.services().offers().masked_email),
                });
            }
        }
        Ok(identities)
    }

    /// Why the last search found no server for `missing`, as GTK's
    /// account rows read it.
    pub fn missed(
        &self,
        account_id: AccountId,
        missing: mailrs_sync::Missing,
    ) -> Option<mailrs_store::services::Miss> {
        self.core.missed(account_id, missing)
    }

    /// The owner account of a shared Microsoft 365 mailbox, when
    /// `account_id` is one.
    pub async fn microsoft_owner_account(&self, account_id: AccountId) -> Option<Account> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            let owner = db
                .read(move |c| mailrs_store::accounts::microsoft_owner(c, account_id))
                .await?;
            let Some(owner) = owner else {
                return Ok::<_, anyhow::Error>(None);
            };
            db.read(move |c| mailrs_store::accounts::account(c, owner))
                .await
                .map_err(Into::into)
        })
        .await
        .ok()
        .flatten()
    }

    /// What a POP3 account does with mail on the server, as its removal
    /// setting last saved it.
    pub async fn pop3_remove(&self, account_id: AccountId) -> mailrs_domain::RemoveSetting {
        let core = Arc::clone(&self.core);
        core.read(move |c| mailrs_store::accounts::pop3_remove(c, account_id))
            .await
            .unwrap_or(mailrs_domain::RemoveSetting::Downloaded)
    }

    /// How many Send Later messages the account's server holds.
    pub async fn held_count(&self, account_id: AccountId) -> Result<usize> {
        let core = Arc::clone(&self.core);
        let outbox = core.outbox();
        core.call(async move {
            Ok::<_, anyhow::Error>(outbox.held_count(account_id).await?)
        })
        .await
    }

    /// Calls back every message the account's server holds before the
    /// account goes; answers how many could not come back.
    pub async fn call_back_account(&self, account_id: AccountId) -> Result<usize> {
        let core = Arc::clone(&self.core);
        let outbox = core.outbox();
        core.call(async move {
            Ok::<_, anyhow::Error>(outbox.call_back_account(account_id).await?)
        })
        .await
    }

    /// How a Gmail account signs in, as the store saved it.
    pub async fn google_sign_in(
        &self,
        account_id: AccountId,
    ) -> Option<mailrs_domain::GmailSignIn> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            Ok::<_, anyhow::Error>(
                db.read(move |c| accounts::gmail_sign_in(c, account_id))
                    .await
                    .ok(),
            )
        })
        .await
        .ok()
        .flatten()
    }

    /// Google Cloud's page of the project the Gmail account signs in
    /// through, for Preferences' link.
    pub async fn own_project_page(&self, address: String) -> String {
        let core = Arc::clone(&self.core);
        core.own_project_page(address).await
    }

    /// The Gmail signature the account's default send-as address holds.
    pub async fn gmail_signature(&self, account_id: AccountId) -> Result<Option<String>> {
        let core = Arc::clone(&self.core);
        let settings = core.gmail_settings();
        core.call(async move {
            Ok::<_, anyhow::Error>(settings.signature(account_id).await?)
        })
        .await
    }

    /// The Gmail addresses the account may send from, with the names and
    /// signatures Gmail keeps for them, for the daily send-as refresh.
    pub async fn gmail_send_as(
        &self,
        account_id: AccountId,
    ) -> Result<Vec<crate::compose::SendAsAddress>> {
        let core = Arc::clone(&self.core);
        let settings = core.gmail_settings();
        core.call(async move {
            let addresses = settings.send_as(account_id).await?;
            Ok::<_, anyhow::Error>(
                addresses
                    .into_iter()
                    .map(|address| crate::compose::SendAsAddress {
                        email: address.email,
                        name: address.name,
                        signature: address.signature,
                        default: address.default,
                        ..Default::default()
                    })
                    .collect(),
            )
        })
        .await
    }

    /// Attaches a shared mailbox through the owner's Microsoft 365
    /// sign-in, asking Microsoft for the shared mail consent on its page.
    pub async fn add_shared_mailbox(
        &self,
        owner: Account,
        address: String,
        cancel: async_channel::Receiver<()>,
    ) -> Result<Account> {
        let (signed, _) = self
            .sign_in_browser(
                mailrs_sync::sign_in::Browser::Microsoft,
                mailrs_sync::sign_in::Wanted::SharedMail(owner.email),
                cancel,
            )
            .await?;
        let core = Arc::clone(&self.core);
        core.add_shared_mailbox(signed.id, address).await
    }

    /// Runs the calendar consent for a Gmail account read over IMAP,
    /// opening Google's page in the browser and stopping when `cancel`
    /// closes.
    pub async fn connect_calendar(
        &self,
        account: Account,
        cancel: async_channel::Receiver<()>,
    ) -> Result<Account> {
        let core = Arc::clone(&self.core);
        let (urls, opened) = async_channel::unbounded::<String>();
        let pages = async move {
            while let Ok(url) = opened.recv().await {
                open_in_browser(&url);
            }
        };
        let (signed, ()) = tokio::join!(
            core.connect_calendar(account, urls, cancel),
            pages
        );
        signed
    }

    /// Finds an account's calendar and contacts servers again.
    pub async fn find_services(&self, account: Account) -> Result<()> {
        let core = Arc::clone(&self.core);
        core.find_services(account).await.map(|_| ())
    }

    /// Says yes to a server found outside the account's domain.
    pub async fn confirm_server(
        &self,
        account: Account,
        kind: mailrs_store::services::ServiceKind,
    ) -> Result<()> {
        let core = Arc::clone(&self.core);
        core.confirm_server(account, kind).await
    }

    /// Checks a calendar or contacts server URL the person typed.
    pub async fn use_typed_server(
        &self,
        account: Account,
        kind: mailrs_store::services::ServiceKind,
        url: String,
    ) -> Result<()> {
        let core = Arc::clone(&self.core);
        core.use_typed_server(account, kind, url).await
    }

    /// Takes an account off this computer, its mail with it.
    pub async fn remove_account(&self, account: Account) -> Result<()> {
        let core = Arc::clone(&self.core);
        core.remove_account(account).await
    }

    /// Discovery's answer for an address, as Add Account asks it. The
    /// step-by-step notes it sends go nowhere: the GPUI dialog shows one
    /// line rather than GTK's tick list.
    pub async fn discover(
        &self,
        address: String,
    ) -> Result<(mailrs_discover::Found, Option<mailrs_discover::JmapFound>)> {
        let core = Arc::clone(&self.core);
        let (heard, _keep) = async_channel::unbounded();
        core.discover(address, heard).await
    }

    /// Where a JMAP well-known URL leads, followed without credentials,
    /// for a bare host typed in Server Settings.
    pub async fn locate_jmap(&self, url: String) -> Option<String> {
        let core = Arc::clone(&self.core);
        core.locate_jmap(url).await
    }

    /// Signs in to the servers Add Account found.
    pub async fn sign_in_imap(&self, attempt: crate::add_account::Attempt) -> Result<Account> {
        let core = Arc::clone(&self.core);
        core.sign_in_imap(attempt).await
    }

    /// Signs in to the POP3 servers Add Account found.
    pub async fn sign_in_pop3(&self, attempt: crate::add_account::Attempt) -> Result<Account> {
        let core = Arc::clone(&self.core);
        core.sign_in_pop3(attempt).await
    }

    /// Adds a calendar account, or signs an existing one in again, through
    /// the same CalDAV check GTK's calendar page runs.
    pub async fn sign_in_calendar(
        &self,
        url: String,
        user_name: String,
        password: String,
    ) -> Result<Account> {
        let core = Arc::clone(&self.core);
        core.sign_in_calendar(url, user_name, password).await
    }

    /// Signs calendar account `account_id` in again, keeping its calendars.
    pub async fn sign_in_calendar_again(
        &self,
        account_id: AccountId,
        url: String,
        user_name: String,
        password: String,
    ) -> Result<Account> {
        let core = Arc::clone(&self.core);
        core.sign_in_calendar_again(account_id, url, user_name, password)
            .await
    }

    /// What the added account's folders hold yet, and where its first
    /// download stands, for the Account Added page.
    pub async fn added_progress(
        &self,
        account_id: AccountId,
        provider: mailrs_domain::Provider,
    ) -> Result<AddedProgress> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            let read = db
                .read(move |c| {
                    let counts = mailrs_store::threads::mail_counts(c)?;
                    let backfill = mailrs_store::accounts::sync_cursor(c, account_id)?.backfill_done;
                    let (remove, first_check) =
                        if provider == mailrs_domain::Provider::Pop3 {
                            (
                                mailrs_store::accounts::pop3_remove(c, account_id)?,
                                mailrs_store::pop3::first_check_finished(c, account_id)?,
                            )
                        } else {
                            (mailrs_domain::RemoveSetting::Never, false)
                        };
                    let folder = |role: mailrs_domain::Role| {
                        counts
                            .account(account_id, &mailrs_domain::MailSet::Role(role))
                            .threads
                            .max(0) as usize
                    };
                    Ok::<_, mailrs_store::StoreError>(AddedProgress {
                        inbox: folder(mailrs_domain::Role::Inbox),
                        sent: folder(mailrs_domain::Role::Sent),
                        archive: folder(mailrs_domain::Role::Archive),
                        remove,
                        backfill_done: backfill,
                        pop3_first_check_done: first_check,
                    })
                })
                .await?;
            Ok::<_, anyhow::Error>(read)
        })
        .await
    }

    /// What an account signing in again kept from before, as GTK's
    /// `load_saved` reads it.
    pub async fn saved_sign_in(&self, account: Account) -> Result<Option<SavedSignIn>> {
        let core = Arc::clone(&self.core);
        let id = account.id;
        let saved = core
            .read(move |c| {
                if let Some(saved) = mailrs_store::jmap::load(c, id)? {
                    let refused = mailrs_store::services::all_misses(c)?
                        .into_iter()
                        .filter(|(account, _, miss)| {
                            *account == id && *miss == mailrs_store::services::Miss::Refused
                        })
                        .map(|(_, kind, _)| kind)
                        .collect();
                    return Ok(Some(SavedAgain::Jmap(saved, refused)));
                }
                if let Some(servers) = mailrs_store::servers::load(c, id)? {
                    return Ok(Some(SavedAgain::Mail(crate::add_account::Kept::Imap(
                        servers,
                    ))));
                }
                let Some(servers) = mailrs_store::servers::load_pop3(c, id)? else {
                    return Ok(None);
                };
                let remove = mailrs_store::accounts::pop3_remove(c, id)?;
                Ok(Some(SavedAgain::Mail(crate::add_account::Kept::Pop3(
                    servers, remove,
                ))))
            })
            .await?;
        match saved {
            Some(SavedAgain::Mail(kept)) => {
                let outgoing = core.outgoing_password(id).await.unwrap_or_default();
                let proposal = crate::add_account::with_smtp_password(
                    crate::add_account::saved_proposal(&account, &kept),
                    &outgoing,
                );
                Ok(Some(SavedSignIn::Mail {
                    proposal,
                    smtp_password: outgoing,
                }))
            }
            Some(SavedAgain::Jmap(saved, refused)) => Ok(Some(SavedSignIn::Jmap {
                proposal: crate::add_account::saved_jmap(&account, &saved),
                asks_dav_password: crate::add_account::asks_dav_password_again(
                    &saved, &refused,
                ),
                browser: saved.auth == mailrs_store::jmap::JmapAuth::OAuth,
            })),
            None => Ok(None),
        }
    }

    /// The CalDAV server a calendar account kept, with the user name it
    /// took, for its Sign In Again page.
    pub async fn calendar_server(&self, account_id: AccountId) -> Result<Option<(String, String)>> {
        let core = Arc::clone(&self.core);
        let kept = core
            .read(move |c| mailrs_store::services::load(c, account_id))
            .await?;
        Ok(kept
            .into_iter()
            .find(|s| s.kind == mailrs_store::services::ServiceKind::CalDav)
            .map(|s| (s.url, s.user_name)))
    }

    /// Whether `account`'s calendar consent meets Google through the
    /// built-in client, which decides the consent page's warning note.
    pub async fn consent_through_built_in(&self, account: Account) -> bool {
        let core = Arc::clone(&self.core);
        core.consent_through_built_in(account).await
    }

    /// Links an Online Accounts account, as GTK's Online Accounts page does.
    pub async fn link_goa(&self, account: mailrs_sync::goa::GoaAccount) -> Result<Account> {
        let core = Arc::clone(&self.core);
        core.link_goa(account).await
    }

    /// The Google setup step saved in `config.toml`, if any.
    pub fn google_setup_step(&self) -> Option<u8> {
        self.core.google_setup_step()
    }

    /// Remembers the Google setup step reached, or forgets it.
    pub fn set_google_setup_step(&self, step: Option<u8>) -> Result<()> {
        self.core.set_google_setup_step(step)
    }

    /// How a Google sign-in for `address` finds its client, for GTK's
    /// own-project failure words.
    pub async fn google_sign_in_source(
        &self,
        chosen: Option<mailrs_sync::sign_in::own_client::OwnClient>,
        address: Option<String>,
    ) -> mailrs_sync::sign_in::ClientSource {
        let core = Arc::clone(&self.core);
        core.google_sign_in_source(chosen.as_ref(), address).await
    }

    /// Signs in to the JMAP session Add Account found.
    pub async fn sign_in_jmap(&self, attempt: crate::add_account::JmapAttempt) -> Result<Account> {
        let core = Arc::clone(&self.core);
        core.sign_in_jmap(attempt).await
    }

    /// Whether the JMAP session takes a sign-in in the browser.
    pub async fn jmap_browser_ready(&self, offer: mailrs_sync::sign_in::JmapBrowser) -> bool {
        let core = Arc::clone(&self.core);
        core.jmap_browser_ready(offer).await
    }

    /// Signs in to a JMAP server on its own page, opening each page the
    /// server names in the browser. Dropping the `cancel` sender ends the
    /// wait for the browser.
    pub async fn sign_in_jmap_browser(
        &self,
        offer: mailrs_sync::sign_in::JmapBrowser,
        address: String,
        dav_password: Option<String>,
        cancel: async_channel::Receiver<()>,
    ) -> Result<Account> {
        let core = Arc::clone(&self.core);
        let (urls, opened) = async_channel::unbounded::<String>();
        let pages = async move {
            while let Ok(url) = opened.recv().await {
                open_in_browser(&url);
            }
        };
        let (signed, ()) = tokio::join!(
            core.sign_in_jmap_browser(offer, address, dav_password, urls, cancel),
            pages
        );
        signed
    }
    /// Signs in to Gmail with an app password, through the same check
    /// the GTK app-password page runs.
    pub async fn sign_in_with_app_password(
        &self,
        address: String,
        pasted: String,
    ) -> Result<Account> {
        let core = Arc::clone(&self.core);
        core.sign_in_with_app_password(address, pasted).await
    }

    /// The desktop's Online Accounts, for the route page's Google row.
    /// An error means the computer does not answer about them.
    pub async fn goa_accounts(
        &self,
    ) -> Result<Vec<mailrs_sync::goa::GoaAccount>, mailrs_sync::goa::GoaError> {
        let core = Arc::clone(&self.core);
        core.goa_accounts().await
    }

    /// The Google project kept from an earlier own-project setup, for
    /// the route page's saved-project row. `None` when there is none.
    pub async fn saved_project(&self) -> Option<mailrs_sync::sign_in::own_client::OwnClient> {
        let core = Arc::clone(&self.core);
        core.saved_project().await
    }

    /// GTK's calendar, contacts and rules lines for an account: what
    /// discovery found, and where rules run.
    pub async fn server_lines(&self, id: AccountId) -> Vec<crate::servers::ServerLine> {
        let core = Arc::clone(&self.core);
        let found = core.services_found(id).await.unwrap_or_default();
        let (refused_calendar, refused_contacts) = core.login_refusals(id);
        let rules_here = core.rules_here(id);
        crate::servers::lines(
            &found,
            refused_calendar.as_deref(),
            refused_contacts.as_deref(),
            rules_here,
        )
    }

    /// Whether the IMAP account lists every folder or only the ones it
    /// subscribes to.
    pub async fn all_folders(&self, id: AccountId) -> bool {
        let core = Arc::clone(&self.core);
        core.all_folders(id).await
    }

    /// Saves that choice and starts the account again, as GTK does.
    pub async fn set_all_folders(&self, account: Account, all: bool) -> Result<()> {
        let core = Arc::clone(&self.core);
        core.set_all_folders(account, all).await
    }

    /// How full the account's server said its mailbox was, when it
    /// answered. A server that keeps quiet, or one with no quota to
    /// report, gives `None`.
    pub async fn storage(&self, id: AccountId) -> Result<Option<mailrs_sync::Storage>> {
        let core = Arc::clone(&self.core);
        let Some(sync) = core.account(id) else {
            anyhow::bail!("the account is gone");
        };
        core.call(async move {
            tokio::time::timeout(std::time::Duration::from_secs(20), sync.storage())
                .await
                .map_err(|_| anyhow::anyhow!("the server did not answer in time"))?
                .map_err(anyhow::Error::from)
        })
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

    /// The page after `held` for a scrolled-to-end list, or the threads
    /// `changed` names reread in place. `None` means list the mailbox
    /// again, the way a folder or smart mailbox answers when it cannot
    /// splice single rows.
    pub async fn list_more(
        &self,
        mailbox: &Mailbox,
        scope: &Scope,
        view: &View,
        held: Loaded,
    ) -> Result<Listing> {
        let core = Arc::clone(&self.core);
        let lists = core.lists();
        let (mailbox, scope, view) = (mailbox.clone(), scope.clone(), view.clone());
        core.call(async move { lists.list(&mailbox, &scope, &view, held).await })
        .await
    }

    /// The stored mail matching `query`, the way the GTK run lists stored
    /// matches while the person is still typing. The mailbox on screen is
    /// what the search field started from, or nothing for every account.
    pub async fn stored_search(
        &self,
        query: &str,
        scope: &Scope,
        view: View,
    ) -> Result<Listing> {
        let core = Arc::clone(&self.core);
        let lists = core.lists();
        let (query, scope, view) = (query.to_string(), scope.clone(), view);
        core.call(async move { lists.stored_search(&query, None, &scope, &view).await })
            .await
    }

    /// The servers' answer to `query`, which takes the place of the stored
    /// one. `stop` ends it early: what came back by then stays for the
    /// next listing of the same search.
    pub async fn server_search(
        &self,
        query: &str,
        scope: &Scope,
        view: View,
        stop: Stop,
    ) -> Result<Listing> {
        let core = Arc::clone(&self.core);
        let lists = core.lists();
        let (query, scope) = (query.to_string(), scope.clone());
        let mailbox = Mailbox::Search {
            query,
            account_id: None,
        };
        core.call(async move {
            Ok::<_, anyhow::Error>(
                lists
                    .list_until(&mailbox, &scope, &view, Loaded::nothing(), &stop)
                    .await?,
            )
        })
        .await
    }

    /// Rereads the changed threads of a mailbox, for the splice the feed
    /// runs instead of a full relist.
    pub async fn changed(
        &self,
        mailbox: &Mailbox,
        changed: &[(AccountId, String)],
        view: &View,
    ) -> Result<Option<Changed>> {
        let core = Arc::clone(&self.core);
        let lists = core.lists();
        let (mailbox, changed, view) = (mailbox.clone(), changed.to_vec(), view.clone());
        core.call(async move { Ok::<_, anyhow::Error>(lists.changed(&mailbox, &changed, &view).await?) })
            .await
    }

    /// Whether this core is the throwaway demo, which never notifies.
    pub fn demo(&self) -> bool {
        self.core.demo
    }

    /// The message behind a notification click, as the store holds it
    /// now: a click on mail that moved on acts on nothing.
    pub async fn message_now(
        &self,
        account_id: AccountId,
        message_id: &str,
    ) -> Result<Option<mailrs_domain::MessageMeta>> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        let id = message_id.to_string();
        core.call(async move {
            let mut found =
                db.read(move |c| messages::by_ids(c, account_id, std::slice::from_ref(&id)))
                    .await?;
            Ok::<_, anyhow::Error>(found.pop())
        })
        .await
    }

    /// The next engine event, for the shell's one feed reader: new mail
    /// as it arrives, settled thread ids, or any other change.
    pub async fn next_event(&self) -> Option<ChangeEvent> {
        self.core.events.recv().await.ok()
    }

    /// Which of `ids` are still unread and in the Inbox: what a new-mail
    /// notification waits on.
    pub async fn still_unread(
        &self,
        account_id: AccountId,
        ids: &[String],
    ) -> Result<std::collections::HashSet<String>> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        let ids = ids.to_vec();
        core.call(async move {
            Ok::<_, anyhow::Error>(
                db.read(move |c| messages::unread_in_inbox(c, account_id, &ids)).await?,
            )
        })
        .await
    }

    /// The new messages behind `message_ids`, as the store holds them.
    pub async fn announced_messages(
        &self,
        account_id: AccountId,
        message_ids: Vec<String>,
    ) -> Result<Vec<mailrs_domain::MessageMeta>> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            Ok::<_, anyhow::Error>(
                db.read(move |c| crate::app::announce::announced(c, account_id, &message_ids))
                    .await?,
            )
        })
        .await
    }

    /// More of a notification's snippet, up to `characters`, from the
    /// stored preview. `None` when the server never sent that much.
    pub async fn preview_up_to(
        &self,
        target: Target,
        characters: usize,
    ) -> Result<Option<String>> {
        let lists = self.core.lists();
        self.core
            .call(async move { lists.preview_up_to(target, characters).await })
            .await
    }

    /// Runs one mail action over targets and answers what changed,
    /// recording it for Undo when `history` asks.
    pub async fn act(
        &self,
        targets: &[Target],
        action: MailAction,
        history: History,
    ) -> Result<Outcome> {
        self.act_from(targets, action, history, &mailrs_sync::MovedFrom::nowhere())
            .await
    }

    /// Runs one mail action as [`Self::act`] does, on mail the person
    /// picked from `from`: the trashing a smart mailbox's question
    /// approved, carrying the matching sent messages with it.
    pub async fn act_from(
        &self,
        targets: &[Target],
        action: MailAction,
        history: History,
        from: &mailrs_sync::MovedFrom,
    ) -> Result<Outcome> {
        let core = Arc::clone(&self.core);
        let actions = core.actions();
        let (targets, action, from) = (targets.to_vec(), action, from.clone());
        core.call(async move {
            Ok::<_, anyhow::Error>(actions.run_from(&targets, action, history, &from).await)
        })
        .await
    }

    /// The sent messages a Trash of `targets` from `smart` would leave
    /// behind, the way the window's consent question finds them: thread
    /// targets bound to the messages seen before asking.
    pub async fn sent_in_smart(
        &self,
        targets: &[Target],
        smart: &mailrs_domain::SmartMailbox,
    ) -> Result<Vec<Target>> {
        let core = Arc::clone(&self.core);
        let actions = core.actions();
        let (targets, smart) = (targets.to_vec(), smart.clone());
        core.call(async move {
            actions
                .sent_in_smart(&targets, &smart)
                .await
                .map_err(anyhow::Error::from)
        })
        .await
    }

    /// The server mailboxes the messages sit in, by message id: what the
    /// Labels picker ticks. A thread's messages come as one set.
    pub async fn memberships(
        &self,
        account_id: AccountId,
        ids: &[String],
    ) -> Result<std::collections::HashMap<String, Vec<String>>> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        let ids = ids.to_vec();
        core.call(async move {
            let held = db
                .read(move |c| messages::memberships_of(c, account_id, &ids))
                .await?;
            Ok::<_, anyhow::Error>(
                held.into_iter()
                    .map(|(id, m)| (id, m.mailboxes.into_iter().collect()))
                    .collect(),
            )
        })
        .await
    }

    /// Creates a label called `name` in `account_id`, or a folder on an
    /// account that files in folders, the way New Label does.
    pub async fn create_label(&self, account_id: AccountId, name: &str) -> Result<Label> {
        let core = Arc::clone(&self.core);
        let sync = core.account(account_id);
        let name = name.to_string();
        core.call(async move {
            let Some(sync) = sync else {
                anyhow::bail!("that account is not connected")
            };
            Ok::<_, anyhow::Error>(sync.create_label(&name).await?)
        })
        .await
    }

    /// Renames the label `id` to `name`, and the labels nested under it
    /// along with it, the way the label menu's Rename does.
    pub async fn rename_label(
        &self,
        account_id: AccountId,
        id: &str,
        name: &str,
    ) -> Result<()> {
        let core = Arc::clone(&self.core);
        let sync = core.account(account_id);
        let id = id.to_string();
        let name = name.to_string();
        core.call(async move {
            let Some(sync) = sync else {
                anyhow::bail!("that account is not connected")
            };
            Ok::<_, anyhow::Error>(sync.rename_label(&id, &name).await?)
        })
        .await
    }

    /// Deletes the label `id`. Its mail stays in the account, without the
    /// label, as GTK's Delete says.
    pub async fn delete_label(&self, account_id: AccountId, id: &str) -> Result<()> {
        let core = Arc::clone(&self.core);
        let sync = core.account(account_id);
        let id = id.to_string();
        core.call(async move {
            let Some(sync) = sync else {
                anyhow::bail!("that account is not connected")
            };
            Ok::<_, anyhow::Error>(sync.delete_label(&id).await?)
        })
        .await
    }

    /// Gives the label `id` one of Gmail's colours.
    pub async fn set_label_color(
        &self,
        account_id: AccountId,
        id: &str,
        color: mailrs_gmail::LabelColor,
    ) -> Result<()> {
        let core = Arc::clone(&self.core);
        let sync = core.account(account_id);
        let id = id.to_string();
        core.call(async move {
            let Some(sync) = sync else {
                anyhow::bail!("that account is not connected")
            };
            Ok::<_, anyhow::Error>(sync.set_label_color(&id, color).await?)
        })
        .await
    }

    /// Leaves a mailing list the way `how` says, from the account. A
    /// one-click list hears from this at once; the other ways come back
    /// as what the caller still has to do.
    pub async fn unsubscribe(
        &self,
        account_id: AccountId,
        how: Unsubscribe,
    ) -> Result<Leave> {
        let core = Arc::clone(&self.core);
        let actions = core.actions();
        core.call(async move { Ok::<_, anyhow::Error>(actions.unsubscribe(account_id, how).await?) })
            .await
    }

    /// Sends the request mail that leaves a list, from `from`, and waits
    /// for the outbox: `None` once it has left, the waiting words when it
    /// sits in the Outbox. The list's words go out as plain text, without
    /// a signature and without Undo, since nothing in them is the
    /// person's to take back.
    pub async fn send_unsubscribe(
        &self,
        account_id: AccountId,
        from: &str,
        to: &str,
        subject: String,
        body: String,
    ) -> Result<Option<String>> {
        let core = Arc::clone(&self.core);
        let outbox = core.outbox();
        if core.account(account_id).is_none() {
            anyhow::bail!("that account is not connected")
        }
        let account = core
            .db
            .read(move |c| accounts::account(c, account_id))
            .await?
            .map(|a| a.email);
        let from = from.to_string();
        let to = to.to_string();
        let out = core
            .call(async move {
                use crate::compose;
                use mailrs_domain::Address;
                let draft = compose::Draft::new(
                    account_id,
                    Address {
                        name: None,
                        email: from.clone(),
                    },
                );
                let draft = compose::request_draft(draft, &to, subject, body)
                    .map_err(|err| anyhow::anyhow!("{err}"))?;
                let message_id = compose::new_message_id(&draft.from.email);
                let raw = compose::build_request(&draft, mailrs_sync::now_millis() / 1000, &message_id)
                    .map_err(|err| {
                        anyhow::anyhow!(mailrs_domain::translate::fill(
                            &mailrs_domain::translate::gettext(
                                "Could not build the message: {reason}",
                            ),
                            &[("reason", &err)],
                        ))
                    })?;
                let recipients = draft
                    .to
                    .iter()
                    .chain(&draft.cc)
                    .map(|a| a.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                let queued = mailrs_store::outbox::Queued {
                    account_id: draft.account_id,
                    draft_id: draft.draft_id.clone(),
                    thread_id: draft.thread_id.clone(),
                    subject: draft.subject.clone(),
                    recipients,
                    send_at: mailrs_sync::now_millis(),
                    raw: Some(raw),
                    composer: serde_json::to_string(&draft).unwrap_or_default(),
                    ..mailrs_store::outbox::Queued::default()
                };
                Ok::<_, anyhow::Error>(outbox.post(queued).await)
            })
            .await?;
        match out? {
            mailrs_sync::Posted::Sent(_) => {
                core.poke(account_id);
                Ok(None)
            }
            mailrs_sync::Posted::Waiting(_) => Ok(account),
            mailrs_sync::Posted::Refused(problem) => anyhow::bail!("{problem}"),
        }
    }

    /// Opens the URL in the person's browser, the way the reader's
    /// links leave the app.
    pub fn open_url(&self, url: &str) {
        open_in_browser(url);
    }

    /// Signs in to Google or Microsoft through the person's browser: the
    /// page's URLs leave for the browser as the core hands them over, and
    /// the loopback listener it starts takes the answer.
    pub async fn sign_in_browser(
        &self,
        browser: mailrs_sync::sign_in::Browser,
        wanted: mailrs_sync::sign_in::Wanted,
        cancel: async_channel::Receiver<()>,
    ) -> Result<(Account, Option<String>)> {
        self.sign_in_browser_with(browser, wanted, None, cancel).await
    }

    /// Signs in through the browser with the client `chosen` names, for
    /// the own-project setup's sign-in.
    pub async fn sign_in_browser_with(
        &self,
        browser: mailrs_sync::sign_in::Browser,
        wanted: mailrs_sync::sign_in::Wanted,
        chosen: Option<mailrs_sync::sign_in::own_client::OwnClient>,
        cancel: async_channel::Receiver<()>,
    ) -> Result<(Account, Option<String>)> {
        let core = Arc::clone(&self.core);
        let (urls, opened) = async_channel::unbounded::<String>();
        let pages = async move {
            while let Ok(url) = opened.recv().await {
                open_in_browser(&url);
            }
        };
        let (signed, ()) = tokio::join!(
            core.sign_in_in_browser(browser, urls, wanted, cancel, chosen),
            pages
        );
        signed
    }

    /// Notes that the person left the list `sender` writes from, so its
    /// conversations stop offering Unsubscribe.
    pub async fn left_list(
        &self,
        account_id: AccountId,
        sender: &str,
        how: mailrs_store::unsubscribes::How,
    ) -> Result<()> {
        let core = Arc::clone(&self.core);
        let actions = core.actions();
        let sender = sender.to_string();
        core.call(async move {
            Ok::<_, anyhow::Error>(actions.left(account_id, &sender, how).await?)
        })
        .await
    }

    /// The cached bodies of the thread's messages, by store id, for the
    /// protection run to read wrappers off.
    pub async fn cached_bodies(
        &self,
        account_id: AccountId,
        ids: &[String],
    ) -> Result<std::collections::HashMap<String, MessageBody>> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        let ids = ids.to_vec();
        core.call(async move {
            let mut out = std::collections::HashMap::new();
            for id in &ids {
                let key = id.clone();
                if let Some(body) = db.read(move |c| bodies::peek_body(c, account_id, &key)).await? {
                    out.insert(id.clone(), body);
                }
            }
            Ok::<_, anyhow::Error>(out)
        })
        .await
    }

    /// What the engines made of the message: its protection card, the
    /// decrypted body when it arrived sealed, and the bytes of its files.
    /// `None` for a message no engine has anything to say about. The
    /// remembered answer holds while the keyring it reads against has not
    /// changed, the way the GTK protection run keeps it.
    pub async fn protection(
        &self,
        account_id: AccountId,
        message_id: &str,
        body: &MessageBody,
    ) -> Result<Option<crate::protection::Read>> {
        let core = Arc::clone(&self.core);
        let Some(opening) = crate::protection::engine(body) else {
            return Ok(None);
        };
        let installed = (core.has_gpg(), core.has_gpgsm());
        let runs = match opening {
            crate::protection::Engine::Pgp(_) => installed.0,
            crate::protection::Engine::Smime(_) => installed.1,
        };
        if !runs {
            return Ok(None);
        }
        let message_id = message_id.to_string();
        let body = body.clone();
        if let Some(read) = core
            .verdicts
            .read()
            .unwrap()
            .get(&message_id, core.keyring_stamp(opening))
        {
            return Ok(Some(read));
        }
        let sync = core.account(account_id);
        let raw_id = message_id.clone();
        let raw: Arc<Vec<u8>> = core
            .call(async move {
                let Some(sync) = sync else {
                    anyhow::bail!("that account is not connected")
                };
                Ok::<_, anyhow::Error>(sync.raw_message(&raw_id).await?)
            })
            .await?;
        let read = match opening {
            crate::protection::Engine::Pgp(opening) => {
                core.gpg(move |pgp| Ok(crate::pgp::read(pgp, opening, &raw, &body)))
                    .await?
            }
            crate::protection::Engine::Smime(opening) => {
                core.gpgsm(move |smime| Ok(crate::smime::read(smime, opening, &raw, &body)))
                    .await?
            }
        };
        core.verdicts.write().unwrap().keep(
            message_id.clone(),
            core.keyring_stamp(opening),
            &read,
        );
        Ok(Some(read))
    }

    /// The invitation an opened body carries, opened the way the thread
    /// read opens one. `None` when the body names no calendar part.
    pub async fn invitation_in(
        &self,
        account_id: AccountId,
        message_id: &str,
        body: &MessageBody,
    ) -> Result<Option<mailrs_sync::invitations::Opened>> {
        let Some(ics) = body.calendar.clone() else {
            return Ok(None);
        };
        let invitations = self.core.invitations();
        let message_id = message_id.to_string();
        self.core
            .call(async move {
                Ok::<_, anyhow::Error>(
                    invitations
                        .open(account_id, &message_id, &ics, mailrs_sync::now_millis())
                        .await?,
                )
            })
            .await
    }

    /// The thread of the mail an event's invitation arrived in, found by
    /// the event's uid, for "Open the invitation in Mail". `None` when no
    /// mail brought it, or the mail has left the store.
    pub async fn invitation_mail_thread(
        &self,
        account_id: AccountId,
        uid: &str,
    ) -> Result<Option<String>> {
        let core = Arc::clone(&self.core);
        let invitations = core.invitations();
        let uid = uid.to_string();
        core.call(async move { invitations.mail_thread(account_id, &uid).await }).await
    }


    /// Sends the answer to the invitation's organizer and says where it
    /// went: the calendar's queue where the copy holds the event, mail to
    /// the organizer where it does not. `scope` says whether an answer to
    /// one occurrence of a series covers that occurrence or every one,
    /// and `note` rides with the reply for the organizer to read.
    pub async fn answer_invitation(
        &self,
        account_id: AccountId,
        invitation: &mailrs_domain::invitation::Invitation,
        me: &mailrs_domain::Address,
        answer: mailrs_domain::invitation::Answer,
        scope: mailrs_domain::invitation::Scope,
        note: Option<String>,
    ) -> Result<mailrs_sync::Sent> {
        let core = Arc::clone(&self.core);
        let invitations = core.invitations();
        let (invitation, me) = (invitation.clone(), me.clone());
        core.call(async move {
            invitations
                .answer(
                    account_id,
                    &invitation,
                    &me,
                    answer,
                    scope,
                    note,
                    mailrs_sync::now_millis(),
                )
                .await
        })
        .await
    }

    /// What the calendar on this computer says about one invitation, read
    /// once the message carrying it is on screen: where its event sits,
    /// how the series runs, the hours around it with what else is on
    /// then, and the calendars a file of events can go on. GTK asks these
    /// one at a time through its thread run; the shell asks them in one
    /// call so the strip draws whole.
    pub async fn invitation_look(
        &self,
        account_id: AccountId,
        invitation: &mailrs_domain::invitation::Invitation,
    ) -> Result<InvitationLook> {
        let core = Arc::clone(&self.core);
        let invitations = core.invitations();
        let db = core.db.clone();
        let calendar = Arc::clone(&core).calendar();
        let offers = self.offers(account_id);
        let withheld = self.withheld(account_id);
        let invitation = invitation.clone();
        core.call(async move {
            use mailrs_domain::invitation::Card;
            let now = mailrs_sync::now_millis();
            let mut look = InvitationLook {
                on_calendar: invitations
                    .on_calendar(account_id, &invitation, now)
                    .await
                    .map_err(|err| anyhow::anyhow!(err))?,
                pending: crate::permission::card_offers_calendar_access(offers, withheld),
                ..InvitationLook::default()
            };
            // A series line, the hours and the clash titles are the
            // calendar speaking where it can; an account without the
            // permission simply has none of them, as in GTK.
            look.series = invitations
                .series(account_id, &invitation, now)
                .await
                .unwrap_or(None);
            if invitation.card() == Card::Add
                && offers.calendar
                && !withheld.calendar
                && let Ok(mailrs_sync::Permitted::Done(list)) =
                    calendar.calendars(account_id).await
            {
                look.targets = crate::open_thread::targets_of(account_id, list, None);
            }
            if invitation.card() == Card::Answer {
                look.strip = strip_around(
                    &db,
                    account_id,
                    &invitation,
                    look.on_calendar.as_ref().map(|spot| spot.start),
                )
                .await;
                if look.strip.is_none() {
                    look.busy = invitations
                        .busy(account_id, &invitation)
                        .await
                        .unwrap_or_default();
                }
            }
            Ok::<_, anyhow::Error>(look)
        })
        .await
    }

    /// Refreshes the local calendar copy of every account whose cadence is
    /// due, the way GTK's `refresh_calendars` does.
    pub async fn refresh_calendar_copy(
        &self,
    ) -> Result<mailrs_sync::calendar_copy::Refreshed> {
        let accounts: Vec<AccountId> = self
            .accounts()
            .await?
            .into_iter()
            .map(|account| account.id)
            .collect();
        if accounts.is_empty() {
            return Ok(mailrs_sync::calendar_copy::Refreshed::default());
        }
        let core = Arc::clone(&self.core);
        let copy = core.calendar_copy();
        let now = mailrs_sync::now_millis();
        core.call(async move {
            copy.refresh_due(&accounts, now, true)
                .await
                .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// Asks the organizer for another time. The proposal is a question,
    /// not an answer, so nothing on either calendar changes until the
    /// organizer says so.
    pub async fn propose_invitation(
        &self,
        account_id: AccountId,
        invitation: &mailrs_domain::invitation::Invitation,
        me: &mailrs_domain::Address,
        when: &mailrs_domain::invitation::When,
        scope: mailrs_domain::invitation::Scope,
    ) -> Result<mailrs_sync::Told> {
        let core = Arc::clone(&self.core);
        let invitations = core.invitations();
        let (invitation, me, when) = (invitation.clone(), me.clone(), *when);
        core.call(async move {
            invitations
                .propose(
                    account_id,
                    &invitation,
                    &me,
                    &when,
                    scope,
                    mailrs_sync::now_millis(),
                )
                .await
        })
        .await
    }

    /// The message as it arrived: headers and body, the bytes the source
    /// viewer shows. `None` when its account is not connected.
    pub async fn raw_message(
        &self,
        account_id: AccountId,
        message_id: &str,
    ) -> Result<Option<Vec<u8>>> {
        let core = Arc::clone(&self.core);
        let Some(account) = core.account(account_id) else {
            return Ok(None);
        };
        let message_id = message_id.to_string();
        let raw = core
            .call_for(account_id, async move {
                account.raw_message(&message_id).await
            })
            .await?;
        Ok(Some(raw.to_vec()))
    }

    /// Writes one message to `path` as the `.eml` file other mail
    /// programs read: the bytes Gmail holds, headers and all.
    pub async fn save_message(
        &self,
        account_id: AccountId,
        message_id: &str,
        path: std::path::PathBuf,
    ) -> Result<()> {
        let raw = self.raw_message(account_id, message_id).await?;
        let Some(raw) = raw else {
            anyhow::bail!("the account is not connected");
        };
        self.save_bytes(path, raw).await
    }

    /// Writes `data` to `path` off the drawing thread, for the save
    /// dialogs the shell runs.
    pub async fn save_bytes(&self, path: std::path::PathBuf, data: Vec<u8>) -> Result<()> {
        let core = Arc::clone(&self.core);
        core.call(async move {
            tokio::task::spawn_blocking(move || std::fs::write(path, data)).await??;
            Ok::<(), anyhow::Error>(())
        })
        .await
    }

    /// The people whose address or name starts with `query`, for the
    /// composer's recipient field: those of the sending account first.
    pub async fn contact_suggestions(
        &self,
        query: &str,
        entered: Vec<String>,
        from: Option<AccountId>,
        limit: usize,
    ) -> Result<Vec<mailrs_store::contacts::Suggestion>> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        let query = query.to_string();
        // The store's reads need the core's runtime, not the drawing one.
        let found = core
            .call(async move {
                db.read(mailrs_store::contacts::suggestions)
                    .await
                    .map_err(|err| anyhow::anyhow!(err))
            })
            .await?;
        let chosen = crate::contacts::suggest(&found, &query, &entered, limit, from);
        Ok(chosen.into_iter().cloned().collect())
    }

    /// The hidden addresses kept for the accounts, as the settings file
    /// holds them.
    pub fn hidden_addresses(&self) -> Vec<mailrs_sync::hidden::HiddenAddress> {
        self.settings().hidden_addresses
    }

    /// Makes a hidden address of `account_id`, with `note` saying where it
    /// was given out, and keeps it in the settings file.
    pub async fn create_hidden_address(
        &self,
        account_id: AccountId,
        note: String,
    ) -> Result<mailrs_sync::Permitted<mailrs_sync::hidden::HiddenAddress>> {
        let core = Arc::clone(&self.core);
        let settings = core.gmail_settings();
        let taken = self.hidden_addresses();
        let account = self
            .accounts()
            .await?
            .into_iter()
            .find(|account| account.id == account_id)
            .ok_or_else(|| anyhow::anyhow!("that account is not connected"))?;
        if core.account(account_id).is_none() {
            anyhow::bail!("{} is not syncing yet", account.email);
        }
        let email = account.email;
        let made = core
            .call(async move {
                settings
                    .create_hidden_address(account_id, &email, &note, &taken)
                    .await
            })
            .await
            .map_err(|err| anyhow::anyhow!(err))?;
        if let mailrs_sync::Permitted::Done(hidden) = &made {
            self.keep_hidden(hidden.clone())?;
        }
        Ok(made)
    }

    /// A new masked address of `account_id` for `site`, with `note` saying
    /// where it was given out, as GTK's composer makes one for the message
    /// it is writing.
    pub async fn create_masked_address(
        &self,
        account_id: AccountId,
        site: String,
        note: String,
    ) -> Result<mailrs_sync::masked::MaskedAddress> {
        let core = Arc::clone(&self.core);
        let settings = core.gmail_settings();
        core.call(async move {
            settings
                .create_masked_address(account_id, &site, &note)
                .await
                .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// Every masked address of `account_id`, from its server.
    pub async fn masked_addresses(
        &self,
        account_id: AccountId,
    ) -> Result<Vec<mailrs_sync::masked::MaskedAddress>> {
        let core = Arc::clone(&self.core);
        let settings = core.gmail_settings();
        core.call(async move {
            settings
                .masked_addresses(account_id)
                .await
                .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// Turns a masked address on or off, or deletes it.
    pub async fn set_masked_state(
        &self,
        account_id: AccountId,
        id: String,
        state: mailrs_sync::masked::MaskedState,
    ) -> Result<()> {
        let core = Arc::clone(&self.core);
        let settings = core.gmail_settings();
        core.call(async move {
            settings
                .set_masked_state(account_id, &id, state)
                .await
                .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// Turns a hidden address on or off, keeping what comes back.
    pub async fn set_hidden_active(
        &self,
        address: String,
        active: bool,
    ) -> Result<mailrs_sync::Permitted<()>> {
        let hidden = mailrs_sync::hidden::find(&self.hidden_addresses(), &address)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("{address} is not a Hide My Email address"))?;
        let account_id = self
            .accounts()
            .await?
            .into_iter()
            .find(|account| account.email.eq_ignore_ascii_case(&hidden.account))
            .map(|account| account.id)
            .filter(|id| self.core.account(*id).is_some())
            .ok_or_else(|| anyhow::anyhow!("{} is not connected", hidden.account))?;
        let core = Arc::clone(&self.core);
        let settings = core.gmail_settings();
        let changed = core
            .call(async move {
                settings
                    .set_hidden_address_active(account_id, &hidden, active)
                    .await
            })
            .await
            .map_err(|err| anyhow::anyhow!(err))?;
        match changed {
            mailrs_sync::Permitted::Done(changed) => {
                self.keep_hidden(changed)?;
                Ok(mailrs_sync::Permitted::Done(()))
            }
            mailrs_sync::Permitted::NeedsPermission => {
                Ok(mailrs_sync::Permitted::NeedsPermission)
            }
        }
    }

    /// Drops a hidden address and the filters it needed.
    pub async fn delete_hidden_address(
        &self,
        address: String,
    ) -> Result<mailrs_sync::Permitted<()>> {
        let hidden = mailrs_sync::hidden::find(&self.hidden_addresses(), &address)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("{address} is not a Hide My Email address"))?;
        let account_id = self
            .accounts()
            .await?
            .into_iter()
            .find(|account| account.email.eq_ignore_ascii_case(&hidden.account))
            .map(|account| account.id)
            .filter(|id| self.core.account(*id).is_some())
            .ok_or_else(|| anyhow::anyhow!("{} is not connected", hidden.account))?;
        let core = Arc::clone(&self.core);
        let settings = core.gmail_settings();
        let gone = hidden.address.clone();
        let dropped = core
            .call(async move { settings.delete_hidden_address(account_id, &hidden).await })
            .await
            .map_err(|err| anyhow::anyhow!(err))?;
        match dropped {
            mailrs_sync::Permitted::Done(()) => {
                let path = self.settings_path();
                let mut settings = crate::settings::Settings::open(&path).settings;
                settings
                    .hidden_addresses
                    .retain(|kept| !kept.address.eq_ignore_ascii_case(&gone));
                settings.save(&path)?;
                Ok(mailrs_sync::Permitted::Done(()))
            }
            mailrs_sync::Permitted::NeedsPermission => {
                Ok(mailrs_sync::Permitted::NeedsPermission)
            }
        }
    }

    /// Replaces the kept copy of `hidden` in the settings file.
    fn keep_hidden(&self, hidden: mailrs_sync::hidden::HiddenAddress) -> Result<()> {
        let path = self.settings_path();
        let mut settings = crate::settings::Settings::open(&path).settings;
        settings
            .hidden_addresses
            .retain(|kept| !kept.address.eq_ignore_ascii_case(&hidden.address));
        settings.hidden_addresses.push(hidden);
        settings.save(&path)?;
        Ok(())
    }

    /// The account's mail rules, where they run, and the server's word
    /// when it is not answering.
    pub async fn rule_list(&self, account_id: AccountId) -> Result<mailrs_sync::RuleList> {
        let core = Arc::clone(&self.core);
        let settings = core.gmail_settings();
        core.call(async move {
            match settings.rule_list(account_id).await {
                Ok(mailrs_sync::Permitted::Done(list)) => Ok(list),
                Ok(mailrs_sync::Permitted::NeedsPermission) => {
                    anyhow::bail!("the account has not given permission to read its rules")
                }
                Err(err) => Err(anyhow::anyhow!(err)),
            }
        })
        .await
    }

    /// Adds a rule the form built, the way GTK's New Rule does. A
    /// server that runs its own script refuses with a replace question
    /// for the window to ask.
    pub async fn rule_add(
        &self,
        account_id: AccountId,
        filter: mailrs_domain::Filter,
    ) -> Result<mailrs_sync::Permitted<mailrs_domain::Filter>> {
        let core = Arc::clone(&self.core);
        let settings = core.gmail_settings();
        core.call(async move { settings.add_rule(account_id, filter).await })
            .await
            .map_err(|err| anyhow::anyhow!(err))
    }

    /// Saves an edited rule: the server makes the new one and drops the
    /// old, saying whether both run now.
    pub async fn rule_replace(
        &self,
        account_id: AccountId,
        old: mailrs_domain::Filter,
        filter: mailrs_domain::Filter,
    ) -> Result<mailrs_sync::Replaced> {
        let core = Arc::clone(&self.core);
        let settings = core.gmail_settings();
        core.call(async move {
            match settings.replace_rule(account_id, &old, filter).await {
                Ok(mailrs_sync::Permitted::Done(replaced)) => Ok(replaced),
                Ok(mailrs_sync::Permitted::NeedsPermission) => {
                    anyhow::bail!("the account has not given permission to change its rules")
                }
                Err(err) => Err(anyhow::anyhow!(err)),
            }
        })
        .await
    }

    /// Takes the place of the script the person runs on a server that
    /// runs one script and cannot include another, so the refused save
    /// goes ahead on retry.
    pub async fn take_over_rules(&self, account_id: AccountId) -> Result<()> {
        let core = Arc::clone(&self.core);
        let settings = core.gmail_settings();
        core.call(async move { settings.take_over_rules(account_id).await })
            .await
            .map_err(|err| anyhow::anyhow!(err))
    }

    /// Deletes one of the account's rules.
    pub async fn delete_rule(&self, account_id: AccountId, id: String) -> Result<()> {
        let core = Arc::clone(&self.core);
        let settings = core.gmail_settings();
        core.call(async move {
            match settings.delete_rule(account_id, &id).await {
                Ok(mailrs_sync::Permitted::Done(())) => Ok(()),
                Ok(mailrs_sync::Permitted::NeedsPermission) => {
                    anyhow::bail!("the account has not given permission to change its rules")
                }
                Err(err) => Err(anyhow::anyhow!(err)),
            }
        })
        .await
    }

    /// Where a Gmail account reads its mail, as the store last saved it.
    pub async fn gmail_route(
        &self,
        account_id: AccountId,
    ) -> Option<mailrs_domain::MailRoute> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            Ok::<_, anyhow::Error>(
                db.read(move |c| accounts::gmail_sign_in(c, account_id))
                    .await
                    .ok()
                    .map(|sign_in| sign_in.route()),
            )
        })
        .await
        .ok()
        .flatten()
    }

    /// Every folder on the account's server with whether the person
    /// subscribes to it. Only an IMAP account keeps subscriptions.
    pub async fn folder_subscriptions(
        &self,
        account_id: AccountId,
    ) -> Result<Vec<mailrs_sync::services::imap::FolderSubscription>> {
        let core = Arc::clone(&self.core);
        let sync = core
            .account(account_id)
            .ok_or_else(|| anyhow::anyhow!("this account is not syncing yet"))?;
        core.call_for(account_id, async move {
            sync.folder_subscriptions().await
        })
        .await
    }

    /// Subscribes the account to one folder, or takes it off the list.
    pub async fn set_folder_subscribed(
        &self,
        account_id: AccountId,
        id: String,
        on: bool,
    ) -> Result<()> {
        let core = Arc::clone(&self.core);
        let sync = core
            .account(account_id)
            .ok_or_else(|| anyhow::anyhow!("this account is not syncing yet"))?;
        core.call_for(account_id, async move {
            sync.set_folder_subscribed(&id, on).await
        })
        .await
    }

    /// The account's automatic reply, as the server holds it.
    pub async fn automatic_reply(
        &self,
        account_id: AccountId,
    ) -> Result<mailrs_sync::Permitted<mailrs_sync::AutomaticReply>> {
        let core = Arc::clone(&self.core);
        let settings = core.gmail_settings();
        core.call(async move { settings.automatic_reply(account_id).await })
            .await
            .map_err(|err| anyhow::anyhow!(err))
    }

    /// Stores the account's automatic reply.
    pub async fn set_automatic_reply(
        &self,
        account_id: AccountId,
        reply: mailrs_sync::AutomaticReply,
    ) -> Result<mailrs_sync::Permitted<()>> {
        let core = Arc::clone(&self.core);
        let settings = core.gmail_settings();
        core.call(async move { settings.set_automatic_reply(account_id, &reply).await })
            .await
            .map_err(|err| anyhow::anyhow!(err))
    }

    /// Sends mail from `email` straight to the Trash from now on, the
    /// rule GTK's Block Sender writes.
    pub async fn block_sender(&self, account_id: AccountId, email: String) -> Result<()> {
        let core = Arc::clone(&self.core);
        let settings = core.gmail_settings();
        core.call(async move {
            match settings.block_sender(account_id, &email).await {
                Ok(mailrs_sync::Permitted::Done(_)) => Ok(()),
                Ok(mailrs_sync::Permitted::NeedsPermission) => {
                    anyhow::bail!("the account has not given permission to change its settings")
                }
                Err(err) => Err(anyhow::anyhow!(err)),
            }
        })
        .await
    }

    /// Every contact in the accounts' address books, by name.
    pub async fn address_book(&self) -> Result<Vec<mailrs_store::address_book::Contact>> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            db.read(mailrs_store::address_book::list)
                .await
                .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// Turns an account's contacts on or off, reading or forgetting its
    /// address book the way Preferences does, and says whether they are
    /// on now.
    pub async fn set_account_contacts(&self, email: String, on: bool) -> Result<bool> {
        let account_id = self
            .accounts()
            .await?
            .into_iter()
            .find(|account| account.email.eq_ignore_ascii_case(&email))
            .map(|account| account.id)
            .ok_or_else(|| anyhow::anyhow!("that account is not connected"))?;
        let path = self.settings_path();
        let mut settings = crate::settings::Settings::open(&path).settings;
        crate::settings::Change::AccountContacts {
            email: email.clone(),
            on,
        }
        .apply(&mut settings);
        settings.save(&path)?;
        let book = Arc::clone(&self.core).contacts();
        if on {
            match self
                .core
                .call(async move { book.refresh(account_id).await })
                .await
                .map_err(|err| anyhow::anyhow!(err))?
            {
                mailrs_sync::Permitted::Done(_) => {}
                mailrs_sync::Permitted::NeedsPermission => {
                    anyhow::bail!("the account has not granted contacts access")
                }
            }
        } else {
            self.core
                .call(async move { book.forget(account_id).await })
                .await
                .map_err(|err| anyhow::anyhow!(err))?;
        }
        Ok(self.settings().reads_contacts(&email))
    }

    /// Whether an address is one of the person's VIPs.
    pub fn is_vip(&self, email: &str) -> bool {
        self.settings().is_vip(email)
    }

    /// Adds an address to the VIPs or takes it out again, the way GTK's
    /// contact card does, and says which it is now.
    pub fn toggle_vip(&self, email: String, name: String) -> Result<bool> {
        let path = self.settings_path();
        let mut settings = crate::settings::Settings::open(&path).settings;
        crate::settings::Change::ToggleVip {
            email: email.clone(),
            name,
        }
        .apply(&mut settings);
        settings.save(&path)?;
        Ok(settings.is_vip(&email))
    }

    /// Adds a file's events to one of the account's calendars, the way
    /// GTK's invitation card does, and says what landed.
    pub async fn import_invitations(
        &self,
        account_id: mailrs_domain::AccountId,
        calendar: String,
        events: Vec<mailrs_domain::invitation::Invitation>,
    ) -> Result<mailrs_sync::Permitted<mailrs_sync::calendar::Added>> {
        let core = Arc::clone(&self.core);
        let calendars = Arc::clone(&core).calendar();
        core.call(async move {
            calendars
                .import(account_id, Some(&calendar), &events)
                .await
                .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// The calendars the accounts list, in the order the sidebar shows
    /// them, each with its account.
    pub async fn calendars(
        &self,
        accounts: Vec<AccountId>,
    ) -> Result<Vec<(AccountId, mailrs_domain::calendar::Calendar)>> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            db.read(move |conn| {
                let mut found = Vec::new();
                for account_id in accounts {
                    for calendar in mailrs_store::calendar::calendars(conn, account_id)? {
                        found.push((account_id, calendar));
                    }
                }
                Ok(found)
            })
            .await
            .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// What the window asks the person before `change` is written, and
    /// the choice the copy takes when nothing needs asking, the way GTK's
    /// window asks through `CalendarCopy::ask_before`.
    pub fn calendar_ask(
        &self,
        account_id: AccountId,
        change: &mailrs_sync::calendar_copy::event_change::EventChange,
    ) -> Result<mailrs_sync::calendar_copy::event_change::Ask> {
        let copy = self.core.calendar_copy();
        copy.ask_before(account_id, change)
            .map_err(|err| anyhow::anyhow!(err))
    }

    /// Writes an event change through the copy with the choice the person
    /// made: `Undo::Offer` holds it for its toast and answers the held
    /// change; `Undo::Skip` queues it at once.
    pub async fn calendar_change(
        &self,
        account_id: AccountId,
        change: mailrs_sync::calendar_copy::event_change::EventChange,
        choice: mailrs_sync::calendar_copy::event_change::Choice,
        undo: mailrs_sync::calendar_copy::event_change::Undo,
    ) -> Result<Option<mailrs_sync::calendar_copy::Held>> {
        use mailrs_sync::Permitted;
        use mailrs_sync::calendar_copy::event_change::Changed;
        let core = Arc::clone(&self.core);
        let copy = core.calendar_copy();
        core.call(async move {
            match copy.change(account_id, change, choice, undo).await {
                Ok(Permitted::Done(Changed::Held(held))) => Ok(Some(held)),
                Ok(Permitted::Done(Changed::Queued(_))) => Ok(None),
                Ok(Permitted::NeedsPermission) => {
                    anyhow::bail!("the account has not given permission to write its calendar")
                }
                Err(err) => Err(anyhow::anyhow!(err)),
            }
        })
        .await
    }

    /// Queues a held change when its Undo toast closes, the way GTK's
    /// toast dismissal commits it.
    pub async fn calendar_commit(
        &self,
        held: mailrs_sync::calendar_copy::Held,
    ) -> Result<()> {
        let core = Arc::clone(&self.core);
        let copy = core.calendar_copy();
        core.call(async move {
            copy.commit(held)
                .await
                .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// Queues a held change on the way out of the window, blocking on the
    /// store as GTK's `commit_all_now` does.
    pub fn calendar_commit_now(&self, held: mailrs_sync::calendar_copy::Held) {
        let copy = self.core.calendar_copy();
        if let Err(err) = self.core.runtime().block_on(copy.commit(held)) {
            tracing::warn!(%err, "could not queue a calendar change on the way out");
        }
    }

    /// Takes a held change back on Undo.
    pub async fn calendar_revert(
        &self,
        held: mailrs_sync::calendar_copy::Held,
    ) -> Result<()> {
        let core = Arc::clone(&self.core);
        let copy = core.calendar_copy();
        core.call(async move {
            copy.revert(held)
                .await
                .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// Whether `held` is still the change waiting on its Undo toast.
    pub fn calendar_still_held(&self, held: &mailrs_sync::calendar_copy::Held) -> bool {
        self.core.calendar_copy().still_waiting(held)
    }

    /// Each account's calendars in the sidebar's order, with the ids the
    /// person took off the list, the way GTK's sidebar reads `listed`.
    pub async fn calendar_lists(
        &self,
        accounts: Vec<AccountId>,
    ) -> Result<Vec<mailrs_sync::calendar_copy::Listed>> {
        let core = Arc::clone(&self.core);
        let copy = core.calendar_copy();
        core.call(async move {
            copy.listed(&accounts)
                .await
                .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// The invitations still waiting for the account's answer, for the
    /// calendar sidebar's "Waiting for your answer" list.
    pub async fn calendar_waiting(
        &self,
        accounts: Vec<AccountId>,
        now: mailrs_domain::EpochMillis,
    ) -> Result<Vec<mailrs_sync::Waiting>> {
        let core = Arc::clone(&self.core);
        let invitations = core.invitations();
        core.call(async move {
            invitations
                .waiting_for_answer(&accounts, now)
                .await
                .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// The events on the shown calendars that mention `text`, soonest
    /// first, up to GTK's search limit.
    pub async fn calendar_search(
        &self,
        accounts: Vec<AccountId>,
        text: String,
        from: mailrs_domain::EpochMillis,
    ) -> Result<Vec<mailrs_domain::calendar::Occurrence>> {
        let core = Arc::clone(&self.core);
        let copy = core.calendar_copy();
        core.call(async move {
            copy.search(
                &accounts,
                &text,
                from,
                mailrs_store::calendar::CalendarScope::Shown,
                crate::ui::calendar::SEARCH_LIMIT,
            )
            .await
            .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// How many events the copy holds on a calendar, a series counted
    /// once, for the question before the calendar is deleted.
    pub async fn calendar_event_count(
        &self,
        account_id: AccountId,
        calendar: String,
    ) -> Result<usize> {
        let core = Arc::clone(&self.core);
        let copy = core.calendar_copy();
        core.call(async move {
            copy.event_count(account_id, &calendar)
                .await
                .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// Makes a calendar the account owns, named `name` in `color`.
    pub async fn calendar_new(
        &self,
        account_id: AccountId,
        name: String,
        color: String,
    ) -> Result<()> {
        use mailrs_sync::Permitted;
        let core = Arc::clone(&self.core);
        let copy = core.calendar_copy();
        core.call(async move {
            match copy.new_calendar(account_id, &name, &color).await {
                Ok(Permitted::Done(_)) => Ok(()),
                Ok(Permitted::NeedsPermission) => {
                    anyhow::bail!("the account has not given permission to manage its calendars")
                }
                Err(err) => Err(anyhow::anyhow!(err)),
            }
        })
        .await
    }

    /// Gives one of the account's calendars a new name.
    pub async fn calendar_rename(
        &self,
        account_id: AccountId,
        calendar: String,
        name: String,
    ) -> Result<()> {
        use mailrs_sync::Permitted;
        let core = Arc::clone(&self.core);
        let copy = core.calendar_copy();
        core.call(async move {
            match copy.rename_calendar(account_id, &calendar, &name).await {
                Ok(Permitted::Done(())) => Ok(()),
                Ok(Permitted::NeedsPermission) => {
                    anyhow::bail!("the account has not given permission to manage its calendars")
                }
                Err(err) => Err(anyhow::anyhow!(err)),
            }
        })
        .await
    }

    /// Deletes a calendar the account owns, with every event on it.
    pub async fn calendar_delete(
        &self,
        account_id: AccountId,
        calendar: String,
    ) -> Result<()> {
        use mailrs_sync::Permitted;
        let core = Arc::clone(&self.core);
        let copy = core.calendar_copy();
        core.call(async move {
            match copy.delete_calendar(account_id, &calendar).await {
                Ok(Permitted::Done(())) => Ok(()),
                Ok(Permitted::NeedsPermission) => {
                    anyhow::bail!("the account has not given permission to manage its calendars")
                }
                Err(err) => Err(anyhow::anyhow!(err)),
            }
        })
        .await
    }

    /// Takes a calendar the account does not own off its list.
    pub async fn calendar_unsubscribe(
        &self,
        account_id: AccountId,
        calendar: String,
    ) -> Result<()> {
        use mailrs_sync::Permitted;
        let core = Arc::clone(&self.core);
        let copy = core.calendar_copy();
        core.call(async move {
            match copy.unsubscribe(account_id, &calendar).await {
                Ok(Permitted::Done(())) => Ok(()),
                Ok(Permitted::NeedsPermission) => {
                    anyhow::bail!("the account has not given permission to manage its calendars")
                }
                Err(err) => Err(anyhow::anyhow!(err)),
            }
        })
        .await
    }

    /// Colours a calendar, or gives it back the provider's colour with
    /// `None`.
    pub async fn calendar_recolor(
        &self,
        account_id: AccountId,
        calendar: String,
        color: Option<String>,
    ) -> Result<()> {
        use mailrs_sync::Permitted;
        let core = Arc::clone(&self.core);
        let copy = core.calendar_copy();
        core.call(async move {
            match copy.recolor_calendar(account_id, &calendar, color).await {
                Ok(Permitted::Done(())) => Ok(()),
                Ok(Permitted::NeedsPermission) => {
                    anyhow::bail!("the account has not given permission to manage its calendars")
                }
                Err(err) => Err(anyhow::anyhow!(err)),
            }
        })
        .await
    }

    /// Takes a calendar off the sidebar's list, or puts it back.
    pub async fn calendar_set_listed(
        &self,
        account_id: AccountId,
        calendar: String,
        listed: bool,
    ) -> Result<()> {
        use mailrs_sync::Permitted;
        let core = Arc::clone(&self.core);
        let copy = core.calendar_copy();
        core.call(async move {
            match copy.list_calendar(account_id, &calendar, listed).await {
                Ok(Permitted::Done(())) => Ok(()),
                Ok(Permitted::NeedsPermission) => {
                    anyhow::bail!("the account has not given permission to manage its calendars")
                }
                Err(err) => Err(anyhow::anyhow!(err)),
            }
        })
        .await
    }

    /// Subscribes the account to the calendar published at `typed`.
    pub async fn calendar_subscribe(
        &self,
        account_id: AccountId,
        typed: String,
    ) -> Result<()> {
        use mailrs_sync::Permitted;
        let core = Arc::clone(&self.core);
        let copy = core.calendar_copy();
        core.call(async move {
            match copy.subscribe(account_id, &typed).await {
                Ok(Permitted::Done(_)) => Ok(()),
                Ok(Permitted::NeedsPermission) => {
                    anyhow::bail!("the account has not given permission to manage its calendars")
                }
                Err(err) => Err(anyhow::anyhow!(err)),
            }
        })
        .await
    }

    /// Adds a public holiday calendar to the account's list.
    pub async fn calendar_add_holiday(
        &self,
        account_id: AccountId,
        id: String,
        name: String,
    ) -> Result<()> {
        use mailrs_sync::Permitted;
        let core = Arc::clone(&self.core);
        let copy = core.calendar_copy();
        core.call(async move {
            match copy.add_public(account_id, &id, &name).await {
                Ok(Permitted::Done(())) => Ok(()),
                Ok(Permitted::NeedsPermission) => {
                    anyhow::bail!("the account has not given permission to manage its calendars")
                }
                Err(err) => Err(anyhow::anyhow!(err)),
            }
        })
        .await
    }

    /// Moves every stored conversation from an address into a category
    /// and sorts their future mail there, the way GTK's Categorize Sender
    /// does.
    pub async fn categorize_sender(
        &self,
        account_id: mailrs_domain::AccountId,
        email: String,
        also: Option<String>,
        category: mailrs_domain::Category,
    ) -> Result<mailrs_sync::Categorized> {
        let core = Arc::clone(&self.core);
        let actions = core.actions();
        core.call(async move {
            Ok::<_, std::convert::Infallible>(
                actions
                    .categorize_sender(account_id, &email, also.as_deref(), category)
                    .await,
            )
        })
        .await
    }

    /// The sent draft's recipients the account's address book lacks.
    pub async fn new_recipients(
        &self,
        account_id: mailrs_domain::AccountId,
        recipients: Vec<mailrs_domain::Address>,
    ) -> Result<Vec<mailrs_domain::Address>> {
        let book = Arc::clone(&self.core).contacts();
        self.core
            .call(async move { book.new_recipients(account_id, &recipients).await })
            .await
            .map_err(|err| anyhow::anyhow!(err))
    }

    /// Saves new recipients to the account's address book, the way GTK's
    /// sent toast does, and says what it made.
    pub async fn save_recipients(
        &self,
        account_id: mailrs_domain::AccountId,
        people: Vec<mailrs_domain::Address>,
    ) -> Result<mailrs_sync::contacts::SavedRecipients> {
        let book = Arc::clone(&self.core).contacts();
        match self
            .core
            .call(async move { book.save_recipients(account_id, &people).await })
            .await
            .map_err(|err| anyhow::anyhow!(err))?
        {
            mailrs_sync::Permitted::Done(saved) => Ok(saved),
            mailrs_sync::Permitted::NeedsPermission => {
                anyhow::bail!("the account has not given permission to keep contacts")
            }
        }
    }

    /// Records that the person turned down saving new recipients, so the
    /// sent toast does not offer them again.
    pub async fn decline_recipients(
        &self,
        account_id: mailrs_domain::AccountId,
        emails: Vec<String>,
    ) -> Result<()> {
        let book = Arc::clone(&self.core).contacts();
        self.core
            .call(async move { book.decline_recipients(account_id, &emails).await })
            .await
            .map_err(|err| anyhow::anyhow!(err))
    }

    /// Shows or hides a calendar on the grids, as the sidebar's tick does.
    pub async fn set_calendar_shown(
        &self,
        account_id: AccountId,
        calendar: String,
        shown: bool,
    ) -> Result<()> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            db.write(move |conn| {
                mailrs_store::calendar::set_shown(conn, account_id, &calendar, shown)
            })
            .await
            .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// Every occurrence the accounts' shown calendars hold from `from` to
    /// `to`, series expanded the way the store expands them for GTK.
    pub async fn calendar_occurrences(
        &self,
        accounts: Vec<AccountId>,
        from: mailrs_domain::EpochMillis,
        to: mailrs_domain::EpochMillis,
    ) -> Result<Vec<mailrs_domain::calendar::Occurrence>> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            db.read(move |conn| {
                mailrs_store::calendar::occurrences(
                    conn,
                    &accounts,
                    from,
                    to,
                    mailrs_store::calendar::CalendarScope::Shown,
                )
            })
            .await
            .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// Everything the reminder scheduler needs, read over the same range
    /// and scope the GTK window's check reads.
    pub async fn event_reminders(
        &self,
        now: mailrs_domain::EpochMillis,
    ) -> Result<EventReminders> {
        use crate::event_reminders::plan::{LOOK_AHEAD, LOOK_BACK};
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            db.read(move |conn| {
                let ids: Vec<AccountId> = accounts::list_accounts(conn)?
                    .into_iter()
                    .map(|account| account.id)
                    .collect();
                let occurrences = mailrs_store::calendar::occurrences(
                    conn,
                    &ids,
                    now - LOOK_BACK,
                    now + LOOK_AHEAD,
                    mailrs_store::calendar::CalendarScope::Shown,
                )?;
                let mut calendars = std::collections::HashMap::new();
                for &id in &ids {
                    for calendar in mailrs_store::calendar::calendars(conn, id)? {
                        calendars.insert((id, calendar.id.clone()), calendar);
                    }
                }
                Ok(EventReminders {
                    occurrences,
                    calendars,
                    log: mailrs_store::event_reminders::log(conn)?,
                })
            })
            .await
            .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// Records the reminders a check put up, or kept down, under the
    /// occurrence's end, the way the GTK check does.
    pub async fn mark_event_reminders_shown(
        &self,
        shown: Vec<(mailrs_store::event_reminders::Key, mailrs_domain::EpochMillis)>,
        now: mailrs_domain::EpochMillis,
    ) -> Result<()> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            db.write(move |conn| mailrs_store::event_reminders::mark_shown(conn, &shown, now))
                .await
                .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// Brings a snoozed reminder back at `until`.
    pub async fn snooze_event_reminder(
        &self,
        key: mailrs_store::event_reminders::Key,
        now: mailrs_domain::EpochMillis,
        until: mailrs_domain::EpochMillis,
    ) -> Result<()> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            db.write(move |conn| {
                mailrs_store::event_reminders::snooze(conn, &key, now, until)
            })
            .await
            .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// One event as the store holds it, for a reminder's Join button.
    pub async fn calendar_event(
        &self,
        account_id: AccountId,
        calendar: String,
        id: String,
    ) -> Result<Option<mailrs_domain::calendar::Event>> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            db.read(move |conn| mailrs_store::calendar::event(conn, account_id, &calendar, &id))
                .await
                .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// Answers the invitation an event stands for from the calendar view:
    /// `This` answers that occurrence alone, any other scope the whole
    /// series. The answer goes into the calendar's queue; the caller
    /// pushes it, as GTK's window does.
    pub async fn answer_event(
        &self,
        account_id: AccountId,
        occurrence: mailrs_domain::calendar::Occurrence,
        answer: mailrs_domain::invitation::Answer,
        scope: mailrs_domain::calendar::series::RepeatScope,
        note: Option<String>,
    ) -> Result<mailrs_sync::Permitted<()>> {
        let core = Arc::clone(&self.core);
        let invitations = core.invitations();
        core.call(async move {
            invitations
                .answer_event(account_id, &occurrence, answer, scope, note)
                .await
        })
        .await
    }

    /// Proposes another time for the invitation an event stands for, the
    /// way GTK's event popover does: the invitation is built from the
    /// occurrence, its length kept from the event, and the organizer
    /// decides.
    pub async fn propose_event(
        &self,
        account_id: AccountId,
        occurrence: mailrs_domain::calendar::Occurrence,
        starts_at: mailrs_domain::EpochMillis,
    ) -> Result<mailrs_sync::Told> {
        use mailrs_domain::invitation::When;
        let core = Arc::clone(&self.core);
        let invitations = core.invitations();
        core.call(async move {
            let (invitation, me, scope) = invitations.for_event(account_id, &occurrence).await?;
            let Some(When::At { starts_at: was, ends_at }) = invitation.when else {
                anyhow::bail!("the event has no clock time to propose");
            };
            let length = ends_at.unwrap_or(was + 3_600_000) - was;
            let when = When::At {
                starts_at,
                ends_at: Some(starts_at + length),
            };
            Ok(invitations
                .propose(
                    account_id,
                    &invitation,
                    &me,
                    &when,
                    scope,
                    mailrs_sync::now_millis(),
                )
                .await?)
        })
        .await
    }

    /// Uploads a file the editor attached to an event to the account's
    /// Drive, the way GTK's editor does, counting the bytes as they go
    /// out. An account that has not granted Drive answers
    /// `NeedsPermission` without sending anything.
    pub async fn upload_event_file(
        &self,
        account_id: AccountId,
        file: mailrs_domain::calendar::Attachment,
        sent: Arc<std::sync::atomic::AtomicU64>,
    ) -> Result<mailrs_sync::Permitted<mailrs_domain::calendar::Attachment>> {
        let core = Arc::clone(&self.core);
        let copy = core.calendar_copy();
        core.call(async move {
            copy.upload(account_id, file, sent)
                .await
                .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// Sends the account's queued calendar changes now, for an answer the
    /// calendar view queued, the way GTK's `push_calendar` does.
    pub fn push_calendar(&self, account_id: AccountId) {
        if !self.core.network() {
            return;
        }
        let copy = self.core.calendar_copy();
        self.core.spawn(async move {
            if let Err(err) = copy.send(account_id).await {
                tracing::warn!(
                    account = account_id,
                    %err,
                    "could not send a calendar change made here"
                );
            }
        });
    }

    /// Whether an answer to an invitation on this account reaches its
    /// organizer, as GTK's event popover asks when it opens.
    pub fn organizer_hears(
        &self,
        account_id: AccountId,
        provider: Option<mailrs_domain::Provider>,
    ) -> bool {
        match self.core.account(account_id) {
            Some(sync) => {
                crate::offered::organizer_hears(provider, Some(sync.services()))
            }
            None => crate::offered::organizer_hears(provider, None),
        }
    }

    /// Whether this account can mail the organizer a new time for an event,
    /// as GTK's event popover asks before offering Propose New Time.
    pub fn can_propose(
        &self,
        account_id: AccountId,
        provider: Option<mailrs_domain::Provider>,
    ) -> bool {
        match self.core.account(account_id) {
            Some(sync) => crate::offered::can_propose(provider, Some(sync.services())),
            None => crate::offered::can_propose(provider, None),
        }
    }

    /// The saved replies, in the order GTK's templates menu lists them,
    /// read from the store each time so one saved a moment ago is there.
    pub async fn templates(&self) -> Result<Vec<mailrs_store::templates::Template>> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            db.read(mailrs_store::templates::list)
                .await
                .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// Saves `template` as a new row and gives back its id, or writes it
    /// over the row its id names. A failed write comes back in the
    /// store's own words.
    pub async fn save_template(
        &self,
        template: mailrs_store::templates::Template,
    ) -> Result<i64> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            db.write(move |conn| {
                let id = template.id;
                if id == 0 {
                    mailrs_store::templates::add(conn, &template)
                } else {
                    mailrs_store::templates::update(conn, &template).map(|()| id)
                }
            })
            .await
            .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// Deletes one saved reply, once the question that guards it is
    /// answered.
    pub async fn remove_template(&self, id: i64) -> Result<()> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            db.write(move |conn| mailrs_store::templates::remove(conn, id))
                .await
                .map_err(|err| anyhow::anyhow!(err))
        })
        .await
    }

    /// A blank message from the account the settings prefer, signed the
    /// way GTK's new composer is. `None` when no account sends mail.
    pub async fn new_draft(&self) -> Result<Option<crate::compose::Draft>> {
        let settings = self.settings();
        let accounts = self.accounts().await?;
        let mails: Vec<&mailrs_domain::Account> = accounts
            .iter()
            .filter(|account| {
                mailrs_domain::mail_accounts(std::slice::from_ref(account)).len() == 1
            })
            .collect();
        let preferred = settings.default_account.clone();
        let account = mails
            .iter()
            .find(|account| {
                preferred
                    .as_deref()
                    .is_some_and(|email| email.eq_ignore_ascii_case(&account.email))
            })
            .or_else(|| mails.first());
        let Some(account) = account.copied() else {
            return Ok(None);
        };
        // The account's first identity is Gmail's default address, which is
        // the one a new message goes from, as GTK's `identity` picks it.
        let identities = self.identities().await?;
        let chosen = identities
            .iter()
            .find(|identity| identity.account_id == account.id)
            .cloned();
        let Some(chosen) = chosen else {
            return Ok(None);
        };
        let mut draft = crate::compose::Draft::new(chosen.account_id, chosen.address.clone());
        draft.markdown = crate::compose::with_signature(
            &draft.markdown,
            &crate::compose::expand_signature(&chosen.signature, &draft.from.email),
        );
        draft.html_signature =
            crate::compose::expand_html_signature(&chosen.signature, &draft.from.email);
        Ok(Some(draft))
    }

    /// Saves the draft to its account's Drafts folder, replacing the one
    /// it was opened from, the way GTK's Save Draft does.
    pub async fn save_draft(
        &self,
        draft: crate::compose::Draft,
    ) -> Result<mailrs_sync::SavedDraft> {
        let core = Arc::clone(&self.core);
        let inside = Arc::clone(&core);
        let standard = crate::protection::Standard::default();
        core.call(async move {
            crate::protection::draft::save(&inside, &draft, false, standard)
                .await
                .map_err(|why| anyhow::anyhow!(why))
        })
        .await
    }

    /// The draft behind `message_id`, the way GTK's Edit Draft reads it:
    /// the Gmail draft the message belongs to, called back first when
    /// Send Later holds it, then its bytes read into the composer's
    /// fields. `None` when the message is not a draft or its account is
    /// gone; the error is GTK's toast when the server already sent it,
    /// another app canceled it, or it would not open.
    pub async fn draft_for_edit(
        &self,
        account_id: AccountId,
        message_id: &str,
    ) -> Result<Option<crate::compose::Draft>> {
        let core = Arc::clone(&self.core);
        let Some(sync) = core.account(account_id) else {
            return Ok(None);
        };
        // A thread's other messages have nothing to edit, and the address
        // the draft is written from comes from its account.
        let db = core.db.clone();
        let id = message_id.to_string();
        let found = core
            .call(async move {
                db.read(move |c| {
                    let Some(meta) =
                        messages::by_ids(c, account_id, std::slice::from_ref(&id))?.pop()
                    else {
                        return Ok(None);
                    };
                    if !meta.in_role(Role::Drafts) {
                        return Ok(None);
                    }
                    let in_thread =
                        messages::thread_messages(c, account_id, &meta.thread_id)?.len() > 1;
                    let Some(account) = accounts::account(c, account_id)? else {
                        return Ok(None);
                    };
                    Ok(Some((meta, in_thread, account.email)))
                })
                .await
            })
            .await?;
        let Some((meta, in_thread, email)) = found else {
            return Ok(None);
        };
        let (s, m) = (Arc::clone(&sync), meta.id.clone());
        let mut draft_id = core
            .call(async move { s.draft_id_for(&m).await })
            .await
            .ok()
            .flatten();
        let waiting = match draft_id.clone() {
            Some(id) => {
                let outbox = core.outbox();
                core.call(async move { outbox.find_draft(account_id, &id).await })
                    .await
                    .ok()
                    .flatten()
            }
            None => None,
        };
        // A copy the server holds for Send Later is called back before
        // the composer may touch it, or the server would send it beside
        // whatever the person does here.
        let mut source = meta.id.clone();
        let mut kept_bytes = None;
        let send_at = waiting.as_ref().map(|row| row.send_at);
        if let Some(row) = waiting.filter(|row| row.held.is_some()) {
            let (outbox, id) = (core.outbox(), row.id);
            match core.call(async move { outbox.reopen_held(id).await }).await {
                Ok(Reopened::Free) => {}
                Ok(Reopened::Draft(now)) => {
                    draft_id = now.draft_id.clone();
                    source = now.message_id.clone().unwrap_or(source);
                    kept_bytes = now.raw;
                }
                Ok(Reopened::AlreadySent) => {
                    anyhow::bail!(gettext("The server had already sent this message."));
                }
                Ok(Reopened::Gone) => {
                    anyhow::bail!(gettext(
                        "This message was canceled in another app and is no longer in Drafts."
                    ));
                }
                Ok(Reopened::Locked { notice, .. }) => anyhow::bail!(notice),
                Err(err) => anyhow::bail!(could_not_open(&err)),
            }
        }
        let mut draft = crate::compose::Draft::new(
            account_id,
            mailrs_domain::Address {
                name: None,
                email,
            },
        );
        // Only the message as Gmail holds it carries the Bcc, the reply
        // headers and the bytes of the files, readable or encrypted.
        let raw = match kept_bytes {
            Some(raw) => raw,
            None => {
                let s = Arc::clone(&sync);
                let source = source.clone();
                match core.call(async move { s.raw_message(&source).await }).await {
                    Ok(raw) => raw.as_ref().clone(),
                    Err(err) => anyhow::bail!(could_not_open(&err)),
                }
            }
        };
        if let Err(problem) = crate::protection::draft::reopened(&core, raw, &mut draft).await {
            anyhow::bail!(problem);
        }
        draft.thread_id = in_thread.then_some(meta.thread_id.clone());
        draft.send_at = send_at;
        draft.draft_id = draft_id;
        Ok(Some(draft))
    }

    /// What a reply to or a forward of a loose message starts from: the
    /// message is answered as the account the settings prefer, since no
    /// store holds the thread it came in.
    pub async fn loose_reply_draft(
        &self,
        raw: Vec<u8>,
        path: std::path::PathBuf,
        kind: crate::compose::ReplyKind,
    ) -> Result<Option<crate::compose::Draft>> {
        use crate::open_thread::OpenThread;
        use crate::open_thread::loose::{Loose, Origin};
        let settings = self.settings();
        let accounts = self.accounts().await?;
        let preferred = settings.default_account.clone();
        let account = accounts
            .iter()
            .filter(|account| mailrs_domain::mail_accounts(std::slice::from_ref(account)).len() == 1)
            .find(|account| {
                preferred
                    .as_deref()
                    .is_some_and(|email| email.eq_ignore_ascii_case(&account.email))
            })
            .or_else(|| {
                accounts
                    .iter()
                    .find(|account| mailrs_domain::mail_accounts(std::slice::from_ref(account)).len() == 1)
            });
        let Some(account) = account.cloned() else {
            return Ok(None);
        };
        let parsed = crate::open_thread::loose::parse(&raw);
        let loose = Loose {
            raw: std::sync::Arc::new(raw),
            account_id: account.id,
            has_account: true,
            origin: Origin::File(path),
        };
        let thread = OpenThread::loose(&loose, parsed, vec![account.email.clone()]);
        let Some(answering) = thread.answering(None, kind == crate::compose::ReplyKind::Forward)
        else {
            return Ok(None);
        };
        let mine = vec![mailrs_domain::Address {
            name: None,
            email: account.email.clone(),
        }];
        let mut draft = crate::compose::respond(
            kind,
            account.id,
            &mine,
            &answering.target,
            &answering.text,
            answering.html.as_deref(),
            &answering.thread,
        );
        let template = settings.signature_for(&account.email, &draft.from.email);
        draft.markdown = crate::compose::with_signature(
            &draft.markdown,
            &crate::compose::expand_signature(template, &draft.from.email),
        );
        draft.html_signature = crate::compose::expand_html_signature(template, &draft.from.email);
        draft.encrypt |= answering.secret;
        Ok(Some(draft))
    }

    /// One attachment's bytes, the way GTK's Save As fetches them.
    /// `None` when the account is not connected.
    pub async fn attachment(
        &self,
        account_id: AccountId,
        message_id: &str,
        attachment_id: &str,
    ) -> Result<Option<Vec<u8>>> {
        let core = Arc::clone(&self.core);
        let Some(account) = core.account(account_id) else {
            return Ok(None);
        };
        let (message_id, attachment_id) = (message_id.to_string(), attachment_id.to_string());
        let data = core
            .call_for(account_id, async move {
                account.attachment(&message_id, &attachment_id).await
            })
            .await?;
        Ok(Some(data))
    }

    /// Erases the targets for good. `None` when Gmail wants the delete
    /// permission first, the way the GTK window asks for it then.
    pub async fn erase(&self, targets: &[Target]) -> Result<Option<Outcome>> {
        let core = Arc::clone(&self.core);
        let actions = core.actions();
        let targets = targets.to_vec();
        core.call(async move {
            Ok::<_, anyhow::Error>(actions.erase(&targets).await?.done())
        })
        .await
    }

    /// What one account offers the window: categories, Focused Inbox and
    /// the rest, read off its running services, or everything while it
    /// has not started, the way the GTK window reads them.
    pub fn offers(&self, account_id: AccountId) -> Offers {
        self.core
            .account(account_id)
            .map(|sync| crate::offered::offers_for(Some(sync.services())))
            .unwrap_or(crate::offered::offers_for(None))
    }

    /// What one account's consent left out, the same grants the GTK
    /// window reads for its banner and the invitation card's Grant
    /// Access line.
    pub fn withheld(&self, account_id: AccountId) -> mailrs_sync::Withheld {
        self.core
            .account(account_id)
            .map(|sync| crate::offered::withheld_for(Some(sync.services())))
            .unwrap_or(mailrs_sync::Withheld::NONE)
    }

    /// Unread counts for every mailbox on a sidebar listing `sidebar`
    /// while `shown` is on screen, the numbers the sidebar badges show.
    /// `shown` and the view shape the counts, the way the list feed reads
    /// the on-screen mailbox.
    pub async fn counts(
        &self,
        sidebar: &[Mailbox],
        shown: &Mailbox,
        view: &View,
    ) -> Result<Counts> {
        let core = Arc::clone(&self.core);
        let lists = core.lists();
        let (sidebar, shown, view) = (sidebar.to_vec(), shown.clone(), view.clone());
        core.call(async move { Ok::<_, anyhow::Error>(lists.counts(&sidebar, &shown, &view).await?) })
            .await
    }
    /// An account's labels for the sidebar with the store's own sibling
    /// order, without the ones its IMAP setup hides: the same answers
    /// the GTK sidebar keeps its label rows from.
    pub async fn account_labels(
        &self,
        account_id: AccountId,
    ) -> Result<(Vec<Label>, std::collections::HashMap<String, i64>)> {
        let core = Arc::clone(&self.core);
        let reader = Arc::clone(&core);
        core.call(async move {
            let shown = reader
                .db
                .read(move |c| {
                    let hidden = labels::hidden_ids(c, account_id)?;
                    let positions = labels::positions(c, account_id)?;
                    Ok::<_, mailrs_store::StoreError>((
                        labels::list_labels(c, account_id)?
                            .into_iter()
                            .filter(|l| !hidden.contains(&l.id))
                            .collect::<Vec<_>>(),
                        positions,
                    ))
                })
                .await?;
            Ok::<_, anyhow::Error>(shown)
        })
        .await
    }


    /// The shell's copy of the preferences, read once per sidebar build
    /// from the same file the GTK window opens: the demo's own throwaway
    /// file, or the person's own. Live preferences edits land in Phase 5;
    /// until then the shell rereads at each rebuild.
    pub fn settings(&self) -> crate::settings::Settings {
        crate::settings::Settings::open(&self.settings_path()).settings
    }

    /// The reading text size, which scales the body text on both sides.
    pub fn text_size(&self) -> crate::settings::TextSize {
        self.settings().text_size
    }

    /// Saves a reading text size, so the next open and the GTK window
    /// read it too. The three levels of zoom land on this one setting.
    pub fn set_text_size(&self, size: crate::settings::TextSize) -> Result<()> {
        let path = self.settings_path();
        let mut settings = crate::settings::Settings::open(&path).settings;
        settings.text_size = size;
        settings.save(&path)?;
        Ok(())
    }

    /// The senders whose pictures the reader loads without asking, from
    /// the same store table GTK writes.
    pub async fn image_senders(&self) -> Result<Vec<mailrs_store::image_senders::ImageSender>> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            let list = db.read(mailrs_store::image_senders::list).await?;
            Ok::<_, anyhow::Error>(list)
        })
        .await
    }

    /// Records that pictures from `sender` (or their whole domain) load
    /// without asking, the way the GTK reader's question does.
    pub async fn allow_images_from(&self, sender: String, whole_domain: bool) -> Result<()> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        let now = chrono::Utc::now().timestamp_millis();
        core.call(async move {
            db.write(move |conn| {
                mailrs_store::image_senders::allow(conn, &sender, whole_domain, now)
            })
            .await?;
            Ok::<_, anyhow::Error>(())
        })
        .await
    }

    /// Takes a sender off the allowed-pictures list, so its pictures ask
    /// again, the way GTK's preferences row does.
    pub async fn forget_image_sender(&self, sender: String) -> Result<()> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        core.call(async move {
            db.write(move |conn| mailrs_store::image_senders::forget(conn, &sender))
                .await?;
            Ok::<_, anyhow::Error>(())
        })
        .await
    }

    /// The sync options the engine runs with now, to edit and apply when
    /// Preferences closes, the way GTK's dialog holds them.
    pub fn sync_config(&self) -> mailrs_sync::config::SyncConfig {
        self.core.sync_config()
    }

    /// Applies sync options and restarts the account loops with them.
    pub fn update_sync(&self, sync: mailrs_sync::config::SyncConfig) -> Result<()> {
        self.core.update_sync(sync)
    }

    /// Applies one named preference change, saving it where the GTK
    /// window reads it too, and answers which parts of the window now
    /// show something stale.
    pub fn change_settings(
        &self,
        change: crate::settings::Change,
    ) -> Result<crate::settings::Effects> {
        let path = self.settings_path();
        let mut settings = crate::settings::Settings::open(&path).settings;
        let effects = change.apply(&mut settings);
        settings.save(&path)?;
        Ok(effects)
    }

    /// The width the person dragged a column to, or nothing when it has
    /// never been dragged and the shell's own default stands.
    pub fn column_width(&self, column: crate::settings::MailColumn) -> Option<f32> {
        let settings = self.settings();
        let held = match column {
            crate::settings::MailColumn::Mailboxes => settings.mailbox_width,
            crate::settings::MailColumn::Messages => settings.message_list_width,
        };
        held.map(|width| width as f32)
    }

    /// Saves a dragged column's width, inside the bounds `MailColumn`
    /// keeps, so the next open and the GTK window read it too.
    pub fn set_column_width(&self, column: crate::settings::MailColumn, width: f32) -> Result<()> {
        let (low, high) = column.limits();
        let width = width.round() as i32;
        let path = self.settings_path();
        let mut settings = crate::settings::Settings::open(&path).settings;
        let width = Some(width.clamp(low, high));
        match column {
            crate::settings::MailColumn::Mailboxes => settings.mailbox_width = width,
            crate::settings::MailColumn::Messages => settings.message_list_width = width,
        }
        settings.save(&path)?;
        Ok(())
    }

    /// Where the preferences live: the demo's throwaway folder, or the
    /// person's own file.
    fn settings_path(&self) -> std::path::PathBuf {
        match self.core.demo_folder() {
            Some(folder) if std::env::var_os("MAILRS_SETTINGS").is_none() => {
                folder.join("settings.toml")
            }
            _ => crate::settings::Settings::default_path(),
        }
    }

    /// Tells sync whether the main window is open, so an account looks at
    /// mailboxes other than its inbox less often while only the tray runs.
    pub fn set_window_open(&self, open: bool) {
        self.core.set_window_open(open);
    }

    /// The thread's messages with their bodies, oldest first. A body the
    /// store lacks is fetched through sync, the way the GTK thread run
    /// opens one.
    pub async fn thread_bodies(
        &self,
        account_id: AccountId,
        thread_id: &str,
    ) -> Result<Vec<ReaderBody>> {
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        let sync = core.account(account_id);
        let invitations = core.invitations();
        let thread_id = thread_id.to_string();
        core.call(async move {
            let held = db
                .read(move |c| messages::thread_messages(c, account_id, &thread_id))
                .await?;
            let ids: Vec<String> = held.iter().map(|m| m.id.clone()).collect();
            // Cached snippets are not bodies: a message the window never
            // opened has no cached body yet, so the reader fetches through
            // sync the way the GTK thread run does.
            let fetched = match &sync {
                Some(sync) => {
                    let asked = ids.clone();
                    sync.bodies_with_delivery(&asked, 10).await
                }
                None => Vec::new(),
            };
            let mut cached: std::collections::HashMap<String, Option<MessageBody>> = fetched
                .into_iter()
                .map(|(id, body)| (id, body.ok()))
                .collect();
            // Sync may not be registered yet, or a fetch may fail while the
            // store already holds the body: read what is cached before
            // showing a thread as snippets.
            let missing: Vec<String> = ids
                .iter()
                .filter(|id| cached.get(*id).is_none_or(Option::is_none))
                .cloned()
                .collect();
            if !missing.is_empty() {
                let asked = missing.clone();
                let stored = db
                    .read(move |c| {
                        asked
                            .iter()
                            .map(|id| bodies::peek_body(c, account_id, id))
                            .collect::<std::result::Result<Vec<_>, _>>()
                    })
                    .await
                    .unwrap_or_default();
                for (id, body) in missing.iter().zip(stored) {
                    if let Some(body) = body {
                        cached.insert(id.clone(), Some(body));
                    }
                }
            }
            // Only the sender's own address counts (RFC 8098: a receipt
            // sent anywhere else tells a stranger the mail was opened),
            // and mail from one of the reader's own addresses asks
            // nothing.
            let me = db
                .read(move |c| accounts::account(c, account_id))
                .await
                .ok()
                .flatten()
                .map(|account| account.email)
                .unwrap_or_default();
            // A list the person already left offers no way out again, as
            // GTK hides its strip through `OpenThread::unsubscribed`.
            let left = match held.iter().rev().find_map(|msg| msg.from.as_ref()) {
                Some(from) => {
                    let email = from.email.clone();
                    db.read(move |c| {
                        mailrs_store::unsubscribes::left(c, account_id, &email)
                            .map(|row| row.is_some())
                    })
                    .await
                    .unwrap_or(false)
                }
                None => false,
            };
            let mut bodies = Vec::with_capacity(held.len());
            for msg in &held {
                let body = cached.get(&msg.id).and_then(|b| b.clone());
                let invitation = match body.as_ref().and_then(|b| b.calendar.clone()) {
                    Some(ics) => invitations
                        .open(account_id, &msg.id, &ics, mailrs_sync::now_millis())
                        .await
                        .unwrap_or(None),
                    None => None,
                };
                let mut view = body_view(body.as_ref(), &msg.snippet);
                if left {
                    view.unsubscribe = None;
                }
                let receipt = body.as_ref().and_then(|body| {
                    let to = body.receipt_to.as_deref()?;
                    let from = msg.from.as_ref()?;
                    (to.eq_ignore_ascii_case(&from.email) && !me.eq_ignore_ascii_case(to))
                        .then(|| to.to_string())
                });
                let date = crate::format::full_date(msg.date);
                bodies.push(ReaderBody {
                    from: msg.from.as_ref().map_or("", |a| a.display()).to_string(),
                    subject: msg.subject.clone(),
                    html: view.html,
                    text: view.text,
                    id: msg.id.clone(),
                    unread: msg.is_unread(),
                    flagged: msg.is_flagged(),
                    sender: msg
                        .from
                        .as_ref()
                        .map(|from| from.email.clone())
                        .filter(|email| !email.trim().is_empty()),
                    draft: msg.in_role(Role::Drafts),
                    receipt,
                    unsubscribe: view.unsubscribe,
                    to: msg.to.iter().map(|a| a.email.clone()).collect(),
                    cc: msg.cc.iter().map(|a| a.email.clone()).collect(),
                    // The mark arrives separately, once the engine answers;
                    // the card stays down until then.
                    protection: None,
                    invitation,
                    calendar: body.as_ref().and_then(|body| body.calendar.clone()),
                    strip: view.strip,
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    drawn: view.drawn,
                    date,
                    at: msg.date,
                    provenance: view.provenance,
                });
            }
            Ok::<_, anyhow::Error>(bodies)
        })
        .await
    }

    /// Whether the receipt a message asks for still waits on the person:
    /// nobody answered it, and the mail reached one of the account's
    /// addresses, so a receipt can name it to the sender.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub async fn receipt_open(&self, account_id: AccountId, message_id: String) -> Result<bool> {
        let core = Arc::clone(&self.core);
        let sync = core
            .account(account_id)
            .ok_or_else(|| anyhow::anyhow!("this account is not syncing yet"))?;
        core.call_for(account_id, async move { sync.receipt_open(&message_id).await })
            .await
    }

    /// Sends the receipt a message asks for, or declines it, recording
    /// the answer the way GTK's thread run does.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub async fn answer_receipt(
        &self,
        account_id: AccountId,
        message_id: String,
        send: bool,
    ) -> Result<()> {
        let core = Arc::clone(&self.core);
        let sync = core
            .account(account_id)
            .ok_or_else(|| anyhow::anyhow!("this account is not syncing yet"))?;
        core.call_for(account_id, async move {
            sync.answer_receipt(&message_id, send).await
        })
        .await
    }

    /// One attachment's bytes, fetched through the account's sync. The
    /// inline pictures and, later, Save As both read through here.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub async fn picture(
        &self,
        account_id: AccountId,
        message_id: &str,
        attachment_id: &str,
    ) -> Result<Vec<u8>> {
        let core = Arc::clone(&self.core);
        let sync = core.account(account_id);
        let (message_id, attachment_id) = (message_id.to_string(), attachment_id.to_string());
        core.call(async move {
            let sync = sync.ok_or_else(|| anyhow::anyhow!("no account {account_id}"))?;
            let bytes = sync.attachment(&message_id, &attachment_id).await?;
            Ok::<Vec<u8>, anyhow::Error>(bytes)
        })
        .await
    }

    /// A draft that answers or forwards one message of a thread, signed the
    /// way a new composer is signed. The reply comes from the address the
    /// message was written to, and carries GTK's attribution and quote
    /// folded under two blank lines. `opened` is what an engine cut out of
    /// the message, which is what a reply to an encrypted or signed one
    /// quotes, and a message it opened sealed starts the answer encrypted.
    pub async fn reply_draft(
        &self,
        account_id: AccountId,
        thread_id: &str,
        message_id: &str,
        kind: crate::compose::ReplyKind,
        opened: Option<Arc<OpenedBody>>,
    ) -> Result<crate::compose::Draft> {
        use crate::compose;
        let core = Arc::clone(&self.core);
        let db = core.db.clone();
        let sync = core.account(account_id);
        let mail = sync.as_ref().map(|sync| sync.services().mail.clone());
        let settings = self.settings();
        let thread_id = thread_id.to_string();
        let message_id = message_id.to_string();
        core.call(async move {
            let thread = db
                .read({
                    let thread_id = thread_id.clone();
                    move |c| messages::thread_messages(c, account_id, &thread_id)
                })
                .await?;
            let original = thread
                .iter()
                .find(|message| message.id == message_id)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("no message {message_id} in the thread"))?;
            let body = db
                .read({
                    let message_id = message_id.clone();
                    move |c| bodies::peek_body(c, account_id, &message_id)
                })
                .await?;
            let account_email = db
                .read(move |c| accounts::account(c, account_id))
                .await?
                .map(|account| account.email)
                .ok_or_else(|| anyhow::anyhow!("no account {account_id}"))?;
            let delivered = body
                .as_ref()
                .map(|body| body.provenance.delivery_addresses().to_vec())
                .unwrap_or_default();
            let senders = settings.senders(&account_email);
            let masked =
                |email: &str| mail.as_ref().is_some_and(|mail| mail.is_masked(email) == Some(true));
            let mine = compose::reply_addresses(&senders, &original, &delivered, masked);
            let has_opened = opened.is_some();
            let source = answering(kind, body.as_ref(), opened.as_deref(), &original.snippet);
            let mut draft = compose::respond(
                kind,
                account_id,
                &mine,
                &original,
                &source.text,
                source.html.as_deref(),
                &thread,
            );
            let template = settings.signature_for(&account_email, &draft.from.email);
            draft.markdown = compose::with_signature(
                &draft.markdown,
                &compose::expand_signature(template, &draft.from.email),
            );
            draft.html_signature = compose::expand_html_signature(template, &draft.from.email);
            if matches!(kind, compose::ReplyKind::Forward) {
                // A forward carries the original's files: without their
                // bytes it would send the words and drop every file. An
                // opened message's came with the engine's answer; the rest
                // are fetched through the account.
                if has_opened {
                    for (file, data) in source.held {
                        draft.attachments.push(compose::forwarded_file(
                            file,
                            data,
                            source.html.as_deref(),
                        ));
                    }
                } else {
                    let sync = sync.ok_or_else(|| anyhow::anyhow!("no account {account_id}"))?;
                    let files = body
                        .as_ref()
                        .map(|body| body.attachments.clone())
                        .unwrap_or_default();
                    for file in &files {
                        let Some(id) = file.attachment_id.as_deref() else {
                            continue;
                        };
                        let bytes = sync.attachment(&message_id, id).await?;
                        draft.attachments.push(compose::OutgoingAttachment {
                            filename: file.filename.clone(),
                            mime_type: file.mime_type.clone(),
                            data: compose::FileBytes::from(bytes),
                            content_id: file.content_id.clone(),
                        });
                    }
                }
            }
            // A message that arrived encrypted is answered encrypted.
            draft.encrypt |= source.sealed;
            Ok::<_, anyhow::Error>(draft)
        })
        .await
    }

    /// Queues a draft for sending through the same builder GTK's composer
    /// uses, engines and all: a draft to sign or encrypt takes the engine
    /// path, and the words on every failure are GTK's.
    pub async fn send_draft(&self, draft: crate::compose::Draft) -> Result<SendOutcome> {
        use crate::compose;
        let core = Arc::clone(&self.core);
        let account_id = draft.account_id;
        if core.account(account_id).is_none() {
            anyhow::bail!("that account is not connected")
        }
        // The engine may put a pinentry in front of the person and wait,
        // so this runs outside the call below rather than on a runtime
        // worker with the mail on it.
        let raw = crate::app::sending::raw_for(&core, &draft, None)
            .await
            .map_err(|problem| anyhow::anyhow!(problem))?;
        // Writing the draft down encodes its files, so it happens on a
        // thread of its own rather than the runtime.
        let kept = draft.clone();
        let item = compose::off_thread(move || {
            crate::app::sending::queued(&kept, raw, mailrs_sync::now_millis())
        })
        .await
        .map_err(|problem| {
            anyhow::anyhow!(mailrs_domain::translate::fill(
                &mailrs_domain::translate::gettext("Not sent: {reason}"),
                &[("reason", &problem)],
            ))
        })?;
        let outbox = core.outbox();
        let posted = core.call(async move { outbox.post(item).await }).await?;
        match posted {
            mailrs_sync::Posted::Sent(_) => {
                core.poke(account_id);
                Ok(SendOutcome::Sent)
            }
            mailrs_sync::Posted::Waiting(row) => Ok(SendOutcome::Waiting(row)),
            mailrs_sync::Posted::Refused(problem) => anyhow::bail!("{problem}"),
        }
    }

    /// Tries a waiting outbox row again until it goes out, `attempts`
    /// tries `interval` apart: `true` once it has left, `false` when it
    /// still waits. A row the outbox refuses comes back as an error in
    /// GTK's words, since no further try would send it.
    pub async fn wait_for_sent(
        &self,
        row: i64,
        attempts: u32,
        interval: std::time::Duration,
    ) -> Result<bool> {
        let core = Arc::clone(&self.core);
        let outbox = core.outbox();
        core.call(async move {
            for _ in 0..attempts {
                // Sending drops the row once the message has left.
                if outbox.find(row).await?.is_none() {
                    return Ok::<_, anyhow::Error>(true);
                }
                match outbox.send_one(row).await? {
                    mailrs_sync::Posted::Sent(_) => return Ok(true),
                    mailrs_sync::Posted::Waiting(_) => tokio::time::sleep(interval).await,
                    mailrs_sync::Posted::Refused(problem) => {
                        // Gone between the check and the send means sent.
                        if outbox.find(row).await?.is_none() {
                            return Ok(true);
                        }
                        anyhow::bail!(mailrs_domain::translate::fill(
                            &mailrs_domain::translate::gettext("Not sent: {reason}"),
                            &[("reason", &problem)],
                        ));
                    }
                }
            }
            Ok(false)
        })
        .await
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

    /// Whether the computer has a network, as the core last heard.
    pub fn network(&self) -> bool {
        self.core.network()
    }

    /// Drops the server search a folder listing kept, so the next listing
    /// asks the server again.
    pub fn forget_remote(&self) {
        self.core.forget_remote();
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

    /// What gpg says it is, and what it holds for the addresses the
    /// person sends from, in Preferences' words. A read only: it never
    /// writes the keyring.
    pub async fn pgp_keyring(&self, addresses: Vec<String>) -> Keyring {
        let version = self
            .core
            .gpg(|pgp| Ok(crate::pgp::version(pgp)))
            .await
            .ok()
            .flatten();
        let held = match self.core.gpg(move |pgp| pgp.keys_for(&addresses)).await {
            Ok(held) => crate::pgp::own_keys(&held),
            Err(err) => fill(
                &gettext("gpg could not be asked: {reason}"),
                &[("reason", &err.to_string())],
            ),
        };
        Keyring { version, held }
    }

    /// The S/MIME half of [`Bridge::pgp_keyring`], through gpgsm.
    pub async fn smime_keyring(&self, addresses: Vec<String>) -> Keyring {
        let version = self
            .core
            .gpgsm(|smime| Ok(crate::smime::version(smime)))
            .await
            .ok()
            .flatten();
        let held = match self
            .core
            .gpgsm(move |smime| smime.signing_certificates(&addresses))
            .await
        {
            Ok(held) => crate::smime::own_certificates(&held),
            Err(err) => fill(
                &gettext("gpgsm could not be asked: {reason}"),
                &[("reason", &err.to_string())],
            ),
        };
        Keyring { version, held }
    }

    /// Imports every key or certificate in `bytes` through the engine for
    /// `kind`, the way GTK's Import… does. A failure comes back in GTK's
    /// words, with a wrong passphrase kept apart so the dialog can offer
    /// Try Again.
    pub async fn import_keys(
        &self,
        kind: Kind,
        bytes: Vec<u8>,
    ) -> std::result::Result<Vec<Import>, Failure> {
        match kind {
            Kind::Pgp => self
                .core
                .gpg(move |pgp| Ok(pgp.import(&bytes)))
                .await
                .map_err(|err| Failure::Other(err.to_string()))?
                .map_err(|err| Failure::Other(crate::pgp::explain(&err))),
            Kind::Smime => self
                .core
                .gpgsm(move |smime| Ok(smime.import(&bytes)))
                .await
                .map_err(|err| Failure::Other(err.to_string()))?
                .map_err(|err| match err {
                    SmimeError::WrongPassphrase | SmimeError::NoPassphrase => {
                        Failure::Passphrase(crate::smime::explain(&err))
                    }
                    other => Failure::Other(crate::smime::explain(&other)),
                }),
        }
    }

    /// Checks every account now instead of at its next tick.
    pub fn poke_all(&self) {
        self.core.poke_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo() -> (Arc<Bridge>, AccountId) {
        // The lock is held for the test's whole life by the caller; this
        // only documents the shared resource.
        let bridge = Arc::new(Bridge::open(true).expect("the demo opens"));
        let accounts = futures::executor::block_on(bridge.accounts()).expect("accounts");
        let account = accounts
            .iter()
            .find(|account| account.email == "dana.reyes@example.com")
            .expect("the demo's first account")
            .id;
        // Account syncs start on the runtime after open; a send checks
        // for its sync on the calling thread, so the tests wait for
        // this one's running rather than winning a race.
        for _ in 0..100 {
            if bridge.core.account(account).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(
            bridge.core.account(account).is_some(),
            "the demo's sync started"
        );
        (bridge, account)
    }

    /// Moving the last account up once puts it second to last: the
    /// listing follows the saved order, the way GTK's does.
    #[test]
    fn moving_an_account_up_reorders_the_listing() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let bridge = Arc::new(Bridge::open(true).expect("the demo opens"));
        let emails = || {
            futures::executor::block_on(bridge.accounts())
                .expect("accounts")
                .into_iter()
                .map(|account| account.email)
                .collect::<Vec<_>>()
        };
        let before = emails();
        assert!(before.len() >= 2, "the demo lists accounts");
        let last = before.last().cloned().expect("a last account");
        bridge
            .change_settings(crate::settings::Change::MoveAccount {
                emails: before,
                email: last.clone(),
                step: -1,
            })
            .expect("the move saves");
        let after = emails();
        assert_eq!(after[after.len() - 2], last);
    }

    /// The From row reads every mail account's addresses in the saved
    /// order, Gmail's default first, with the name and signature that go
    /// with each.
    #[::core::prelude::v1::test]
    fn identities_read_each_accounts_addresses_in_the_saved_order() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (bridge, account) = demo();
        let accounts = futures::executor::block_on(bridge.accounts()).expect("accounts");
        let mails = mailrs_domain::mail_accounts(&accounts);
        let emails: Vec<&str> = mails.iter().map(|account| account.email.as_str()).collect();
        let ordered = bridge.settings().ordered(&emails);
        let identities = futures::executor::block_on(bridge.identities()).expect("identities");
        let rows: Vec<&str> = identities
            .iter()
            .map(|identity| identity.account_email.as_str())
            .collect();
        assert_eq!(rows, ordered, "accounts keep their sidebar order");
        assert_eq!(identities.len(), mails.len(), "one address each, so far");
        let first = identities
            .iter()
            .find(|identity| identity.account_id == account)
            .expect("the account's own address");
        assert_eq!(first.address.email, "dana.reyes@example.com");
        assert!(first.default);
        assert!(!first.masks);
        // An address the account reports joins its account's rows, her
        // name and signature with it.
        bridge
            .change_settings(crate::settings::Change::SendAsAddresses {
                account: "dana.reyes@example.com".into(),
                addresses: vec![
                    crate::compose::SendAsAddress {
                        email: "dana.reyes@example.com".into(),
                        name: Some("Dana Reyes".into()),
                        signature: "Dana".into(),
                        default: true,
                        ..Default::default()
                    },
                    crate::compose::SendAsAddress {
                        email: "sales@example.com".into(),
                        name: Some("Sales".into()),
                        signature: "The Sales Desk".into(),
                        default: false,
                        ..Default::default()
                    },
                ],
                at: 0,
            })
            .expect("the addresses save");
        let identities = futures::executor::block_on(bridge.identities()).expect("identities");
        let sales = identities
            .iter()
            .find(|identity| identity.address.email == "sales@example.com")
            .expect("the address Gmail reported");
        assert_eq!(sales.account_id, account);
        assert_eq!(sales.address.name.as_deref(), Some("Sales"));
        assert_eq!(sales.signature, "The Sales Desk");
        assert!(!sales.default);
        let at = identities
            .iter()
            .position(|identity| identity.account_id == account)
            .expect("the account's rows");
        assert!(identities[at].default, "Gmail's default comes first");
    }

    #[::core::prelude::v1::test]
    fn a_reply_answers_the_sender_and_carries_the_quote() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        use crate::compose::ReplyKind;
        let (bridge, account) = demo();
        let draft = futures::executor::block_on(bridge.reply_draft(
            account,
            "t-hike",
            "hike-1",
            ReplyKind::Reply,
            None,
        ))
        .expect("a reply draft");
        assert_eq!(draft.account_id, account);
        assert_eq!(draft.to.len(), 1);
        assert_eq!(draft.to[0].email, "mara.okafor@example.org");
        assert!(draft.subject.starts_with("Re: "), "{}", draft.subject);
        let quoted = draft.quoted.clone().expect("a quote");
        assert!(quoted.contains("wrote:"), "{quoted}");
        assert!(draft.in_reply_to.is_some(), "the reply names the message it answers");
        // The demo has no signature saved for the address, so the body is
        // the two blank lines the writer starts on.
        assert!(draft.markdown.trim().is_empty(), "{}", draft.markdown);
    }

    #[::core::prelude::v1::test]
    fn a_forward_carries_the_original_under_a_fwd_subject() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        use crate::compose::ReplyKind;
        let (bridge, account) = demo();
        let draft = futures::executor::block_on(bridge.reply_draft(
            account,
            "t-hike",
            "hike-1",
            ReplyKind::Forward,
            None,
        ))
        .expect("a forward draft");
        assert_eq!(draft.account_id, account);
        assert!(draft.subject.starts_with("Fwd: "), "{}", draft.subject);
        assert!(
            draft.forwarded.is_some(),
            "the forward carries the original"
        );
        assert!(draft.to.is_empty(), "a forward starts with no recipients");
    }

    /// A draft's message opens as the draft Gmail holds: the people,
    /// subject and words are the ones saved, and its draft id comes
    /// along. A message outside Drafts opens nothing, as GTK's Edit
    /// Draft offers nothing.
    #[::core::prelude::v1::test]
    fn a_draft_message_opens_as_the_draft_it_was_saved_as() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (bridge, _) = demo();
        let account = futures::executor::block_on(bridge.accounts())
            .expect("accounts")
            .into_iter()
            .find(|account| account.email == "dana@fernwood.example")
            .expect("the demo's draft account")
            .id;
        for _ in 0..100 {
            if bridge.core.account(account).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(
            bridge.core.account(account).is_some(),
            "the account's sync started"
        );
        let draft = futures::executor::block_on(bridge.draft_for_edit(account, "draft-1"))
            .expect("the draft opens")
            .expect("a draft message opens");
        assert_eq!(draft.account_id, account);
        assert_eq!(
            draft.to.iter().map(|a| a.email.as_str()).collect::<Vec<_>>(),
            ["priya@fernwood.example"]
        );
        assert_eq!(draft.subject, "Estimate check");
        assert!(
            draft.markdown.contains("I went through Jonas's numbers"),
            "{}",
            draft.markdown
        );
        assert_eq!(draft.draft_id.as_deref(), Some("demo-draft"));
        let nothing = futures::executor::block_on(bridge.draft_for_edit(account, "invoice-1"))
            .expect("nothing goes wrong");
        assert!(nothing.is_none(), "a sent message has no draft");
    }

    #[::core::prelude::v1::test]
    fn a_draft_leaves_through_the_outbox() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        use mailrs_domain::Address;
        let (bridge, account) = demo();
        let email = futures::executor::block_on(bridge.accounts())
            .expect("accounts")
            .into_iter()
            .find(|a| a.id == account)
            .map(|a| a.email)
            .expect("the account");
        let mut draft = crate::compose::Draft::new(
            account,
            Address {
                name: None,
                email: email.clone(),
            },
        );
        draft.to = vec![Address {
            name: None,
            email: email.clone(),
        }];
        draft.subject = "A test".into();
        draft.markdown = "Body of the test.".into();
        let outcome = futures::executor::block_on(bridge.send_draft(draft)).expect("sent");
        assert_eq!(outcome, SendOutcome::Sent);
    }

    #[::core::prelude::v1::test]
    fn an_encrypted_draft_with_a_blind_copy_is_refused_in_gtk_words() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        use mailrs_domain::Address;
        let (bridge, account) = demo();
        let mut draft = crate::compose::Draft::new(
            account,
            Address {
                name: None,
                email: "dana.reyes@example.com".into(),
            },
        );
        draft.to = vec![Address {
            name: None,
            email: "mara.okafor@example.org".into(),
        }];
        draft.bcc = vec![Address {
            name: None,
            email: "hidden@example.org".into(),
        }];
        draft.encrypt = true;
        draft.standard = crate::protection::Standard::Smime;
        // No keyring is touched: the blind copy is refused before any
        // engine runs.
        let err = futures::executor::block_on(bridge.send_draft(draft)).expect_err("refused");
        assert!(
            err.to_string().starts_with("Not encrypted, so not sent: "),
            "{err:?}"
        );
    }

    #[::core::prelude::v1::test]
    fn a_waiting_row_is_polled_until_it_goes_out() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        use mailrs_domain::Address;
        use std::time::Duration;
        let (bridge, account) = demo();
        assert!(bridge.core.set_demo_offline(account, true));
        let mut draft = crate::compose::Draft::new(
            account,
            Address {
                name: None,
                email: "dana.reyes@example.com".into(),
            },
        );
        draft.to = vec![Address {
            name: None,
            email: "mara.okafor@example.org".into(),
        }];
        draft.subject = "Waiting test".into();
        draft.markdown = "Body of the test.".into();
        let row = match futures::executor::block_on(bridge.send_draft(draft)).expect("queued") {
            SendOutcome::Waiting(row) => row,
            SendOutcome::Sent => panic!("offline, the message must wait"),
        };
        let waiting =
            futures::executor::block_on(bridge.wait_for_sent(row, 2, Duration::from_millis(5)))
                .expect("polled");
        assert!(!waiting, "offline, the row still waits");
        assert!(bridge.core.set_demo_offline(account, false));
        let sent =
            futures::executor::block_on(bridge.wait_for_sent(row, 10, Duration::from_millis(20)))
                .expect("polled");
        assert!(sent, "back online, the row goes out");
    }

    #[::core::prelude::v1::test]
    fn saved_replies_come_back_in_name_order() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (bridge, _) = demo();
        for name in ["Zebra thanks", "Apple welcome"] {
            futures::executor::block_on(bridge.core.db.write(move |conn| {
                mailrs_store::templates::add(
                    conn,
                    &mailrs_store::templates::Template {
                        id: 0,
                        name: name.to_string(),
                        subject: "Welcome".to_string(),
                        markdown: "Hi {{first_name}},".to_string(),
                    },
                )
            }))
            .expect("the template saves");
        }
        let listed = futures::executor::block_on(bridge.templates()).expect("the templates");
        let names: Vec<&str> = listed.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["Apple welcome", "Zebra thanks"]);
    }

    /// The Preferences page writes through the bridge: a new template
    /// joins the list the composer reads, an edit lands under the same
    /// id, and a delete takes it away.
    #[::core::prelude::v1::test]
    fn saved_replies_can_be_made_changed_and_deleted() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (bridge, _) = demo();
        let made = futures::executor::block_on(bridge.save_template(
            mailrs_store::templates::Template {
                id: 0,
                name: "Sailing plans".to_string(),
                subject: "The boat".to_string(),
                markdown: "Hi {{first_name}},".to_string(),
            },
        ))
        .expect("the template saves");
        let saved = futures::executor::block_on(bridge.templates())
            .expect("the templates")
            .into_iter()
            .find(|template| template.id == made)
            .expect("the new template is listed");
        assert_eq!(saved.subject, "The boat");

        futures::executor::block_on(bridge.save_template(mailrs_store::templates::Template {
            id: made,
            name: "Sailing plans".to_string(),
            subject: "The boat".to_string(),
            markdown: "Hello {{name}},".to_string(),
        }))
        .expect("the template updates");
        let changed = futures::executor::block_on(bridge.templates())
            .expect("the templates")
            .into_iter()
            .find(|template| template.id == made)
            .expect("the changed template is listed");
        assert_eq!(changed.markdown, "Hello {{name}},");

        futures::executor::block_on(bridge.remove_template(made)).expect("the template goes");
        assert!(
            futures::executor::block_on(bridge.templates())
                .expect("the templates")
                .iter()
                .all(|template| template.id != made),
            "the deleted template is gone"
        );
    }

    #[::core::prelude::v1::test]
    fn a_message_saves_as_the_eml_other_programs_read() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (bridge, account) = demo();
        let bodies = futures::executor::block_on(bridge.thread_bodies(account, "t-hike"))
            .expect("the demo's thread");
        let newest = bodies.last().expect("a message");
        let folder = std::env::temp_dir().join(format!("penguin-source-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("a folder");
        let path = folder.join("saved.eml");
        futures::executor::block_on(bridge.save_message(account, &newest.id, path.clone()))
            .expect("the message saves");
        let written = std::fs::read(&path).expect("the file");
        let text = String::from_utf8_lossy(&written);
        assert!(text.starts_with("Subject:"), "{}", &text[..40.min(text.len())]);
        assert!(
            text.contains("\r\n") || text.contains('\n'),
            "the file keeps the message's own line endings"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A picture the body draws is not a row; a file that only carries a
    /// Content-ID is, because Apple Mail and Outlook put one on files they
    /// mean you to save.
    #[::core::prelude::v1::test]
    fn the_strip_keeps_a_file_whose_content_id_the_body_does_not_draw() {
        use mailrs_domain::{Attachment, MessageBody};

        fn file(filename: &str, content_id: Option<&str>) -> Attachment {
            Attachment {
                part_id: "2".to_string(),
                filename: filename.to_string(),
                mime_type: "image/png".to_string(),
                size: 1_024,
                attachment_id: Some(format!("{filename}-att")),
                content_id: content_id.map(str::to_string),
            }
        }

        let mut body = MessageBody {
            html: Some(r#"<img src="cid:poster@example">"#.to_string()),
            attachments: vec![
                file("poster.png", Some("poster@example")),
                file("invoice.png", Some("invoice@example")),
                file("notes.txt", None),
            ],
            ..MessageBody::default()
        };
        let rows: Vec<(usize, String)> = strip_rows(&body)
            .into_iter()
            .map(|row| (row.index, row.file.filename))
            .collect();
        assert_eq!(
            rows,
            [(1, "invoice.png".to_string()), (2, "notes.txt".to_string())],
            "the picture the body draws has no row, and each row keeps its place"
        );

        body.html = Some("<p>Two files for you.</p>".to_string());
        assert_eq!(
            strip_rows(&body).len(),
            3,
            "a Content-ID alone is not a picture the body draws"
        );
    }

    /// An engine's answer becomes the message the reader draws: the words
    /// that were inside, and its files at the places its own list gives
    /// them.
    #[::core::prelude::v1::test]
    fn an_opened_message_is_drawn_from_the_body_the_engine_cut_out() {
        use mailrs_domain::{Attachment, MessageBody};

        fn file(filename: &str, content_id: Option<&str>) -> Attachment {
            Attachment {
                part_id: format!("part-{filename}"),
                filename: filename.to_string(),
                mime_type: "image/png".to_string(),
                size: 4,
                attachment_id: None,
                content_id: content_id.map(str::to_string),
            }
        }

        let mut shown = ReaderBody {
            text: "-----BEGIN PGP MESSAGE-----".to_string(),
            ..ReaderBody::default()
        };
        let opened = OpenedBody {
            body: MessageBody {
                html: Some(r#"<p>Meet at six.</p><img src="cid:poster@example">"#.to_string()),
                text: Some("Meet at six.".to_string()),
                attachments: vec![
                    file("poster.png", Some("poster@example")),
                    file("plans.txt", None),
                ],
                ..MessageBody::default()
            },
            files: vec![b"png!".to_vec(), b"six\n".to_vec()],
            sealed: true,
        };
        shown.show_opened(&opened);
        assert_eq!(
            shown.html.as_deref(),
            Some(r#"<p>Meet at six.</p><img src="cid:poster@example">"#)
        );
        assert_eq!(shown.text, "Meet at six.");
        let rows: Vec<(usize, &str)> = shown
            .strip
            .iter()
            .map(|row| (row.index, row.file.filename.as_str()))
            .collect();
        assert_eq!(
            rows,
            [(1, "plans.txt")],
            "the file keeps its place in the message's own list"
        );
        assert_eq!(opened.bytes(1), Some(b"six\n".as_slice()));
    }

    /// A reply to a message an engine opened quotes the opened words and
    /// starts encrypted; a forward carries the opened files' own bytes.
    #[::core::prelude::v1::test]
    fn an_answer_reads_the_body_the_engine_opened() {
        use crate::compose::ReplyKind;
        use mailrs_domain::{Attachment, MessageBody};

        let opened = OpenedBody {
            body: MessageBody {
                html: Some("<p>Inside</p>".to_string()),
                text: Some("Inside".to_string()),
                attachments: vec![Attachment {
                    part_id: "2".to_string(),
                    filename: "plans.txt".to_string(),
                    mime_type: "text/plain".to_string(),
                    size: 4,
                    attachment_id: None,
                    content_id: None,
                }],
                ..MessageBody::default()
            },
            files: vec![b"six\n".to_vec()],
            sealed: true,
        };
        let reply = answering(ReplyKind::Reply, None, Some(&opened), "ciphertext");
        assert_eq!(reply.text, "Inside", "the reply quotes the opened words");
        assert!(reply.held.is_empty(), "a reply carries no files");
        assert!(reply.sealed, "the answer to a sealed message starts sealed");

        let forward = answering(ReplyKind::Forward, None, Some(&opened), "ciphertext");
        assert_eq!(forward.html.as_deref(), Some("<p>Inside</p>"));
        assert_eq!(forward.held.len(), 1);
        assert_eq!(forward.held[0].0.filename, "plans.txt");
        assert_eq!(forward.held[0].1, b"six\n");

        // A message no engine opened keeps what the store holds.
        let plain = answering(
            ReplyKind::Reply,
            Some(&MessageBody {
                text: Some("Arrived".to_string()),
                ..MessageBody::default()
            }),
            None,
            "snippet",
        );
        assert_eq!(plain.text, "Arrived");
        assert!(!plain.sealed);
    }

    #[::core::prelude::v1::test]
    fn the_demo_poster_keeps_out_of_the_attachment_strip() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (bridge, account) = demo();
        let bodies = futures::executor::block_on(bridge.thread_bodies(account, "t-arts"))
            .expect("the demo's thread");
        let body = bodies.first().expect("the poster message");
        assert!(
            body.html.as_deref().is_some_and(|html| html.contains("cid:")),
            "the sample draws a picture"
        );
        assert!(
            body.strip.iter().all(|row| row.file.content_id.is_none()),
            "the picture the body draws has no row"
        );
        let listed: Vec<&str> = body
            .strip
            .iter()
            .map(|row| row.file.filename.as_str())
            .collect();
        assert_eq!(listed, ["autumn-programme.pdf", "dock-concerts.pdf"]);
    }

    #[::core::prelude::v1::test]
    fn a_left_list_hides_its_unsubscribe_strip() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (bridge, account) = demo();
        let before = futures::executor::block_on(bridge.thread_bodies(account, "t-sale"))
            .expect("the demo's thread");
        assert!(
            before.first().is_some_and(|body| body.unsubscribe.is_some()),
            "Linden Books offers a way out before it is left"
        );
        futures::executor::block_on(bridge.left_list(
            account,
            "offers@lindenbooks.example",
            mailrs_store::unsubscribes::How::Page,
        ))
        .expect("the left list is kept");
        let after = futures::executor::block_on(bridge.thread_bodies(account, "t-sale"))
            .expect("the demo's thread");
        assert!(
            after.first().is_some_and(|body| body.unsubscribe.is_none()),
            "the strip stays gone once the store holds the left list"
        );
    }

    #[::core::prelude::v1::test]
    fn a_dragged_column_width_is_kept_and_bounded() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        use crate::settings::MailColumn;
        let (bridge, _) = demo();
        assert_eq!(bridge.column_width(MailColumn::Mailboxes), None);
        bridge
            .set_column_width(MailColumn::Mailboxes, 20_000.0)
            .expect("the width saves");
        assert_eq!(
            bridge.column_width(MailColumn::Mailboxes),
            Some(480.),
            "a width past the right bound lands on it"
        );
        bridge
            .set_column_width(MailColumn::Messages, 310.5)
            .expect("the width saves");
        assert_eq!(
            bridge.column_width(MailColumn::Messages),
            Some(311.),
            "the width rounds to the points the settings hold"
        );
    }

    /// A file's event lands on a writable calendar, the way the
    /// preview's Add to Calendar does.
    #[::core::prelude::v1::test]
    fn an_ics_event_lands_on_a_calendar() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (bridge, account) = demo();
        let calendars = futures::executor::block_on(bridge.calendars(vec![account]))
            .expect("calendars");
        let targets = crate::open_thread::targets_of(
            account,
            calendars.into_iter().map(|(_, calendar)| calendar).collect(),
            None,
        );
        let target = targets
            .first()
            .expect("the demo keeps a writable calendar");
        let events = mailrs_domain::invitation::read_all(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:probe-1@example\r\nDTSTART:20261207T090000Z\r\nSUMMARY:Probe landing\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        );
        assert_eq!(events.len(), 1, "the sample parses to one event");
        let added = futures::executor::block_on(bridge.import_invitations(
            target.account_id,
            target.calendar.clone(),
            events,
        ))
        .expect("the import writes");
        let mailrs_sync::Permitted::Done(added) = added else {
            panic!("the import is allowed");
        };
        assert_eq!(added.spots.len(), 1, "the event lands");
        assert_eq!(added.skipped, 0, "nothing is left out");
    }

    /// New recipients are offered once, saved on Save, and never
    /// offered again after a decline.
    #[::core::prelude::v1::test]
    fn new_recipients_save_and_decline() {
        use mailrs_domain::Address;
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (bridge, account) = demo();
        let person = Address {
            name: Some("Probe Contact".to_string()),
            email: "probe.contact@example.org".to_string(),
        };
        let offered =
            futures::executor::block_on(bridge.new_recipients(account, vec![person.clone()]))
                .expect("the book answers");
        assert!(
            offered.iter().any(|found| found.email == person.email),
            "a stranger is offered"
        );
        let saved = futures::executor::block_on(
            bridge.save_recipients(account, vec![person.clone()]),
        )
        .expect("the book saves");
        assert!(
            saved.saved.iter().any(|kept| kept.emails.iter().any(|kept| kept == &person.email)),
            "Save keeps them"
        );
        let again =
            futures::executor::block_on(bridge.new_recipients(account, vec![person.clone()]))
                .expect("the book answers");
        assert!(
            !again.iter().any(|found| found.email == person.email),
            "a saved contact is not offered again"
        );
        let other = Address {
            name: None,
            email: "probe.other@example.org".to_string(),
        };
        futures::executor::block_on(bridge.decline_recipients(
            account,
            vec![other.email.clone()],
        ))
        .expect("the book records declines");
        let declined =
            futures::executor::block_on(bridge.new_recipients(account, vec![other]))
                .expect("the book answers");
        assert!(declined.is_empty(), "a declined address is not offered again");
    }

    /// Flipping an account's contacts writes the setting and reads or
    /// forgets its address book.
    #[::core::prelude::v1::test]
    fn account_contacts_flip_reads_and_forgets() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (bridge, _account) = demo();
        let email = "dana.reyes@example.com".to_string();
        assert!(!bridge.settings().reads_contacts(&email));
        let on = futures::executor::block_on(bridge.set_account_contacts(email.clone(), true));
        match on {
            Ok(on) => {
                assert!(on, "the switch stays on");
                let off =
                    futures::executor::block_on(bridge.set_account_contacts(email.clone(), false))
                        .expect("switching off writes");
                assert!(!off, "the switch goes back off");
                assert!(!bridge.settings().reads_contacts(&email));
            }
            Err(err) => {
                assert!(
                    err.to_string().contains("access"),
                    "a demo without contacts access says so: {err}"
                );
            }
        }
    }

    /// A rule the form builds saves through the bridge on an account
    /// whose server takes rules.
    #[::core::prelude::v1::test]
    fn a_built_rule_saves() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (bridge, account) = demo();
        let built = crate::rules::RuleForm {
            from: "news@example.com".to_string(),
            to: String::new(),
            subject: String::new(),
            has_words: String::new(),
            not_words: String::new(),
            has_attachment: false,
            skip_inbox: true,
            mark_read: false,
            star: false,
            label: None,
            never_spam: false,
            trash: false,
        };
        let filter = built
            .filter_keeping(&crate::rules::Unshown::default())
            .expect("from plus skip is a rule");
        let saved = futures::executor::block_on(bridge.rule_add(account, filter));
        match saved {
            Ok(mailrs_sync::Permitted::Done(_)) => {}
            Ok(mailrs_sync::Permitted::NeedsPermission) => {
                panic!("the demo grants settings")
            }
            Err(err) => panic!("the demo takes rules: {err}"),
        }
        let read = futures::executor::block_on(bridge.rule_list(account)).expect("rules read");
        assert!(
            read.rules.iter().any(|rule| rule
                .criteria
                .from
                .as_deref()
                .is_some_and(|from| from.contains("news@example.com"))),
            "the added rule lists back"
        );
    }

    #[::core::prelude::v1::test]
    fn a_server_search_answers() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (bridge, _) = demo();
        let accounts = futures::executor::block_on(bridge.accounts()).expect("accounts");
        let scope = Scope::of_mail_accounts(&accounts);
        let view = View::default();
        let found = futures::executor::block_on(bridge.server_search(
            "saturday",
            &scope,
            view.clone(),
            Stop::default(),
        ))
        .expect("the servers answer");
        assert!(
            !found.rows.is_empty(),
            "the demo's Saturday mail comes back from the servers"
        );
    }

    #[::core::prelude::v1::test]
    fn a_missing_row_counts_as_sent() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        use std::time::Duration;
        let (bridge, _) = demo();
        let sent = futures::executor::block_on(bridge.wait_for_sent(
            i64::MAX,
            1,
            Duration::from_millis(1),
        ))
        .expect("polled");
        assert!(sent, "no row waits under an unknown id");
    }
    #[::core::prelude::v1::test]
    fn the_demo_holds_what_a_reminder_check_reads() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let bridge = Arc::new(Bridge::open(true).expect("the demo opens"));
        let now = mailrs_sync::now_millis();
        let read =
            futures::executor::block_on(bridge.event_reminders(now)).expect("the reminder read");
        assert!(
            !read.occurrences.is_empty(),
            "the demo's shown calendars hold events around now"
        );
        let accounts: std::collections::HashSet<AccountId> =
            read.calendars.keys().map(|(account, _)| *account).collect();
        assert!(
            accounts.len() >= 2,
            "every demo mail account's calendars ride along"
        );
        for occurrence in &read.occurrences {
            assert!(
                read.calendars
                    .contains_key(&(occurrence.account_id, occurrence.event.calendar.clone())),
                "each occurrence's calendar is one the read brought"
            );
        }
        assert!(
            read.log.is_empty(),
            "a fresh demo has put no reminder up yet"
        );
    }

    /// A GnuPG home under a temp directory, which the bridge's gpg and
    /// gpgsm run against while it lives, so no test reads or writes the
    /// keyring of whoever runs it. `GNUPGHOME` is process-wide; every
    /// demo test holds `DEMO_TEST_LOCK`, and this puts back what it found
    /// even after a panic.
    struct Home {
        dir: tempfile::TempDir,
        previous: Option<std::ffi::OsString>,
    }

    impl Home {
        fn new() -> Home {
            let dir = tempfile::tempdir().expect("a temp directory");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
                    .expect("chmod");
            }
            // gpg-agent asks through a pinentry, and a test must never put
            // a window on somebody's screen.
            std::fs::write(
                dir.path().join("gpg-agent.conf"),
                "pinentry-program /bin/false\n",
            )
            .expect("write");
            let previous = std::env::var_os("GNUPGHOME");
            // SAFETY: the demo tests take DEMO_TEST_LOCK, and every test
            // here that runs gpg without a home of its own is one of them.
            unsafe { std::env::set_var("GNUPGHOME", dir.path()) };
            Home { dir, previous }
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            // SAFETY: as in `new`.
            match &self.previous {
                Some(value) => unsafe { std::env::set_var("GNUPGHOME", value) },
                None => unsafe { std::env::remove_var("GNUPGHOME") },
            }
            // The agent gpg started holds sockets under the temp
            // directory, and killing it leaves nothing running once it
            // goes.
            let _ = std::process::Command::new("gpgconf")
                .arg("--homedir")
                .arg(self.dir.path())
                .args(["--kill", "all"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }

    /// gpg's version and the addresses it holds keys for reach the
    /// Encryption page in GTK's words.
    #[::core::prelude::v1::test]
    fn the_keyring_read_names_the_addresses_gpg_holds() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let Ok(gpg) = mailrs_pgp::Pgp::find() else {
            eprintln!("skipping: no gpg on PATH, so no keyring can be read");
            return;
        };
        let home = Home::new();
        let made = std::process::Command::new(gpg.program())
            .args(["--batch", "--no-tty", "--homedir"])
            .arg(home.dir.path())
            .args([
                "--passphrase",
                "",
                "--quick-generate-key",
                "Probe Key <probe@example.test>",
                "future-default",
                "default",
                "0",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("gpg runs");
        assert!(made.success(), "gpg could not make a test key");
        let bridge = Arc::new(Bridge::open(true).expect("the demo opens"));
        let ring = futures::executor::block_on(bridge.pgp_keyring(vec![
            "probe@example.test".to_string(),
            "absent@example.test".to_string(),
        ]));
        assert!(ring.version.is_some(), "gpg reports its version");
        assert!(ring.held.contains("probe@example.test"), "{}", ring.held);
        assert!(ring.held.contains("absent@example.test"), "{}", ring.held);
    }

    /// The release key in the repository imports into a keyring of the
    /// test's own, reads back as already there the second time, and a
    /// file that holds no key fails in GTK's words.
    #[::core::prelude::v1::test]
    fn a_key_import_reports_what_came_in() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if mailrs_pgp::Pgp::find().is_err() {
            eprintln!("skipping: no gpg on PATH, so nothing can be imported");
            return;
        }
        let _home = Home::new();
        let bridge = Arc::new(Bridge::open(true).expect("the demo opens"));
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../packaging/apt/penguin-mail-archive-keyring.asc");
        let key = std::fs::read(path).expect("the repository's release key");
        let first = futures::executor::block_on(bridge.import_keys(Kind::Pgp, key.clone()))
            .expect("gpg takes the release key");
        assert_eq!(first.len(), 1, "the file holds one key");
        assert_eq!(first[0].change, mailrs_pgp::gnupg::Change::New);
        assert!(!first[0].secret, "a public key");
        let again = futures::executor::block_on(bridge.import_keys(Kind::Pgp, key))
            .expect("gpg reads the same key again");
        assert_eq!(again[0].change, mailrs_pgp::gnupg::Change::Unchanged);
        let refused =
            futures::executor::block_on(bridge.import_keys(Kind::Pgp, b"not a key".to_vec()))
                .expect_err("garbage is not a key");
        assert!(matches!(refused, Failure::Other(_)), "{refused:?}");
        if bridge.has_gpgsm() {
            let refused = futures::executor::block_on(
                bridge.import_keys(Kind::Smime, b"not a certificate".to_vec()),
            )
            .expect_err("garbage is not a certificate");
            assert!(matches!(refused, Failure::Other(_)), "{refused:?}");
        }
    }
}
