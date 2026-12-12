//! The GPUI shell's mail window. Three panes: mailbox list, message
//! list, and reader. Commands run on GPUI background tasks and apply on
//! the UI thread; a late answer for a mailbox no longer on screen is
//! dropped. One feed task relists while the window is open.

use std::cell::RefCell;
#[cfg(target_os = "macos")]
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::*;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::list::{List, ListDelegate, ListItem, ListState};
use gpui_kit::component::progress::Progress;
use gpui_kit::{ScrollDelta, ScrollEvent};
use gpui_kit::component::IndexPath;
use gpui_kit::component::label::Label as UiLabel;
#[cfg(not(target_os = "macos"))]
use gpui_kit::component::text::TextView;
use gpui_kit::*;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::ClipboardItem;
use gpui_kit::component::Disableable;
use gpui_kit::component::IconName;
use gpui_kit::component::StyledExt;
use gpui_kit::component::dialog::{AlertDialog, DialogFooter};
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
#[cfg(target_os = "macos")]
use gpui_webview::WebView;

use mailrs_domain::translate::{fill, fill_plural, gettext};
use mailrs_domain::{
    Account, AccountId, Category, FlagColor, Folder, Label, ListFilter, SmartMailbox, ThreadSummary,
};
use mailrs_mcp::MailId;
use mailrs_sync::mailbox::Standard;
use mailrs_sync::{
    Counts, History, Loaded, MailAction, Mailbox, MovedFrom, Offers, Scope, Stop, TriageAction,
    View, now_millis,
};
use crate::settings::Choice as _;
use crate::update::{self, Blockers, Restart, State, Updater};
use crate::ui::list_feed::{Coalesce, ListFeed, Named, Refresh, Splice, Ticket};
use crate::ui::window::done_message;
use crate::ui::window::message_menu::{self, Item};
use crate::tray::{AccountUnread, release_notes_label};
#[cfg(target_os = "linux")]
use crate::tray::{MailTray, TrayCommand};
#[cfg(target_os = "linux")]
use ksni::TrayMethods as _;
use std::time::Duration;
use chrono::{Datelike as _, Timelike as _, TimeZone as _};
use crate::event_reminders::notice;
use crate::event_reminders::plan::{self, Due, SNOOZE};
use mailrs_store::event_reminders::Key;

/// Waits for a burst of change events before refreshing, the way the GTK
/// listing run does.
const COALESCE: Duration = Duration::from_millis(150);

/// Runs the reminder check once for the process: a detached window
/// builds a second shell, and two loops would post and record twice.
static REMINDERS_STARTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

use super::bridge::{Bridge, Keyring, ReaderBody, SendOutcome};
use super::find::{count_matches, plain_text, Find, FindPlace};
use crate::ui::key_import::{self, Kind, Report};
use crate::ui::sidebar::tree;

/// How long an installed update waits for sync or Undo Send before it
/// looks again, as GTK's window does.
const RETRY_RESTART: Duration = Duration::from_secs(10);

/// The first timed update check waits for the app to settle after it
/// starts, as GTK's window does.
const FIRST_UPDATE_CHECK: Duration = Duration::from_secs(5 * 60);
/// How often the timer looks at the clock. The check itself runs once a
/// day; see `update::due`.
const UPDATE_TICK: Duration = Duration::from_secs(60 * 60);

/// How long the composer waits for typing to settle before it reads the
/// keyring, as GTK's composer does, so an address typed letter by letter
/// asks once.
const KEY_PAUSE: Duration = Duration::from_millis(400);

/// Runs the daily update check once for the process: a detached window
/// builds a second shell, and two timers would ask GitHub twice.
static UPDATE_CHECKS_STARTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// What the Startup page offers for one update state: the button's words,
/// whether it acts, the line beside it, and a failure's log.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UpdateEntry {
    label: String,
    enabled: bool,
    status: String,
    log: Option<std::path::PathBuf>,
}

/// A key or certificate import whose dialog is up, with the bytes Try
/// Again runs again. The bytes are `None` when the file itself could not
/// be read, where picking another file is the only way on.
struct KeyReport {
    kind: Kind,
    said: Report,
    bytes: Option<Arc<Vec<u8>>>,
}

fn update_entry(state: &State) -> UpdateEntry {
    use crate::update::version::Version;
    let shown = update::shown(state);
    let banner = shown
        .banner
        .as_ref()
        .map(|banner| banner.title.clone())
        .unwrap_or_default();
    let (status, log) = match state {
        State::Current => (
            fill(
                &gettext("Penguin Mail {version} is up to date"),
                &[("version", &Version::running().to_string())],
            ),
            None,
        ),
        State::Unreachable => (
            gettext("Could not reach GitHub to check for updates"),
            None,
        ),
        State::Failed { log, .. } => (banner, Some(log.clone())),
        _ => (banner, None),
    };
    UpdateEntry {
        label: shown.menu.label,
        enabled: shown.menu.action.is_some(),
        status,
        log,
    }
}

/// The version the tray's menu offers to install, as GTK's tray takes it:
/// a release on offer names one, and a check, an install in flight or an
/// installed update leave the menu its check.
fn offered_version(state: &State) -> Option<String> {
    match state {
        State::Available(release) => Some(release.version.to_string()),
        _ => None,
    }
}

/// What to do about an installed update now, and whether the person asked
/// for the restart: one they asked for under an open composer waits for
/// it to close rather than asking again.
fn restart_decision(blockers: Blockers, asked: bool) -> Restart {
    match update::when_to_restart(blockers) {
        Restart::Ask if asked => Restart::Later,
        decision => decision,
    }
}

/// Where an update is unpacked and installed: the cache folder GTK's
/// installer uses, so both windows leave one work directory.
fn update_work_dir(version: crate::update::version::Version) -> std::path::PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(mailrs_sync::config::DIR_NAME)
        .join("update")
        .join(version.to_string())
}

fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

/// A picture in an attachment row, by account, message and file.
type ThumbnailKey = (AccountId, String, String);

/// Largest picture a row draws a copy of, the ceiling GTK's strip keeps:
/// past it the fetch costs more than the row earns.
const THUMBNAIL_LIMIT: i64 = 8 * 1024 * 1024;

/// Bytes of the rows' pictures kept: hundreds of small ones, or a few
/// photos before the oldest go.
const THUMBNAIL_BYTES: usize = 32 * 1024 * 1024;

/// How wide a row draws its picture, in points, the size GTK gives one.
const THUMBNAIL_EDGE: f32 = 32.;

impl crate::recent::Weighed for Arc<Image> {
    fn weight(&self) -> usize {
        self.bytes.len()
    }
}

/// The pictures the attachment rows show, kept in memory so one fetch
/// serves every frame. A key that is asked for and does not come back
/// stays asked for, so a redrawn row waits rather than fetches again.
struct Thumbnails {
    /// Pictures whose bytes came, the least recently drawn let go once a
    /// newer one would push the held bytes past the budget.
    held: crate::recent::Recent<ThumbnailKey, Arc<Image>>,
    /// Every key the strip asked for, whether the bytes came, are on
    /// their way, or were refused.
    asked: std::collections::HashSet<ThumbnailKey>,
}

impl Default for Thumbnails {
    fn default() -> Thumbnails {
        Thumbnails {
            held: crate::recent::Recent::new(THUMBNAIL_BYTES),
            asked: std::collections::HashSet::new(),
        }
    }
}

impl Thumbnails {
    /// The picture under `key`, which now counts as the most recent.
    fn picture(&mut self, key: &ThumbnailKey) -> Option<Arc<Image>> {
        self.held.get(key)
    }

    /// Whether this call is the first to ask for `key`.
    fn want(&mut self, key: ThumbnailKey) -> bool {
        self.asked.insert(key)
    }
}

/// Whether an attachment row draws a picture beside its name: an image
/// under GTK's ceiling, with a handle to fetch it by.
fn picture_row(file: &mailrs_domain::Attachment) -> bool {
    file.mime_type.starts_with("image/")
        && file.size <= THUMBNAIL_LIMIT
        && file.attachment_id.is_some()
}

/// One row's picture from the bytes the account sent, typed from the
/// bytes themselves where they name one: a sample can declare a JPEG
/// and hand back a PNG, and the page's own loader reads what it gets.
fn picture_from(bytes: Vec<u8>, mime: &str) -> Option<Image> {
    let format = picture_signature(&bytes).or_else(|| ImageFormat::from_mime_type(mime))?;
    Some(Image::from_bytes(format, bytes))
}

/// The picture type the first bytes name, for the four formats mail
/// carries most. `None` for anything else, where the MIME type decides.
fn picture_signature(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImageFormat::Png)
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some(ImageFormat::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(ImageFormat::Gif)
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some(ImageFormat::Webp)
    } else {
        None
    }
}

/// The picture beside one row's name, asking the account once for a file
/// the shell has not seen. `None` while the bytes come and when they do
/// not, so the row reads as its name and size meanwhile.
fn strip_thumbnail(
    pictures: &mut Thumbnails,
    bridge: &Arc<Bridge>,
    account_id: AccountId,
    message_id: &str,
    file: &mailrs_domain::Attachment,
    cx: &mut Context<MailShell>,
) -> Option<Arc<Image>> {
    if !picture_row(file) {
        return None;
    }
    let attachment_id = file.attachment_id.clone()?;
    let key = (account_id, message_id.to_string(), attachment_id.clone());
    if let Some(picture) = pictures.picture(&key) {
        return Some(picture);
    }
    if !pictures.want(key.clone()) {
        return None;
    }
    let (bridge, mime) = (Arc::clone(bridge), file.mime_type.clone());
    let message_id = message_id.to_string();
    cx.spawn(async move |this, cx| {
        let fetched = bridge
            .attachment(account_id, &message_id, &attachment_id)
            .await;
        let picture = match fetched {
            Ok(Some(bytes)) => picture_from(bytes, &mime).map(Arc::new),
            _ => None,
        };
        let _ = this.update(cx, move |this, cx| {
            if let Some(picture) = picture {
                this.thumbnails.held.put(key, picture);
                cx.notify();
            }
        });
    })
    .detach();
    None
}

/// Mail, message list, and reader over one [`Bridge`].
pub struct MailShell {
    bridge: Arc<Bridge>,
    /// The rows the sidebar shows, grouped under their headings. Rebuilt
    /// from accounts, labels, settings and counts, the way the GTK
    /// sidebar builds its rows from the same answers.
    sidebar: Vec<SidebarEntry>,
    /// The calendar page: its month and the occurrences read for it.
    /// Kept while the person looks at mail, so coming back shows the same
    /// month and view.
    calendar: Option<CalendarPage>,
    /// Whether the calendar is the page on screen.
    calendar_open: bool,
    /// The calendars the sidebar lists in calendar mode, with their
    /// accounts.
    calendar_list: Vec<(mailrs_domain::AccountId, mailrs_domain::calendar::Calendar)>,
    /// The event whose details a click opened, if any.
    open_event: Option<OpenedEvent>,
    /// The event editor, while it is open.
    event_form: Option<EventForm>,
    /// The events a chosen `.ics` file holds, as title, when and place,
    /// while the preview is open.
    ics_preview: Option<Vec<(String, String, String)>>,
    /// The file's events as parsed, kept for adding them to a calendar.
    ics_invitations: Vec<mailrs_domain::invitation::Invitation>,
    /// The writable calendars the preview offers, and which one is picked.
    ics_targets: Vec<crate::open_thread::AddTo>,
    ics_target: usize,
    /// The file the preview was read from, kept for handing it to the
    /// desktop's calendar app.
    ics_file: Option<std::path::PathBuf>,
    /// The contacts page, while the person is looking at it.
    contacts_view: Option<ContactsPage>,
    /// The contact whose card a click opened.
    contact_open: Option<mailrs_store::address_book::Contact>,
    /// New recipients a sent draft went to that the account's address
    /// book lacks, waiting for the person to save them.
    save_offer: Option<(mailrs_domain::AccountId, Vec<mailrs_domain::Address>)>,
    /// The account a Block Sender click is about, the address the rule
    /// blocks, and the sender as the message shows them.
    block_question: Option<(mailrs_domain::AccountId, String, String)>,
    /// The automatic reply editor, while it is open.
    vacation: Option<VacationForm>,
    /// The reply the server gave, waiting for a frame with the window to
    /// fill the editor's fields.
    pending_vacation: Option<mailrs_sync::AutomaticReply>,
    /// A calendar write waiting on whether the guests hear of it.
    pending_write: Option<PendingWrite>,
    /// The folder subscriptions dialog, while it is open.
    folders: Option<FoldersPage>,
    /// The rules dialog, while it is open.
    rules_page: Option<RulesPage>,
    /// Whether the Preferences dialog is up.
    preferences: bool,
    /// Whether the Keyboard Shortcuts dialog is up.
    shortcuts: bool,
    /// Whether the About dialog is up.
    about: bool,

    /// The Remind Me dialog, when it is asking for a time.
    remind_form: Option<RemindForm>,
    /// The stored search the list is showing, when it is showing one.
    search_query: Option<String>,
    /// The Preferences page on screen: Reading, Accounts, Signatures,
    /// Addresses, Servers, or Startup.
    pref_page: usize,
    /// Whether the login item starts the app at login, read when
    /// Preferences opens; `None` where no login item exists or the demo
    /// is running, where GTK's switch is disabled.
    startup_login: Option<bool>,
    /// Finds and installs newer releases. `None` in the demo, in a cargo
    /// build, and in the packages dnf or a store updates, as in GTK.
    updater: Option<Updater>,
    /// The send-as form, while an account is getting another address.
    pref_sender_form: Option<SenderForm>,
    /// The account the dialog is asking whether to remove.
    pref_remove: Option<Account>,
    /// The Add Account dialog, while it is up.
    add_account: Option<AddAccountForm>,
    /// Whether the mailbox sidebar is put away, as Cmd+B does in GTK.
    sidebar_hidden: bool,
    /// The Customize Toolbar dialog's order, while it is up.
    customize_toolbar: Option<Vec<crate::settings::ToolbarSlot>>,
    /// The Smart Mailboxes editor, while it is up.
    smart_edit: Option<SmartForm>,
    /// The Customize Mailboxes dialog's rows, while it is up: each place
    /// and whether the sidebar shows it.
    customize_mailboxes: Option<Vec<(crate::ui::sidebar::sections::Place, bool)>>,
    /// The Customize Mailboxes page on screen: the Mailboxes list, the
    /// Favorites page, or Accounts.
    customize_page: usize,
    /// The Customize Mailboxes dialog's Favorites page, while it is up.
    customize_favorites: Option<CustomizeFavorites>,
    /// The Customize Mailboxes dialog's Accounts page, while it is up.
    customize_accounts: Option<CustomizeAccounts>,
    /// GTK's calendar, contacts and rules lines, by account.
    pref_servers: std::collections::HashMap<mailrs_domain::AccountId, Vec<(String, String)>>,
    /// Whether each IMAP account lists every folder, by account.
    pref_all_folders: std::collections::HashMap<mailrs_domain::AccountId, bool>,
    /// What each account's server said its mailbox holds, by account.
    pref_space: std::collections::HashMap<mailrs_domain::AccountId, Option<mailrs_sync::Storage>>,
    /// Whether the space reads were asked for, so opening the dialog
    /// again asks once more rather than once a frame.
    pref_space_asked: bool,
    /// What the Encryption page says gpg and gpgsm hold, read when the
    /// dialog opens and again after an import. `None` while asking.
    pref_pgp: Option<Keyring>,
    pref_smime: Option<Keyring>,
    /// The Encryption page's import that is running, so its button waits,
    /// and the dialog that says how an import went.
    key_busy: Option<Kind>,
    key_report: Option<KeyReport>,
    /// The signature editors Preferences shows, one per account, kept
    /// between frames so the person's typing is not lost.
    pref_signatures: std::collections::HashMap<String, Entity<TextareaState>>,
    /// Senders whose pictures load without asking, from the store's
    /// table the GTK reader writes.
    image_senders: Vec<mailrs_store::image_senders::ImageSender>,
    /// The sender the reader is asking about, with their domain.
    image_offer: Option<(String, Option<String>)>,
    /// The rule form, while adding or editing.
    rule_form: Option<RuleFormState>,
    /// The add or edit a foreign script refused, waiting for the person
    /// to let Penguin Mail's rules take its place.
    rule_takeover: Option<(Option<mailrs_domain::Filter>, mailrs_domain::Filter, String)>,
    /// The hidden addresses dialog, while it is open.
    hidden_page: Option<HiddenPage>,
    /// An edit or delete of one occurrence of a series, waiting for
    /// which occurrences it covers.
    scope_question: Option<ScopeAsk>,
    /// Unread counts by mailbox, read with each sidebar build.
    counts: Counts,
    /// The unread count on the app icon, on macOS and on Linux docks:
    /// the same number the sidebar badges count.
    dock_badge: crate::app::dock_badge::Badge,
    /// The newest unread figures for the tray, All Inboxes and each
    /// account's inbox, handed over by the same sidebar build that sets
    /// [`Self::counts`], so the icon and the sidebar never differ. Only
    /// the Linux tray reads them, as in GTK, where only Linux starts one.
    tray_counts: tokio::sync::watch::Sender<(i64, Vec<AccountUnread>)>,
    /// The StatusNotifierItem's handle while it is up. Dropped with the
    /// window, so the icon goes when the window does.
    #[cfg(target_os = "linux")]
    tray: Option<ksni::Handle<MailTray>>,
    /// The window this shell is the root of, kept on every frame so a
    /// tray command can bring it back from the panel.
    #[cfg(target_os = "linux")]
    window_handle: Option<AnyWindowHandle>,
    /// Whether the tray was started, so later frames leave it alone.
    #[cfg(target_os = "linux")]
    tray_started: bool,
    /// The desktop's notification delivery, posting new-mail notices and
    /// event reminders through the same words the GTK window uses.
    notifier: Option<crate::app::notifications::Headless>,
    /// The tokens the shell's notifications were posted with, so a click
    /// acts on the message the notice named, never on the caller's word.
    issued: crate::notify::Issued,
    /// Counts the shell's notifications, so every token is fresh.
    notice_serial: u64,
    /// Whether a reminder check is in flight. A call during one is
    /// dropped; the running check sets the next timer.
    reminders_running: bool,
    /// The serial of the newest reminder timer. A timer that wakes after
    /// a snooze has scheduled another sees the newer number and stops.
    reminder_wake: u64,
    accounts: Vec<Account>,
    /// Whether the accounts were read once, so a store with none shows
    /// GTK's first-run page rather than the panes with nothing in them.
    accounts_read: bool,
    /// Whether the demo was asked to show the first-run page for
    /// screenshots, which GTK's window reads from `MAILRS_DEMO_FIRST_RUN`
    /// too.
    first_run_demo: bool,
    /// Whether Add Account offers Microsoft, read as GTK reads it when
    /// its window is built rather than once a frame.
    microsoft_sign_in: bool,
    scope: Scope,
    mailboxes: Vec<Mailbox>,
    selected_mailbox: usize,
    /// The list's loading state: which answers still belong on screen,
    /// shared with the GTK listing run rather than reimplemented.
    feed: ListFeed<()>,
    /// The virtual list over [`Self::rows`], built once the window is at
    /// hand. It keeps its own scroll position, so refreshing the rows
    /// never jumps the person back to the top.
    list: Option<Entity<ListState<ThreadRows>>>,
    /// The row menu Shift+F10 or the Menu key opened, with the menu
    /// itself holding the focus until it is dismissed.
    row_menu: Option<RowMenu>,
    /// The sidebar row's menu, opened from the button at the row's end
    /// or from the keyboard on the row, with the menu itself holding the
    /// focus until it is dismissed.
    sidebar_menu: Option<RowMenu>,
    /// Each sidebar account's labels and sibling order, from the build
    /// that drew the rows: what a label's menu reads to move it.
    sidebar_labels: std::collections::BTreeMap<
        AccountId,
        (Vec<Label>, std::collections::HashMap<String, i64>),
    >,
    /// Where the last frame painted each row that carries a menu, so the
    /// menu points at the row it acts on.
    sidebar_bounds: Rc<RefCell<std::collections::HashMap<usize, Bounds<Pixels>>>>,
    /// The focus each row that carries a menu tracks, so the keys know
    /// which row's menu they open.
    sidebar_handles: std::collections::HashMap<usize, FocusHandle>,
    /// The label dialog: a rename, or a new label nested inside another.
    label_form: Option<LabelForm>,
    /// The label waiting on its delete question.
    label_delete: Option<LabelDelete>,
    /// The pull-to-check gesture over the list, fed by wheel events the
    /// way the GTK overlay feeds its own.
    pull: Pull,
    /// Rows on screen across all loaded pages.
    rows: Vec<ThreadSummary>,
    /// Threads an action already took out of the list, held back from
    /// every refresh until the action ends, as GTK's in-flight rows are.
    inflight: std::collections::BTreeSet<(AccountId, String)>,
    /// What the last page load left: rows cursor for the next page, and
    /// whether more rows follow.
    held: Loaded,
    more: bool,
    /// The list header's words, from the last page: the mailbox's title
    /// and its unread count, as the store words them.
    title: String,
    subtitle: String,
    /// The empty-list words the last page brought.
    empty_title: String,
    empty_subtitle: String,
    /// Selected rows by thread, for multi-select actions. The reader
    /// follows the first of them.
    selected: std::collections::BTreeSet<(AccountId, String)>,
    /// Search field; empty means no search. The shell builds it once the
    /// window is at hand and lists the stored matches for what it holds,
    /// the way the GTK search does.
    search: Option<Entity<InputState>>,
    /// The server search in flight for the search field, if one is. A
    /// newer query stops it, and its answer then stays off screen.
    searching: Option<Stop>,
    /// The inbox slice on screen, chosen on the category bar.
    category: Category,
    /// The thread whose bodies the reader shows, by key. Keys survive
    /// splices; positions do not.
    open: Option<(AccountId, String)>,
    /// Row filters the chips toggle: unread, flagged, attachments.
    filter: ListFilter,
    bodies: Vec<ReaderBody>,
    /// The pictures the attachment rows draw, by account, message and
    /// file, fetched once each.
    thumbnails: Thumbnails,
    /// Reader web views by message index, macOS only. Built lazily in
    /// `render`, which alone holds both the window and the app context;
    /// cleared whenever another thread's bodies arrive.
    #[cfg(target_os = "macos")]
    views: HashMap<usize, Entity<WebView>>,
    /// The pictures the pages name by `cid:`, served to the web views
    /// over the app's own scheme.
    #[cfg(target_os = "macos")]
    inline: Arc<super::inline::Inline>,
    /// Each page's own height in CSS pixels, measured by its script, so a
    /// web view stands as tall as what it draws and the reader scrolls as
    /// one column.
    #[cfg(target_os = "macos")]
    view_heights: HashMap<usize, f32>,
    /// Heights a page measured, from its own thread back to the window.
    #[cfg(target_os = "macos")]
    heights: async_channel::Sender<(usize, f32)>,
    /// The find bar over the reader, or nothing when closed. The web
    /// engine does the finding; what is kept here is the query, the
    /// place among the matches, and the bar's own entry.
    find: Option<Find>,
    /// Messages whose details table is open, by store id.
    details: std::collections::BTreeSet<String>,
    /// Accounts whose folders are folded away in the sidebar.
    folded: std::collections::BTreeSet<AccountId>,
    /// The sidebar row a drag is over, tinted as the drop's target, or
    /// nothing when the drag is elsewhere.
    drag_over: Option<Mailbox>,
    /// The label row a dragged label is over and which third of it, or
    /// nothing when no label is being dragged or the pointer is elsewhere.
    label_over: Option<LabelOver>,
    /// Where the label rows stood on the last frame, by account and label,
    /// so a drop takes its third from the release point even when no move
    /// crossed the row.
    label_bounds: Rc<RefCell<Vec<PaintedLabel>>>,
    /// Drags resting on closed accounts' rows, waiting to open them.
    mail_holds: MailHolds,
    /// The reader's place in its column: another thread opens at the top,
    /// and Page Up and Page Down move the column.
    reader_scroll: ScrollHandle,
    /// In a narrow window, whether the reader covers the list. A row
    /// opens it; Back and Escape return to the list.
    narrow_reader: bool,
    /// Messages the reader folded from their headers, by store id.
    collapsed: std::collections::BTreeSet<String>,
    /// The window's focus, so keys reach the shortcuts below.
    focus: FocusHandle,
    /// Whether the window has been given that focus once.
    focused_once: bool,
    /// The reading text size, which scales the body text under the
    /// reader. Ctrl+plus and Ctrl+minus move through its levels, as GTK
    /// does, and the choice is saved where GTK reads it.
    text_size: crate::settings::TextSize,
    /// Links a page asked to leave for. The web view asks on its own
    /// thread, so a channel carries the address back to the window.
    #[cfg(target_os = "macos")]
    links: async_channel::Sender<String>,
    /// A link whose destination claims another site, waiting for the
    /// person to agree.
    pending_link: Option<PendingLink>,
    /// The last action's toast line, in GTK's words, or nothing when the
    /// change speaks for itself.
    toast: Option<String>,
    /// The toast the last frame drew, so a new one starts its own count.
    seen_toast: Option<String>,
    /// Counts toast changes, so an older toast's timer leaves a newer
    /// line alone.
    toast_serial: u64,
    /// The erase the delete question is asking about: one message and the
    /// target erasing it, or nothing when no question is open.
    pending_erase: Option<mailrs_domain::Target>,
    /// A permission the account left out, waiting on Grant Access, or
    /// nothing when no question is open.
    permission_ask: Option<PermissionAsk>,
    /// The wait a Grant Access answer started; dropping it tells the
    /// browser's wait to stop, the way closing the Add Account dialog
    /// stops its sign-in.
    permission_grant_cancel: Option<async_channel::Sender<()>>,
    /// The offers this run has made, so closing the window to the tray
    /// does not bring an answered offer back, the way GTK's run-long
    /// rule does.
    asked_permissions: std::collections::HashSet<(AccountId, crate::permission::Permission)>,
    /// The unsubscribe the question is asking about: the message's index
    /// and the way out, or nothing when no question is open.
    pending_unsubscribe: Option<(usize, mailrs_sync::Unsubscribe)>,
    /// A Trash from a smart mailbox, waiting on the sent-messages
    /// question, or nothing when no question is open.
    smart_trash: Option<SmartTrash>,
    /// Whether the sent-messages question remembers its answer on the
    /// smart mailbox.
    smart_trash_remember: bool,
    /// A message that promises a file it does not carry, waiting on
    /// GTK's question: the draft and the sentence that made the promise.
    pending_missing_file: Option<(crate::compose::Draft, String)>,
    /// A message the writer meant to encrypt that cannot go out so,
    /// waiting on GTK's Send Readable question: the draft and the
    /// sentence saying what stands in the way.
    pending_readable: Option<(crate::compose::Draft, String)>,
    /// A message waiting out the Undo Send delay: its draft, the
    /// composer's title, and when it goes. Bumped away by a newer send or
    /// an undo.
    pending_send: Option<(crate::compose::Draft, String, i64)>,
    send_serial: u64,
    /// The dragged widths of the mailbox and message columns, as the
    /// settings hold them, in points.
    sidebar_width: f32,
    list_width: f32,
    /// A column being dragged: which one, where the pointer went down,
    /// and the width it had then.
    dragging: Option<(crate::settings::MailColumn, f32, f32)>,
    /// The focus each divider takes: the arrows and Home and End resize
    /// it from the keyboard, as GTK's dividers do.
    mailboxes_divider: FocusHandle,
    messages_divider: FocusHandle,
    /// Whether this window holds one conversation and no list, the way
    /// GTK's detached window does.
    detached: bool,
    /// The account's labels for the Labels picker, read when the picker
    /// opens: user labels under Labels filing, user and system labels
    /// without the Inbox under Folders filing.
    label_rows: Vec<Label>,
    /// The account's tags, read with the labels: what the message menu's
    /// Tags submenu offers where the account keeps tags.
    tag_rows: Vec<Label>,
    /// New Label dialog state: the account it creates in, or nothing when
    /// closed. The entry lives in the dialog's own input.
    new_label_in: Option<AccountId>,
    /// The server mailboxes the open thread's messages sit in, read with
    /// the labels: what the picker ticks. Empty until the picker opens.
    applied_labels: std::collections::HashSet<String>,
    /// The tags the open thread's mail carries, read with the labels:
    /// what the Tags menus tick, whether the account files in labels or
    /// in folders. Empty until the picker opens.
    applied_tags: std::collections::HashSet<String>,
    /// The New Label dialog's entry, built once the window is at hand.
    new_label_entry: Option<Entity<InputState>>,
    error: Option<String>,
    /// The reply dialog over the reader, or nothing when closed. The
    /// fields build on first render, which alone holds the window.
    compose: Option<Compose>,
}

/// The reply dialog's draft and fields. To, Subject and body are the
/// whole first version: a Reply All's Cc rides along unseen, and a
/// forward's carried files send without a preview.
/// Which way a calendar page steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CalendarStep {
    Next,
    Previous,
    Today,
}

/// A calendar write waiting for the person to say whether the guests
/// hear of it.
#[derive(Clone)]
enum PendingWrite {
    New {
        account_id: mailrs_domain::AccountId,
        event: mailrs_domain::calendar::Event,
    },
    Edit {
        account_id: mailrs_domain::AccountId,
        occurrence: mailrs_domain::calendar::Occurrence,
        edited: mailrs_domain::calendar::Event,
        how: mailrs_sync::calendar_copy::event_change::Edit,
        scope: Option<mailrs_domain::calendar::series::RepeatScope>,
    },
    Delete {
        account_id: mailrs_domain::AccountId,
        occurrence: mailrs_domain::calendar::Occurrence,
        scope: Option<mailrs_domain::calendar::series::RepeatScope>,
    },
}

/// What the series question covers: an edit, or a delete.
enum ScopeAsk {
    Edit {
        occurrence: mailrs_domain::calendar::Occurrence,
        edited: Box<mailrs_domain::calendar::Event>,
        how: mailrs_sync::calendar_copy::event_change::Edit,
    },
    Delete {
        occurrence: mailrs_domain::calendar::Occurrence,
    },
}

impl PendingWrite {
    /// Whether anyone but the account hears of it. A guest's own delete
    /// takes only their copy and never asks the other guests.
    fn guests(&self) -> bool {
        let event = match self {
            PendingWrite::New { event, .. } => event,
            PendingWrite::Edit { edited, .. } => edited,
            PendingWrite::Delete { occurrence, .. } => &occurrence.event,
        };
        !event.limited() && event.guests.iter().any(|guest| !guest.me)
    }
}

/// The hidden addresses dialog: the account and the addresses kept for
/// it.
struct HiddenPage {
    account: String,
    kept: Vec<mailrs_sync::hidden::HiddenAddress>,
    note: Option<Entity<InputState>>,
}

/// The rules dialog: the account and its rules.
struct RulesPage {
    account_id: mailrs_domain::AccountId,
    list: Option<mailrs_sync::RuleList>,
}

/// The rule form: its entries, its switches, which user label it
/// applies, the rule an edit opened, and what the form cannot show.
#[derive(Clone)]
struct RuleFormState {
    account_id: mailrs_domain::AccountId,
    from: Entity<InputState>,
    to: Entity<InputState>,
    subject: Entity<InputState>,
    has_words: Entity<InputState>,
    not_words: Entity<InputState>,
    has_attachment: bool,
    skip_inbox: bool,
    mark_read: bool,
    star: bool,
    never_spam: bool,
    trash: bool,
    label: Option<String>,
    editing: Option<mailrs_domain::Filter>,
    unshown: crate::rules::Unshown,
    /// The account's user labels, for the Apply Label picker.
    labels: Vec<mailrs_domain::Label>,
    /// An edit still to fill in once the labels arrive.
    fill: Option<mailrs_domain::Filter>,
}

/// The Remind Me dialog's own state: the month on screen, the day
/// picked, and the hour and minute, as GTK's calendar-and-spinners
/// dialog holds them.
#[derive(Clone)]
struct RemindForm {
    month: chrono::NaiveDate,
    day: chrono::NaiveDate,
    hour: u32,
    minute: u32,
}

/// The folder subscriptions dialog: the account and what its server
/// lists, folded the way GTK's tree folds, with one change to a folder
/// out at a time.
struct FoldersPage {
    account_id: mailrs_domain::AccountId,
    folders: Vec<mailrs_sync::services::imap::FolderSubscription>,
    /// The folder paths whose children show.
    expanded: std::collections::HashSet<String>,
    search: Entity<InputState>,
    /// Changes on their way to the server, kept per folder so a tick
    /// followed by an untick cannot arrive in the other order.
    sends: crate::ui::manage_folders::Sends,
    /// The server's word when the list could not be read or a change
    /// could not be written.
    problem: Option<String>,
    /// Whether the server is still answering with the folder list.
    loading: bool,
}

/// The automatic reply's fields, made when the dialog opens.
struct VacationForm {
    account_id: mailrs_domain::AccountId,
    enabled: bool,
    contacts_only: bool,
    domain_only: bool,
    subject: Entity<InputState>,
    body: Entity<InputState>,
    first: Entity<InputState>,
    last: Entity<InputState>,
}

/// The contacts page: its search field and the people it lists.
struct ContactsPage {
    search: Entity<InputState>,
    list: Vec<mailrs_store::address_book::Contact>,
}

/// Which grid the calendar page shows: the month, or the agenda's list of
/// the days ahead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CalendarKind {
    Month,
    Week,
    Day,
    Agenda,
}

/// The calendar page's month, the occurrences read for its range, and
/// whether a read is under way.
struct CalendarPage {
    kind: CalendarKind,
    range: crate::ui::calendar::range::Range,
    occurrences: Vec<mailrs_domain::calendar::Occurrence>,
    /// The occurrence a reminder's Open Event asked for, opened once the
    /// read for its range lands.
    focus: Option<mailrs_store::event_reminders::Key>,
}

/// The editor's four fields, made when the dialog opens: for a new event,
/// or an occurrence it was opened on.
struct EventForm {
    title: Entity<InputState>,
    day: Entity<InputState>,
    start: Entity<InputState>,
    end: Entity<InputState>,
    /// The guests, comma separated, and the reminder in minutes before
    /// the start.
    guests: Entity<InputState>,
    remind: Entity<InputState>,
    /// The repeat choice the editor shows; [`Repeat::Kept`] keeps a rule it
    /// cannot say.
    repeat: mailrs_domain::calendar::repeat::Repeat,
    /// The occurrence being edited, by its place in the page's list.
    editing: Option<usize>,
    /// The event takes whole days: Day is its first, Ends its last, and
    /// Starts is not read.
    all_day: bool,
}

/// An event opened from a grid, shown as GTK's details card until the
/// editor arrives.
#[derive(Clone)]
struct OpenedEvent {
    /// The occurrence's place in the page's list, for the editor.
    index: usize,
    title: String,
    when: String,
    place: String,
    description: String,
    calendar: String,
}

struct Compose {
    /// Reply, Reply All or Forward, in GTK's words.
    title: String,
    draft: crate::compose::Draft,
    to: Option<Entity<InputState>>,
    cc: Option<Entity<InputState>>,
    bcc: Option<Entity<InputState>>,
    subject: Option<Entity<InputState>>,
    body: Option<Entity<TextareaState>>,
    /// Whether the Cc and Bcc fields show, as GTK reveals them from the
    /// two buttons under To.
    show_cc: bool,
    show_bcc: bool,
    /// People whose address or name starts with the recipient being
    /// typed: GTK's completion list, shown as a row under To.
    to_suggestions: Vec<mailrs_domain::Address>,
    /// The saved replies the Templates menu offers, read when the
    /// composer opens.
    templates: Vec<mailrs_store::templates::Template>,
    /// Markdown a picture left for the body, inserted on the next frame
    /// where the window is at hand.
    pending_insert: Option<String>,
    /// Why the last Send did not go, shown under the body.
    error: Option<String>,
    /// Sign, Encrypt and Request Read Receipt, as GTK's More menu holds
    /// them.
    protection: ProtectionChoices,
    /// Whether this computer has gpg or gpgsm, which decides whether the
    /// Sign and Encrypt section is offered at all.
    has_engine: bool,
    /// The addresses the key check last asked about, so a writer typing an
    /// address does not start an engine for every letter.
    asked_keys: Option<KeyQuestion>,
    /// Bumped whenever the recipients change; an answer that finds it
    /// moved on stands down.
    key_check: u64,
    /// Whether the writer means this message to go out encrypted, which
    /// outlives the Encrypt choice the way GTK's `secret` does: Send
    /// Readable clears it, Cancel keeps it so the next Send asks again. A
    /// draft that arrives encrypted starts with it.
    secret: bool,
}

/// What the answer about keys depends on: every recipient sorted and
/// deduped, so the same set typed in another order asks once, and whether
/// the draft carries a blind copy, which S/MIME cannot keep blind and
/// which so keeps a draft out of the encryption.
#[derive(Clone, PartialEq, Eq)]
struct KeyQuestion {
    addresses: Vec<String>,
    blind: bool,
}

/// The composer's Sign, Encrypt and Request Read Receipt, as GTK's More
/// menu holds them. Encrypt is the one that moves by itself: the engines
/// turn it off when nothing can carry the message, and "Encrypt when I
/// can" turns it on while the writer has not chosen.
struct ProtectionChoices {
    sign: bool,
    encrypt: bool,
    receipt: bool,
    /// Whether one standard can carry the message to every recipient.
    encrypt_available: bool,
    /// What Encrypt will do, or why it cannot be chosen.
    encrypt_note: String,
    /// Set once the writer chose Encrypt themselves, after which
    /// "Encrypt when I can" leaves it alone.
    encrypt_chosen: bool,
    /// Whether that setting turns Encrypt on by itself.
    encrypt_when_possible: bool,
    /// Which standard would carry an encrypted message, and which one a
    /// signed message.
    encrypting_with: crate::protection::Standard,
    signing_with: crate::protection::Standard,
}

impl ProtectionChoices {
    /// How a composer opens, as GTK opens it: Sign follows "Sign by
    /// default" or the draft, Encrypt stays off until the engines answer,
    /// and Request Read Receipt follows the draft.
    fn opening(
        draft: &crate::compose::Draft,
        has_engine: bool,
        settings: &crate::settings::Settings,
    ) -> ProtectionChoices {
        ProtectionChoices {
            sign: has_engine && (settings.sign_by_default || draft.sign),
            encrypt: false,
            receipt: draft.receipt,
            encrypt_available: false,
            encrypt_note: gettext("Add a recipient this computer can encrypt to."),
            encrypt_chosen: false,
            encrypt_when_possible: settings.encrypt_when_possible,
            encrypting_with: crate::protection::Standard::default(),
            signing_with: crate::protection::Standard::default(),
        }
    }

    /// What the engines' answer does to Encrypt, as GTK's `show_keys`
    /// does: a message neither can carry turns Encrypt off and says why,
    /// while one they can carry says which standard would take it, and
    /// turns Encrypt on by itself when the setting is on and the writer
    /// has not chosen.
    fn show_keys(&mut self, held: &crate::protection::Held, blind: bool) {
        match crate::protection::encrypting(held, blind) {
            Ok(standard) => {
                self.encrypting_with = standard;
                self.encrypt_available = true;
                self.encrypt_note = crate::protection::encrypting_with(standard);
                if self.encrypt_when_possible && !self.encrypt_chosen {
                    self.encrypt = true;
                }
            }
            Err(problem) => {
                self.encrypt_available = false;
                self.encrypt_note = problem;
                self.encrypt = false;
            }
        }
    }

    /// The writer clicked Encrypt, which is a wish of their own rather
    /// than the chance the setting takes.
    fn chose_encrypt(&mut self, on: bool) {
        self.encrypt = on;
        self.encrypt_chosen = true;
    }

    /// Writes the choices into `draft`: Encrypt only while a standard can
    /// carry it, and the standard that does either way.
    fn write(&self, draft: &mut crate::compose::Draft) {
        draft.sign = self.sign;
        draft.encrypt = self.encrypt && self.encrypt_available;
        draft.receipt = self.receipt;
        draft.standard = match draft.encrypt {
            true => self.encrypting_with,
            false => self.signing_with,
        };
    }
}

impl Compose {
    /// A composer on `draft` with its fields still to be built. `secret`
    /// outlives the Encrypt check, as GTK's does, so a draft that arrived
    /// encrypted asks before it goes out readable.
    fn opening(
        draft: crate::compose::Draft,
        title: String,
        has_engine: bool,
        settings: &crate::settings::Settings,
    ) -> Compose {
        let protection = ProtectionChoices::opening(&draft, has_engine, settings);
        let (show_cc, show_bcc) = (!draft.cc.is_empty(), !draft.bcc.is_empty());
        Compose {
            protection,
            has_engine,
            asked_keys: None,
            key_check: 0,
            secret: has_engine && draft.encrypt,
            title,
            draft,
            to: None,
            cc: None,
            bcc: None,
            subject: None,
            body: None,
            show_cc,
            show_bcc,
            to_suggestions: Vec::new(),
            templates: Vec::new(),
            pending_insert: None,
            error: None,
        }
    }

    /// The addresses the key check asks about, as the fields read now,
    /// falling back to the draft for one the window has not built yet.
    fn asked(&self, cx: &App) -> KeyQuestion {
        let mut addresses = Vec::new();
        let mut blind = false;
        for (field, draft, hidden) in [
            (&self.to, &self.draft.to, false),
            (&self.cc, &self.draft.cc, false),
            (&self.bcc, &self.draft.bcc, true),
        ] {
            let emails: Vec<String> = match field {
                Some(input) => input
                    .read(cx)
                    .value()
                    .split([',', ';'])
                    .map(str::trim)
                    .filter(|email| crate::compose::is_address(email))
                    .map(str::to_lowercase)
                    .collect(),
                None => draft
                    .iter()
                    .map(|address| address.email.trim().to_lowercase())
                    .filter(|email| crate::compose::is_address(email))
                    .collect(),
            };
            if hidden && !emails.is_empty() {
                blind = true;
            }
            addresses.extend(emails);
        }
        addresses.sort();
        addresses.dedup();
        KeyQuestion { addresses, blind }
    }
}

/// Where the Add Account dialog stands.
enum AddStep {
    /// Typing the address discovery is asked about.
    Address,
    /// The servers discovery found, waiting for the password.
    Servers {
        proposal: Box<crate::add_account::Proposal>,
        note: String,
    },
    /// Server Settings: the servers typed by hand.
    Manual(Box<AddManual>),
    /// A provider whose sign-in happens in the browser.
    Browser {
        browser: mailrs_sync::sign_in::Browser,
        note: String,
    },
    /// The JMAP session discovery found, waiting for its secret.
    Jmap {
        proposal: Box<crate::add_account::JmapProposal>,
        address: crate::add_account::Address,
        token: bool,
        confirmed: bool,
        browser_offer: bool,
    },
    /// The lookup is out.
    Asking,
}

/// Where the first-run page opens Add Account: at the address step, the
/// browser step, or Server Settings.
#[derive(Clone, Copy)]
enum Opening {
    /// The address step, for a tile whose provider signs in with a
    /// password.
    Address,
    /// The browser step, for a provider that signs in on its own page.
    Browser(mailrs_sync::sign_in::Browser),
    /// Server Settings, typed by hand.
    Manual,
}

/// GTK's smart-mailbox editor, while it is up: the saved mailboxes and
/// the one being written under them. The account, label and count rows
/// GTK offers are left for their own slice.
#[derive(Clone)]
struct SmartForm {
    /// The mailbox being changed; a new one has no id yet.
    id: Option<String>,
    name: Entity<InputState>,
    from: Entity<InputState>,
    subject: Entity<InputState>,
    match_all: bool,
}

/// The Customize Mailboxes dialog's Favorites page, while the dialog is
/// up: the saved order with this page's edits, the name field on each
/// shown row, every mailbox the person may add, and whether the sidebar
/// shows the section.
#[derive(Clone)]
struct CustomizeFavorites {
    /// The working order, unknown keys included: a favorite whose label
    /// has gone keeps its place, as GTK's saved list does.
    list: Vec<crate::settings::FavoriteMailbox>,
    /// Each shown favorite's name field, by key.
    names: std::collections::HashMap<String, Entity<InputState>>,
    /// Every mailbox the page offers, in `mailbox_choices` order.
    all: Vec<crate::ui::sidebar::MailboxChoice>,
    /// Whether the sidebar shows the Favorites section.
    section: bool,
}

/// The Customize Mailboxes dialog's Accounts page, while it is up: one
/// block per mail account, each with its folders' ticks and order.
#[derive(Clone)]
struct CustomizeAccounts {
    blocks: Vec<CustomizeAccount>,
    /// Restore Defaults was pressed: Save drops the saved folder orders.
    restored: bool,
}

/// One account's block: the heading's tick and a row per folder.
#[derive(Clone)]
struct CustomizeAccount {
    email: String,
    /// The layout key the block's heading and rows hang from.
    root: String,
    name: String,
    shown: bool,
    /// Every label of the account, to sort the rows as the sidebar does.
    labels: Vec<Label>,
    /// The store's own sibling order, for Restore Defaults.
    stored: std::collections::HashMap<String, i64>,
    folders: Vec<CustomizeFolder>,
    /// Each folder's tick, by label id.
    shown_folders: std::collections::HashMap<String, bool>,
    /// The order a move wrote, in `label_order`'s shape; none until one has.
    order: Option<Vec<String>>,
}

/// A folder's row on the Accounts page.
#[derive(Clone)]
struct CustomizeFolder {
    id: String,
    name: String,
    depth: u32,
}

/// GTK's Server Settings page, while the servers are typed by hand.
struct AddManual {
    incoming_host: Entity<InputState>,
    incoming_port: Entity<InputState>,
    smtp_host: Entity<InputState>,
    smtp_port: Entity<InputState>,
    password: Entity<InputState>,
    /// TLS when true, STARTTLS when false, for each server.
    incoming_tls: bool,
    smtp_tls: bool,
}

/// The Add Account dialog, while it is up.
struct AddAccountForm {
    address: Entity<InputState>,
    password: Entity<InputState>,
    /// The calendar's app password, when a token signs in.
    dav_password: Entity<InputState>,
    step: AddStep,
    /// The password field takes the keys on the next frame: the address
    /// step's field keeps them otherwise.
    focus_password: bool,
    /// What the last step said: a failure, or where the servers came
    /// from.
    line: Option<String>,
    /// The browser sign-in's cancel side: dropping it tells the core to
    /// stop waiting.
    browser_cancel: Option<async_channel::Sender<()>>,
}

/// The send-as form, while an account is getting another address.
struct SenderForm {
    account: String,
    email: Entity<InputState>,
    name: Entity<InputState>,
}

/// The label dialog: GTK's Rename Label, or New Label with a parent's
/// name and a slash already typed so the new one nests under it.
struct LabelForm {
    account_id: AccountId,
    /// The label being renamed and its present name; none for a new one.
    renaming: Option<(String, String)>,
    /// The dialog's entry, holding the name it starts with.
    entry: Entity<InputState>,
}

/// A label waiting on its delete question, with the words the question
/// names it by.
#[derive(Clone)]
struct LabelDelete {
    account_id: AccountId,
    label_id: String,
    name: String,
}

/// One row or heading the sidebar shows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SidebarEntry {
    Heading(String),
    Row {
        mailbox: Mailbox,
        name: String,
        /// Nesting depth under an account heading, for label trees.
        depth: u32,
    },
}

/// A Trash from a smart mailbox, held while the sent messages it would
/// leave behind are asked about: the threads, the mailbox, and the sent
/// messages the store bound before asking.
#[derive(Debug, Clone)]
struct SmartTrash {
    targets: Vec<mailrs_domain::Target>,
    smart: mailrs_domain::SmartMailbox,
    sent: Vec<mailrs_domain::Target>,
}

/// A permission the account left out, waiting on Grant Access: whose
/// account, which permission, and how often GTK would ask, in GTK's
/// words. Grant Access runs the provider's consent in the browser again;
/// Not Now puts the question away without asking twice this run.
#[derive(Debug, Clone)]
struct PermissionAsk {
    email: String,
    provider: mailrs_domain::Provider,
    permission: crate::permission::Permission,
    occasion: crate::permission::Occasion,
}

/// One sidebar row with the count its badge shows, or a heading.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SidebarRow {
    Heading(String),
    Row {
        mailbox: Mailbox,
        name: String,
        depth: u32,
        count: i64,
    },
}

/// Mail on the move from the list: the threads a drag carries, as GTK's
/// `dragged` rows carry the picked threads.
#[derive(Clone)]
struct DragMail {
    targets: Vec<mailrs_domain::Target>,
}

impl DragMail {
    fn count(&self) -> usize {
        self.targets.len()
    }
}

/// The badge GTK's drag icon shows: how many threads the drag carries.
struct DragBadge {
    count: usize,
}

impl Render for DragBadge {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        div()
            .px_2()
            .py_0p5()
            .rounded_full()
            .bg(colors.accent)
            .child(
                UiLabel::new(self.count.to_string())
                    .text_size(rems(0.75))
                    .text_color(colors.accent_foreground),
            )
    }
}

/// A label dragged from the sidebar: the account whose labels it belongs
/// to and which label, as GTK's `Dragged` holds the same two.
#[derive(Clone)]
struct DragLabel {
    account_id: AccountId,
    label_id: String,
}

/// The badge a dragged label carries: its name, where GTK drags the row
/// itself.
struct DragLabelChip {
    leaf: String,
}

impl Render for DragLabelChip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        div()
            .px_2()
            .py_0p5()
            .rounded_full()
            .bg(colors.accent)
            .child(
                UiLabel::new(self.leaf.clone())
                    .text_size(rems(0.75))
                    .text_color(colors.accent_foreground),
            )
    }
}

/// The label row a dragged label is over, and which third of it: the mark
/// GTK's `show_zone` paints, kept in the window because a drop carries no
/// position to take the zone from.
#[derive(Clone, PartialEq, Eq)]
struct LabelOver {
    account_id: AccountId,
    label_id: String,
    zone: tree::Zone,
}

/// A label row as the last frame drew it: whose account, which label, and
/// where it stood, so a drop can read the row under the release.
struct PaintedLabel {
    account_id: AccountId,
    label_id: String,
    bounds: Bounds<Pixels>,
}

/// The account and label a sidebar row stands for, or nothing for a row
/// that is not a label.
fn label_of(mailbox: &Mailbox) -> Option<(AccountId, &str)> {
    match mailbox {
        Mailbox::Label {
            account_id,
            label_id,
            ..
        } => Some((*account_id, label_id.as_str())),
        _ => None,
    }
}

/// How long a drag rests on a closed account's row before it opens: GTK's
/// `HOLD` in `ui/sidebar.rs`.
const MAIL_HOLD: Duration = Duration::from_millis(2000);

/// Drags resting on closed accounts' rows, each with the beat after which
/// its account opens, the way GTK's `Holds` keeps them: only one waits
/// because only one pointer exists, moving on calls the beat off, and a
/// beat that rang takes itself away.
#[derive(Default)]
struct MailHolds {
    resting: Option<(AccountId, u64)>,
    serial: u64,
}

impl MailHolds {
    /// A drag has come to rest on `account`'s row: the ticket of its beat.
    fn arrived(&mut self, account: AccountId) -> u64 {
        self.serial += 1;
        self.resting = Some((account, self.serial));
        self.serial
    }

    fn resting_on(&self, account: AccountId) -> bool {
        self.resting.is_some_and(|(resting, _)| resting == account)
    }

    /// The drag left `account`'s row before its beat was up.
    fn left(&mut self, account: AccountId) {
        if self.resting_on(account) {
            self.resting = None;
        }
    }

    fn left_all(&mut self) {
        self.resting = None;
    }

    /// Whether `ticket` is still the beat waiting on `account`; a beat
    /// that rang takes itself away.
    fn rang(&mut self, account: AccountId, ticket: u64) -> bool {
        if self.resting == Some((account, ticket)) {
            self.resting = None;
            true
        } else {
            false
        }
    }
}

/// What dropping mail on a sidebar row comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum DropStep {
    /// No mail was carried.
    Nothing,
    /// The drop cannot be taken, and the toast says why in GTK's words.
    Refuse(String),
    /// Run the action, with the toast naming the mailbox when `Some`.
    Act(MailAction, Option<String>),
}

/// Whether mail may land on `mailbox` from the sidebar: GTK's `takes_mail`
/// rows.
fn takes_dropped_mail(mailbox: &Mailbox) -> bool {
    matches!(
        mailbox,
        Mailbox::Unified(_)
            | Mailbox::Standard { .. }
            | Mailbox::Label { .. }
            | Mailbox::Folder { .. }
            | Mailbox::Flag(_)
    )
}

/// The toast after mail went into the mailbox named `name`, in GTK's
/// words for the same drop.
fn moved_to(name: &str) -> String {
    fill(&gettext("Moved to {mailbox}"), &[("mailbox", name)])
}

/// What dropping `targets`, listed in `from`, on `to` comes to: GTK's
/// `dropped` rule in `ui/window/press.rs`, word for word. `moves` says
/// whether an account files mail in folders rather than labels, and
/// `lands` whether the destination's account takes a copy of mail carried
/// in from another account.
fn drop_decision(
    targets: &[mailrs_domain::Target],
    from: &Mailbox,
    to: &Mailbox,
    moves: &dyn Fn(AccountId) -> bool,
    lands: bool,
) -> DropStep {
    if targets.is_empty() {
        return DropStep::Nothing;
    }
    // Mail dropped on a mailbox of another account is carried there,
    // date and marks riding along, if that account's server takes the
    // copy. Only a folder, a label or the Inbox of one account can
    // receive it; the rest have no place to file it.
    if let Some(account_id) = to.account()
        && targets.iter().any(|target| target.account_id != account_id)
    {
        let receivable = matches!(
            to,
            Mailbox::Label { .. }
                | Mailbox::Standard {
                    which: Standard::Inbox,
                    ..
                }
        );
        if !receivable || !lands {
            return DropStep::Refuse(gettext("Mail cannot go there"));
        }
        return DropStep::Act(
            MailAction::MoveTo {
                at: Box::new(to.clone()),
            },
            Some(moved_to(&to.title())),
        );
    }
    if matches!(
        to,
        Mailbox::Unified(Standard::Sent | Standard::Drafts)
            | Mailbox::Standard {
                which: Standard::Sent | Standard::Drafts,
                ..
            }
    ) && targets.iter().any(|target| !moves(target.account_id))
    {
        return DropStep::Refuse(gettext("Mail cannot go there"));
    }
    if let Mailbox::Flag(color) = to {
        return DropStep::Act(MailAction::Flag(Some(*color)), None);
    }
    let triage = match crate::ui::moving::move_action(from, to) {
        Ok(triage) => triage,
        Err(reason) => return DropStep::Refuse(reason),
    };
    // A folder account keeps a message in one folder, so mail dropped on
    // one of its labels moves there rather than gaining the label.
    let triage = match (triage, to) {
        (
            TriageAction::Relabel { .. },
            Mailbox::Label {
                account_id,
                label_id,
                ..
            },
        ) if moves(*account_id) => TriageAction::MoveTo(label_id.clone()),
        (triage, _) => triage,
    };
    let words = matches!(
        triage,
        TriageAction::AddLabel(_)
            | TriageAction::RemoveLabel(_)
            | TriageAction::MoveTo(_)
            | TriageAction::Relabel { .. }
    )
    .then(|| moved_to(&to.title()));
    DropStep::Act(MailAction::Triage(triage), words)
}

/// The sidebar's rows and the counts their badges show, built together
/// so the counts can never belong to older rows.
struct BuiltSidebar {
    entries: Vec<SidebarEntry>,
    counts: Counts,
    /// Each account's labels and the order its siblings stand in, as the
    /// rows were built: what a label's menu reads to rename it, move it
    /// or lend it a colour.
    labels: std::collections::BTreeMap<
        AccountId,
        (Vec<Label>, std::collections::HashMap<String, i64>),
    >,
}

/// Builds the sidebar's rows from the same answers the GTK sidebar
/// reads: the shared layout places, Favorites from preferences, each
/// mail account's labels under its heading, and smart mailboxes from
/// preferences. Counts are reread over the finished rows.
async fn build_sidebar(bridge: &Bridge, accounts: &[Account]) -> anyhow::Result<BuiltSidebar> {
    use crate::ui::sidebar::sections;
    let settings = bridge.settings();
    let mail: Vec<&Account> = accounts
        .iter()
        .filter(|a| a.provider.serves_mail())
        .collect();
    let mut labeled: Vec<(Account, Vec<Label>, std::collections::HashMap<String, i64>)> =
        Vec::with_capacity(mail.len());
    // Positions from the store, overridden by the sidebar's own order,
    // the way the window merges them for each account.
    for account in &mail {
        let (labels, mut order) = bridge.account_labels(account.id).await?;
        let root = format!("account:{}", account.email.to_lowercase());
        if let Some(ids) = settings.sidebar.label_order.get(&root) {
            order = ids
                .iter()
                .enumerate()
                .map(|(position, id)| (id.clone(), position as i64))
                .collect();
        }
        labeled.push(((*account).clone(), labels, order));
    }
    let smart: Vec<SmartMailbox> = settings.smart_mailboxes.clone();
    let mut entries = Vec::new();
    let visible = |key: &str, by_default: bool| settings.sidebar.visible(key, by_default);
    if visible("section:favorites", true) {
        entries.push(SidebarEntry::Heading(sections::Section::Favorites.title()));
        if let Some(favorites) = &settings.sidebar.favorites {
            let choices =
                crate::ui::sidebar::mailbox_choices(&labeled_for(&labeled), &smart, &vips(&settings));
            for favorite in favorites {
                if favorite.key == "vips" && favorite.name.is_empty() {
                    push_vips(&mut entries, &vips(&settings));
                } else if let Some(choice) =
                    choices.iter().find(|choice| choice.key == favorite.key)
                {
                    let name = if favorite.name.is_empty() {
                        choice.name.clone()
                    } else {
                        favorite.name.clone()
                    };
                    entries.push(SidebarEntry::Row {
                        mailbox: choice.mailbox.clone(),
                        name,
                        depth: 0,
                    });
                    if favorite.key == "all:flagged" {
                        push_flag_colors(&mut entries);
                    }
                }
            }
        } else {
            for &place in sections::LAYOUT[0].1 {
                push_place(&mut entries, place, &vips(&settings));
            }
        }
    }
    if visible("section:mailboxes", true) {
        entries.push(SidebarEntry::Heading(sections::Section::Mailboxes.title()));
        let mut places: Vec<sections::Place> = [
            sections::Place::Unified(Standard::Inbox),
            sections::Place::Unified(Standard::Flagged),
            sections::Place::FollowUp,
        ]
        .into_iter()
        .chain(sections::LAYOUT[1].1.iter().copied())
        .collect();
        places.sort_by_key(|place| {
            settings.sidebar.mailboxes.iter().position(|key| key == &place.key())
        });
        for place in places {
            let by_default = !matches!(
                place,
                sections::Place::Unified(Standard::Inbox | Standard::Flagged)
                    | sections::Place::FollowUp
            );
            if visible(&place.key(), by_default) {
                push_place(&mut entries, place, &vips(&settings));
                if place == sections::Place::Unified(Standard::Flagged) {
                    push_flag_colors(&mut entries);
                }
            }
        }
    }
    if !smart.is_empty() && visible("section:smart", true) {
        entries.push(SidebarEntry::Heading(sections::Section::Smart.title()));
        for mailbox in &smart {
            if visible(&format!("smart:{}", mailbox.id), true) {
                entries.push(SidebarEntry::Row {
                    mailbox: Mailbox::Smart(mailbox.clone()),
                    name: mailbox.name.clone(),
                    depth: 0,
                });
            }
        }
    }
    if !mail.is_empty() && visible("section:accounts", true) {
        entries.push(SidebarEntry::Heading(sections::Section::Accounts.title()));
    }
    for (account, labels, order) in &labeled {
        let root = format!("account:{}", account.email.to_lowercase());
        if !visible(&root, true) {
            continue;
        }
        let shown = settings
            .account_names
            .get(&account.email)
            .cloned()
            .unwrap_or_else(|| account.email.clone());
        entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Standard {
                account_id: account.id,
                which: Standard::Inbox,
            },
            name: shown,
            depth: 0,
        });
        push_account_mailboxes(&mut entries, account, &settings, &root);
        push_account_labels(&mut entries, account, labels, order, &settings, &root);
    }
    let sidebar: Vec<Mailbox> = entries
        .iter()
        .filter_map(|entry| match entry {
            SidebarEntry::Row { mailbox, .. } => Some(mailbox.clone()),
            SidebarEntry::Heading(_) => None,
        })
        .collect();
    let shown = sidebar.first().cloned().unwrap_or(Mailbox::Unified(Standard::Inbox));
    let view = View::default();
    let counts = bridge.counts(&sidebar, &shown, &view).await?;
    let labels = labeled
        .into_iter()
        .map(|(account, labels, order)| (account.id, (labels, order)))
        .collect();
    Ok(BuiltSidebar {
        entries,
        counts,
        labels,
    })
}

/// One VIP row plus a row per VIP, while there are any.
fn push_vips(entries: &mut Vec<SidebarEntry>, vips: &[(String, String)]) {
    if vips.is_empty() {
        return;
    }
    entries.push(SidebarEntry::Row {
        mailbox: Mailbox::Vips {
            emails: vips.iter().map(|(e, _)| e.clone()).collect(),
            name: gettext("VIPs"),
        },
        name: gettext("VIPs"),
        depth: 0,
    });
    for (email, name) in vips {
        entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Vips {
                emails: vec![email.clone()],
                name: name.clone(),
            },
            name: name.clone(),
            depth: 1,
        });
    }
}

/// One row per flag colour in use, under Flagged.
fn push_flag_colors(entries: &mut Vec<SidebarEntry>) {
    for color in FlagColor::ALL {
        entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Flag(color),
            name: color.name(),
            depth: 1,
        });
    }
}

/// The row, or run of rows, that one layout place stands for.
fn push_place(
    entries: &mut Vec<SidebarEntry>,
    place: crate::ui::sidebar::sections::Place,
    vips: &[(String, String)],
) {
    use crate::ui::sidebar::sections::Place;
    match place {
        Place::Unified(which) => entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Unified(which),
            name: which.unified_name(),
            depth: 0,
        }),
        Place::Vips => push_vips(entries, vips),
        Place::FlagColors => push_flag_colors(entries),
        Place::Outbox => entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Outbox,
            name: gettext("Outbox"),
            depth: 0,
        }),
        Place::Scheduled => entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Scheduled,
            name: gettext("Send Later"),
            depth: 0,
        }),
        Place::Reminders => entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Reminders,
            name: gettext("Remind Me"),
            depth: 0,
        }),
        Place::FollowUp => entries.push(SidebarEntry::Row {
            mailbox: Mailbox::FollowUp,
            name: gettext("Follow Up"),
            depth: 0,
        }),
        Place::Folder(folder) => entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Folder {
                account_id: None,
                folder,
            },
            name: mailrs_sync::mailbox::folder_name(folder),
            depth: 0,
        }),
    }
}

/// An account's standard mailboxes and folders, in its own order.
fn push_account_mailboxes(
    entries: &mut Vec<SidebarEntry>,
    account: &Account,
    settings: &crate::settings::Settings,
    root: &str,
) {
    use mailrs_domain::Folder;
    let mut roots: Vec<(String, Mailbox, String)> = Standard::ALL
        .into_iter()
        .map(|which| {
            (
                format!("{root}:{}", which.key()),
                Mailbox::Standard {
                    account_id: account.id,
                    which,
                },
                which.name(),
            )
        })
        .chain(Folder::ALL.into_iter().map(|folder| {
            (
                format!("{root}:{folder:?}"),
                Mailbox::Folder {
                    account_id: Some(account.id),
                    folder,
                },
                mailrs_sync::mailbox::folder_name(folder),
            )
        }))
        .collect();
    if let Some(order) = settings.sidebar.account_roots.get(root) {
        roots.sort_by_key(|(key, _, _)| order.iter().position(|item| item == key));
    }
    for (key, mailbox, name) in roots {
        if settings.sidebar.visible(&key, true) {
            entries.push(SidebarEntry::Row {
                mailbox,
                name,
                depth: 1,
            });
        }
    }
}

/// An account's labels under its heading, as a tree, in the merged store
/// and sidebar order the caller built.
fn push_account_labels(
    entries: &mut Vec<SidebarEntry>,
    account: &Account,
    labels: &[Label],
    order: &std::collections::HashMap<String, i64>,
    settings: &crate::settings::Settings,
    root: &str,
) {
    use crate::ui::sidebar::tree::label_rows;
    for row in label_rows(labels, order) {
        if !settings
            .sidebar
            .visible(&format!("{root}:label:{}", row.label.id), true)
        {
            continue;
        }
        entries.push(SidebarEntry::Row {
            mailbox: Mailbox::Label {
                account_id: account.id,
                label_id: row.label.id.clone(),
                name: row.label.name.replace('/', " › "),
            },
            name: row.leaf.to_string(),
            depth: 1 + row.depth,
        });
    }
}

/// VIPs as address and name.
fn vips(settings: &crate::settings::Settings) -> Vec<(String, String)> {
    settings.vips.iter().map(|(e, n)| (e.clone(), n.clone())).collect()
}

/// Accounts with their labels, for the Favorites choices. Positions ride
/// alongside but `mailbox_choices` only reads accounts and labels.
fn labeled_for(
    labeled: &[(Account, Vec<Label>, std::collections::HashMap<String, i64>)],
) -> Vec<(Account, Vec<Label>)> {
    labeled
        .iter()
        .map(|(account, labels, _)| (account.clone(), labels.clone()))
        .collect()
}

/// The unread total a Dock badge shows for `counts`: the unified inbox
/// while it has unread mail, else every account's inbox added up.
fn dock_total(counts: &Counts) -> i64 {
    let unified = counts
        .mailboxes
        .get(&Mailbox::Unified(Standard::Inbox))
        .copied()
        .unwrap_or(0);
    if unified > 0 {
        return unified;
    }
    counts
        .mailboxes
        .iter()
        .filter(|(mailbox, _)| {
            matches!(mailbox, Mailbox::Standard { which: Standard::Inbox, .. })
        })
        .map(|(_, count)| *count)
        .sum()
}

/// The tray's figures for `counts` and `accounts`: the Dock badge's
/// total, and each mail account's inbox count in the accounts' order,
/// named the way GTK's tray line names it.
fn tray_unread(counts: &Counts, accounts: &[Account]) -> (i64, Vec<AccountUnread>) {
    let accounts = mailrs_domain::mail_accounts(accounts)
        .into_iter()
        .map(|account| AccountUnread {
            id: account.id,
            email: account.email,
            unread: counts
                .mailboxes
                .get(&Mailbox::Standard {
                    account_id: account.id,
                    which: Standard::Inbox,
                })
                .copied()
                .unwrap_or(0),
        })
        .collect();
    (dock_total(counts), accounts)
}

/// Whether the login item starts the app at login, or `None` where no
/// login item exists or the demo is running: the demo goes quiet, the way
/// GTK's switch does there, and never reads the person's own item.
fn read_startup_login(demo: bool) -> Option<bool> {
    if demo {
        return None;
    }
    crate::autostart::path().map(|path| crate::autostart::is_enabled(&path))
}

/// Which permission `err` says the account left out, and how often GTK
/// asks for it, when `err` is one of the bridge's words for a
/// `Permitted::NeedsPermission` answer. Nothing else the bridge reports
/// says "permission" or "granted contacts access", so nothing else
/// matches; the pairing mirrors where the window asks for each one.
fn denied_permission(
    err: &anyhow::Error,
) -> Option<(
    crate::permission::Permission,
    crate::permission::Occasion,
)> {
    use crate::permission::{Occasion, Permission};
    let said = err.to_string();
    if said.contains("to keep contacts") {
        Some((Permission::ChangeContacts, Occasion::Needed))
    } else if said.contains("granted contacts access") {
        Some((Permission::Contacts, Occasion::Needed))
    } else if said.contains("to change its calendar") || said.contains("to write its calendar") {
        Some((Permission::Calendar, Occasion::Needed))
    } else if said.contains("permission") {
        Some((Permission::Settings, Occasion::Needed))
    } else {
        None
    }
}

/// Asks for the permission `err` names, when it names one: the kit
/// confirm dialog the Grant Access question uses, in GTK's words.
/// Anything else keeps its old shape. Every `Err(err)` arm below that
/// can carry a `Permitted::NeedsPermission` answer comes here instead
/// of growing its own toast.
fn ask_for_denied(
    shell: &mut MailShell,
    account_id: AccountId,
    err: &anyhow::Error,
    cx: &mut Context<MailShell>,
) -> bool {
    let Some((permission, occasion)) = denied_permission(err) else {
        return false;
    };
    shell.ask_permission(account_id, permission, occasion, cx);
    true
}

impl MailShell {
    /// Opens over `bridge` and loads the unified inbox on a background
    /// task, with the feed following behind it.
    pub fn new(bridge: Arc<Bridge>, cx: &mut Context<Self>) -> Self {
        // Read before the bridge moves into the shell.
        let text_size = bridge.text_size();
        let sidebar_width = bridge.column_width(crate::settings::MailColumn::Mailboxes);
        let list_width = bridge.column_width(crate::settings::MailColumn::Messages);
        let first_run_demo = bridge.demo() && std::env::var_os("MAILRS_DEMO_FIRST_RUN").is_some();
        let microsoft_sign_in = crate::ui::add_account::signs_in_to_microsoft(bridge.core());
        #[cfg(target_os = "macos")]
        let inline = Arc::new(super::inline::Inline::new(Arc::clone(&bridge)));
        #[cfg(target_os = "macos")]
        let (links, asked) = async_channel::unbounded::<String>();
        #[cfg(target_os = "macos")]
        let (heights, measured) = async_channel::unbounded::<(usize, f32)>();
        let mut shell = MailShell {
            updater: Updater::for_this_copy(bridge.demo()),
            bridge,
            sidebar: Vec::new(),
            calendar: None,
            calendar_open: false,
            calendar_list: Vec::new(),
            open_event: None,
            event_form: None,
            ics_preview: None,
            ics_invitations: Vec::new(),
            ics_targets: Vec::new(),
            ics_target: 0,
            ics_file: None,
            contacts_view: None,
            contact_open: None,
            save_offer: None,
            block_question: None,
            vacation: None,
            pending_vacation: None,
            pending_write: None,
            folders: None,
            rules_page: None,
            preferences: false,
            shortcuts: false,
            about: false,
            remind_form: None,
            search_query: None,
            pref_page: 0,
            startup_login: None,
            pref_sender_form: None,
            pref_remove: None,
            add_account: None,
            sidebar_hidden: false,
            customize_toolbar: None,
            customize_mailboxes: None,
            customize_page: 0,
            customize_favorites: None,
            customize_accounts: None,
            smart_edit: None,
            pref_servers: std::collections::HashMap::new(),
            pref_all_folders: std::collections::HashMap::new(),
            pref_space: std::collections::HashMap::new(),
            pref_space_asked: false,
            pref_pgp: None,
            pref_smime: None,
            key_busy: None,
            key_report: None,
            pref_signatures: std::collections::HashMap::new(),
            image_senders: Vec::new(),
            image_offer: None,
            rule_form: None,
            rule_takeover: None,
            hidden_page: None,
            scope_question: None,
            counts: Counts::default(),
            tray_counts: tokio::sync::watch::Sender::new((0, Vec::new())),
            #[cfg(target_os = "linux")]
            tray: None,
            #[cfg(target_os = "linux")]
            window_handle: None,
            #[cfg(target_os = "linux")]
            tray_started: false,
            dock_badge: crate::app::dock_badge::Badge::new(crate::APP_ID),
            notifier: None,
            issued: crate::notify::Issued::default(),
            notice_serial: 0,
            reminders_running: false,
            reminder_wake: 0,
            accounts: Vec::new(),
            accounts_read: false,
            first_run_demo,
            microsoft_sign_in,
            scope: Scope::default(),
            mailboxes: Vec::new(),
            selected_mailbox: 0,
            feed: ListFeed::default(),
            list: None,
            row_menu: None,
            sidebar_menu: None,
            sidebar_labels: std::collections::BTreeMap::new(),
            sidebar_bounds: Rc::new(RefCell::new(std::collections::HashMap::new())),
            sidebar_handles: std::collections::HashMap::new(),
            label_form: None,
            label_delete: None,
            pull: Pull::default(),
            rows: Vec::new(),
            inflight: std::collections::BTreeSet::new(),
            held: Loaded::nothing(),
            more: false,
            title: String::new(),
            subtitle: String::new(),
            empty_title: String::new(),
            empty_subtitle: String::new(),
            selected: std::collections::BTreeSet::new(),
            search: None,
            searching: None,
            category: Category::All,
            open: None,
            filter: ListFilter::default(),
            bodies: Vec::new(),
            thumbnails: Thumbnails::default(),
            #[cfg(target_os = "macos")]
            views: HashMap::new(),
            #[cfg(target_os = "macos")]
            inline,
            #[cfg(target_os = "macos")]
            view_heights: HashMap::new(),
            #[cfg(target_os = "macos")]
            heights: heights.clone(),
            find: None,
            details: std::collections::BTreeSet::new(),
            folded: std::collections::BTreeSet::new(),
            drag_over: None,
            label_over: None,
            label_bounds: Rc::new(RefCell::new(Vec::new())),
            mail_holds: MailHolds::default(),
            reader_scroll: ScrollHandle::new(),
            narrow_reader: false,
            collapsed: std::collections::BTreeSet::new(),
            focus: cx.focus_handle(),
            focused_once: false,
            text_size,
            #[cfg(target_os = "macos")]
            links: links.clone(),
            pending_link: None,
            toast: None,
            seen_toast: None,
            toast_serial: 0,
            pending_erase: None,
            permission_ask: None,
            permission_grant_cancel: None,
            asked_permissions: std::collections::HashSet::new(),
            pending_unsubscribe: None,
            smart_trash: None,
            smart_trash_remember: false,
            pending_missing_file: None,
            pending_readable: None,
            pending_send: None,
            send_serial: 0,
            sidebar_width: sidebar_width.unwrap_or(220.),
            // GTK asks for 360 points before anything is dragged.
            list_width: list_width.unwrap_or(360.),
            dragging: None,
            mailboxes_divider: cx.focus_handle(),
            messages_divider: cx.focus_handle(),
            detached: false,
            label_rows: Vec::new(),
            tag_rows: Vec::new(),
            new_label_in: None,
            applied_labels: std::collections::HashSet::new(),
            applied_tags: std::collections::HashSet::new(),
            new_label_entry: None,
            error: None,
            compose: None,
        };
        // The shell is the main window under `--gpui`, so sync keeps the
        // window-open pace rather than the tray's.
        shell.bridge.set_window_open(true);
        shell.reload_all(cx);
        // A page's link arrives here, off the web view's own thread.
        #[cfg(target_os = "macos")]
        cx.spawn(async move |this, cx| {
            while let Ok(url) = asked.recv().await {
                let _ = this.update(cx, |this, cx| this.link_clicked(url, cx));
            }
        })
        .detach();
        // A page's measured height arrives here. A page that reports the
        // same height again, as a picture finishing changes nothing, keeps
        // the frame.
        #[cfg(target_os = "macos")]
        cx.spawn(async move |this, cx| {
            while let Ok((index, height)) = measured.recv().await {
                let _ = this.update(cx, |this, cx| {
                    let was = this.view_heights.get(&index).copied();
                    if was.is_none_or(|was| (was - height).abs() > 0.5) {
                        this.view_heights.insert(index, height.max(80.0));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        shell.watch_notifications(cx);
        shell.follow_events(cx);
        shell.start_event_reminders(cx);
        shell.start_update_checks(cx);
        // The senders the person already allowed keep their pictures on
        // the first frame, not after a round trip.
        shell.reload_image_senders(cx);
        shell
    }

    /// Reads the allowed-pictures list in from the store, the way the GTK
    /// reader keeps its copy.
    fn reload_image_senders(&mut self, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let list = bridge.image_senders().await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.image_senders = list;
                cx.notify();
            });
        })
        .detach();
    }

    /// Records the answer to the reader's pictures question and rebuilds
    /// the pages so the pictures come through.
    fn allow_images(&mut self, sender: String, whole_domain: bool, cx: &mut Context<Self>) {
        self.image_offer = None;
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let done = bridge.allow_images_from(sender, whole_domain).await;
            let _ = this.update(cx, |this, cx| match done {
                Ok(()) => {
                    #[cfg(target_os = "macos")]
                    this.views.clear();
                    this.reload_image_senders(cx);
                    cx.notify();
                }
                Err(err) => {
                    this.error = Some(err.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// One conversation in a window of its own, the way GTK's detached
    /// window shows it: no list, no search, and the reader over the
    /// thread it was opened on.
    pub fn detached(
        bridge: Arc<Bridge>,
        key: (AccountId, String),
        cx: &mut Context<Self>,
    ) -> Self {
        let mut shell = Self::new(bridge, cx);
        shell.detached = true;
        shell.selected.insert(key.clone());
        shell.open_thread(key, cx);
        shell
    }

    /// The search field, built once the window is at hand: making one
    /// needs the window, which the constructor never sees. Typing in it
    /// lists the stored matches the way the GTK search does.
    fn search_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(search) = &self.search {
            return search.clone();
        }
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(gettext("Search mail, e.g. from:ann has:attachment"))
        });
        cx.subscribe(&search, |this: &mut MailShell, state, event, cx| {
            if !matches!(event, &InputEvent::Change) {
                return;
            }
            let query = state.read(cx).value().to_string();
            this.run_search(query, cx);
        })
        .detach();
        self.search = Some(search.clone());
        search
    }

    /// Searches the stored mail for what the field holds, the way the
    /// GTK run lists stored matches while the person is still typing.
    fn run_search(&mut self, query: String, cx: &mut Context<Self>) {
        // Typing on gives up on the servers' answer to the last query.
        if let Some(stop) = self.searching.take() {
            stop.stop();
        }
        if query.is_empty() {
            self.search_query = None;
            let ticket = self.feed.shown();
            self.load_first_page(ticket, cx);
            return;
        }
        self.search_query = Some(query.clone());
        self.load_search_page(query, cx);
    }

    /// The unread total the Dock badge shows: every account's inbox, the
    /// way the tray and the Dock count where the sidebar shows its own.
    fn dock_total(&self) -> i64 {
        dock_total(&self.counts)
    }

    /// Draws the unread total on the app icon: the badge counts what the
    /// list counts.
    fn show_dock_badge(&self) {
        self.dock_badge.show(self.dock_total());
    }

    /// Hands the tray the figures the sidebar just built, so the icon's
    /// count and its account lines are the ones on screen.
    fn show_tray_unread(&self) {
        self.tray_counts
            .send_replace(tray_unread(&self.counts, &self.accounts));
    }

    /// Remembers the window this shell is the root of, and starts the
    /// Linux tray on the first frame, when the window at hand is the main
    /// one: a detached conversation's tray would act on a window with no
    /// list, and the demo starts none, as GTK's tray starts none.
    #[cfg(target_os = "linux")]
    fn note_window(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.window_handle = Some(window.window_handle());
        if !self.tray_started && !self.detached && !self.bridge.demo() {
            self.tray_started = true;
            self.start_tray(cx);
        }
    }

    /// Registers the StatusNotifierItem GTK shows, on the core's runtime
    /// the way GTK does, and carries its menu's commands into this
    /// shell's own actions. The icon takes each count as it comes, in
    /// order, through the same follow the GTK window uses.
    #[cfg(target_os = "linux")]
    fn start_tray(&mut self, cx: &mut Context<Self>) {
        let (commands, received) = async_channel::unbounded();
        // The menu offers the release the moment one is on offer, and a
        // check only while this copy updates itself, as GTK's tray does.
        let update = self
            .updater
            .as_ref()
            .and_then(|updater| offered_version(&updater.state()));
        let tray = MailTray {
            unread: 0,
            accounts: Vec::new(),
            commands,
            can_update: self.updater.is_some(),
            update,
            icon_theme_path: crate::tray::installed_icons(),
        };
        let counts = self.tray_counts.subscribe();
        let core = Arc::clone(self.bridge.core());
        let (handles, arrived) = async_channel::bounded(1);
        core.spawn(async move {
            match tray.disable_dbus_name(true).spawn().await {
                Ok(handle) => {
                    let _ = handles.try_send(handle.clone());
                    crate::app::tray_feed::follow(counts, move |(total, accounts)| {
                        let handle = handle.clone();
                        async move {
                            handle
                                .update(move |tray: &mut MailTray| {
                                    tray.unread = total;
                                    tray.accounts = accounts;
                                })
                                .await;
                        }
                    })
                    .await;
                }
                Err(err) => tracing::warn!(error = %err, "could not add the tray icon"),
            }
        });
        cx.spawn(async move |this, cx| {
            let Ok(handle) = arrived.recv().await else {
                return;
            };
            // The window can close while the icon is still coming up;
            // then nothing would ever take the icon down.
            if this
                .update(cx, |this, _| this.tray = Some(handle.clone()))
                .is_err()
            {
                handle.shutdown();
                return;
            }
            while let Ok(command) = received.recv().await {
                if this
                    .update(cx, |this, cx| this.carry_tray_command(command, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// Carries out one command from the tray's menu, the way the GTK
    /// window carries the same command from its own.
    #[cfg(target_os = "linux")]
    fn carry_tray_command(&mut self, command: TrayCommand, cx: &mut Context<Self>) {
        match command {
            TrayCommand::ReadAll => self.read_all(cx),
            TrayCommand::Toggle => self.toggle_window(cx),
            TrayCommand::Open => self.raise_window(cx),
            TrayCommand::OpenInbox(account_id) => self.show_inbox_of(account_id, cx),
            TrayCommand::Compose => {
                self.raise_window(cx);
                self.new_message(cx);
            }
            TrayCommand::Check => self.check_for_mail(cx),
            TrayCommand::CheckForUpdates => self.check_for_updates(true, cx),
            TrayCommand::InstallUpdate => self.install_update(cx),
            TrayCommand::WhatsNew => self.open_release_notes(),
            TrayCommand::Quit => cx.quit(),
        }
    }

    /// The panel's click: a window in front steps aside, and one behind
    /// another window comes back. GTK closes its window here and keeps
    /// running in the tray; GPUI quits with its last window, so the window
    /// minimizes instead and the app stays up.
    #[cfg(target_os = "linux")]
    fn toggle_window(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.window_handle else {
            return;
        };
        let _ = handle.update(cx, |_, window, cx| {
            if window.is_window_active() {
                window.minimize_window();
            } else {
                cx.activate(true);
                window.activate_window();
            }
        });
    }

    /// Brings the window back from wherever the panel put it.
    #[cfg(target_os = "linux")]
    fn raise_window(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.window_handle else {
            return;
        };
        let _ = handle.update(cx, |_, window, cx| {
            cx.activate(true);
            window.activate_window();
        });
    }

    /// Shows the window on `account_id`'s inbox, as the sidebar's Inbox
    /// row under that account does. A tray line can outlive its account,
    /// and then the window opens as it is.
    #[cfg(target_os = "linux")]
    fn show_inbox_of(&mut self, account_id: AccountId, cx: &mut Context<Self>) {
        self.raise_window(cx);
        let inbox = Mailbox::Standard {
            account_id,
            which: Standard::Inbox,
        };
        if self.mailboxes.contains(&inbox) {
            self.select_sidebar(inbox, cx);
        }
    }

    /// Marks the unread mail in every account's inbox read, the tray's
    /// Mark All as Read, as the GTK window does: each page asks its
    /// server, the list and the sidebar are read again when anything went
    /// read, and a failure comes back as the window's toast.
    #[cfg(target_os = "linux")]
    fn read_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<AccountId> = mailrs_domain::mail_accounts(&self.accounts)
            .into_iter()
            .map(|account| account.id)
            .collect();
        let core = Arc::clone(self.bridge.core());
        cx.spawn(async move |this, cx| {
            let read = core.read_inboxes(ids).await;
            let toast = read.failed.first().map(|(_, reason)| {
                fill(
                    &gettext("Could not mark all mail as read: {reason}"),
                    &[("reason", reason)],
                )
            });
            let went_read = read.read > 0;
            let _ = this.update(cx, |this, cx| {
                if let Some(toast) = toast {
                    this.toast = Some(toast);
                }
                if went_read {
                    this.request_listing(cx);
                    this.refresh_sidebar(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the desktop's notification delivery and carries out the
    /// clicks it hands back, the way the GTK window does. The events
    /// themselves arrive on [`Self::follow_events`], so one reader sees
    /// each change and none is lost to a second one.
    fn watch_notifications(&mut self, cx: &mut Context<Self>) {
        use crate::app::notifications::Headless;
        let (mut notifier, clicks) = Headless::new(self.bridge.demo());
        // macOS retires its posting queue on the main thread; Linux's
        // worker is a thread of its own.
        if let Some(retire) = notifier.take_retire() {
            let retiring = cx.foreground_executor().spawn(retire);
            retiring.detach();
        }
        self.notifier = Some(notifier);
        cx.notify();
        cx.spawn(async move |this, cx| {
            while let Ok((actions, key)) = clicks.recv().await {
                let carried = this
                    .update(cx, |this, cx| this.carry_click(&actions, &key, cx))
                    .unwrap_or(false);
                if !carried {
                    break;
                }
            }
        })
        .detach();
    }

    /// Starts the event reminder check, the way the GTK window does when
    /// it opens: one check, then a timer for the next. The demo posts
    /// nothing, as its new-mail notices post nothing.
    fn start_event_reminders(&mut self, cx: &mut Context<Self>) {
        if self.bridge.demo()
            || REMINDERS_STARTED.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        self.check_event_reminders(cx);
    }

    /// Reads the store, posts what is due, records it, and sets the
    /// timer, the way the GTK window's check does. A call while a check
    /// runs is dropped: the running one sets the timer when it ends.
    fn check_event_reminders(&mut self, cx: &mut Context<Self>) {
        if self.reminders_running {
            return;
        }
        self.reminders_running = true;
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let now = now_millis();
            let read = bridge.event_reminders(now).await;
            let next = match read {
                Ok(read) => {
                    let enabled = bridge.settings().event_reminders;
                    let plan = plan::plan(
                        &read.occurrences,
                        &read.calendars,
                        &read.log,
                        now,
                        enabled,
                    );
                    let done: Vec<(Key, mailrs_domain::EpochMillis)> = plan
                        .post
                        .iter()
                        .chain(&plan.quiet)
                        .map(|due| (due.key.clone(), due.ends))
                        .collect();
                    // Posting is the shell's own step, so it runs on this
                    // thread; the record waits its turn on the store
                    // before the next check is set.
                    let posted = this.update(cx, |this, _| {
                        for due in &plan.post {
                            this.post_reminder(due, now);
                        }
                    });
                    if posted.is_err() {
                        return;
                    }
                    if let Err(err) = bridge.mark_event_reminders_shown(done, now).await {
                        tracing::warn!(
                            error = %err,
                            "could not record the event reminders shown"
                        );
                    }
                    plan.next
                }
                Err(err) => {
                    tracing::warn!(error = %err, "could not read the calendar for reminders");
                    None
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.reminders_running = false;
                this.wake_reminders_at(next, now, cx);
            });
        })
        .detach();
    }

    /// Puts a timer in place for the next check, leaving any timer an
    /// earlier check set to stop when it wakes.
    fn wake_reminders_at(
        &mut self,
        next: Option<mailrs_domain::EpochMillis>,
        now: mailrs_domain::EpochMillis,
        cx: &mut Context<Self>,
    ) {
        self.reminder_wake = self.reminder_wake.wrapping_add(1);
        let serial = self.reminder_wake;
        let wait = plan::wait(next, now);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                if this.reminder_wake == serial {
                    this.check_event_reminders(cx);
                }
            });
        })
        .detach();
    }

    /// Posts one reminder through the same delivery as the GTK window,
    /// with the words and buttons `event_reminders::notice` builds.
    fn post_reminder(&self, due: &Due, now: mailrs_domain::EpochMillis) {
        use crate::app::notifications::{Action, Actions};
        let Some(notifier) = self.notifier.as_ref() else {
            return;
        };
        let shown = notice::notice(due, now, &chrono::Local);
        notifier.post(
            &shown.id,
            &shown.title,
            "",
            &shown.body,
            Actions {
                open: Some(Action::OpenEvent),
                target: shown.target.clone(),
                buttons: shown
                    .buttons
                    .iter()
                    .map(|button| match button {
                        notice::Button::Join => Action::Join,
                        notice::Button::Snooze => Action::Snooze,
                    })
                    .collect(),
            },
        );
        tracing::info!(
            event = %due.key.event,
            minutes = due.key.minutes,
            "posted an event reminder"
        );
    }

    /// Reads the mail behind new arrivals and announces what deserves
    /// it, the way the GTK window does: rules run first, the open
    /// conversation is skipped, and the person who turned previews off
    /// hears only how much mail arrived.
    fn announce_found(
        &mut self,
        account_id: mailrs_domain::AccountId,
        message_ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if self.bridge.demo() || !self.bridge.settings().notifications {
            return;
        }
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            if bridge.rules_here(account_id)
                && let Err(err) = bridge.run_rules(account_id).await
            {
                tracing::warn!(account = account_id, %err, "local rules did not run");
                return;
            }
            let found = match bridge.announced_messages(account_id, message_ids).await {
                Ok(found) => found,
                Err(err) => {
                    tracing::warn!(account = account_id, %err, "could not read the mail behind a notification");
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| this.announce_ready(account_id, found, cx));
        })
        .detach();
    }

    /// Announces the new mail the store holds, fetching longer snippets
    /// where the settings show them, and withdraws the notices whose
    /// mail was read elsewhere meanwhile.
    fn announce_ready(
        &mut self,
        account_id: mailrs_domain::AccountId,
        mut found: Vec<mailrs_domain::MessageMeta>,
        cx: &mut Context<Self>,
    ) {
        use crate::app::announce;
        let settings = self.bridge.settings();
        let viewed = self.open.clone().map(|(account_id, thread_id)| {
            mailrs_domain::Target { account_id, thread_id, message_id: None }
        });
        found.retain(|m| announce::eligible(m, &settings, viewed.as_ref()));
        if found.is_empty() {
            return;
        }
        let targets = announce::preview_targets(&found, &settings);
        let bridge = Arc::clone(&self.bridge);
        let length = settings.notification_preview_length.characters();
        cx.spawn(async move |this, cx| {
            let mut previews = std::collections::HashMap::new();
            for target in targets {
                match bridge.preview_up_to(target.clone(), length).await {
                    Ok(Some(text)) => {
                        previews.insert(target.message_id.clone().unwrap_or_default(), text);
                    }
                    Ok(None) => {}
                    Err(err) => tracing::debug!(%err, "notification preview unavailable"),
                }
            }
            let _ = this.update(cx, |this, cx| {
                for message in &mut found {
                    if let Some(preview) = previews.remove(&message.id) {
                        message.snippet = preview;
                    }
                }
                let threads: Vec<String> =
                    found.iter().map(|m| m.thread_id.clone()).collect();
                this.post_notices(found, &settings);
                this.settle_notifications(account_id, &threads, cx);
            });
        })
        .detach();
    }

    /// Posts the notices for `found` through the desktop's delivery,
    /// each under a fresh token, the way the GTK window posts them.
    fn post_notices(
        &mut self,
        found: Vec<mailrs_domain::MessageMeta>,
        settings: &crate::settings::Settings,
    ) {
        use crate::notify;
        let Some(notifier) = self.notifier.as_ref() else {
            return;
        };
        for notice in notify::notices(
            found.clone(),
            settings.notification_previews,
            settings.notification_message_preview,
            settings.notification_bold_subject,
            settings.notification_preview_length,
            settings.notification_buttons.clone(),
        ) {
            self.notice_serial += 1;
            let token = format!("gpui-{}", self.notice_serial);
            let evicted = match &notice.target {
                Some(target) => self.issued.issue(
                    token.clone(),
                    target.clone(),
                    notice.buttons.clone(),
                ),
                None => self.issued.issue_summary(token.clone(), notice.counted.clone()),
            };
            if let Some(old) = evicted {
                notifier.withdraw(&old);
            }
            notifier.post(
                &token,
                &notice.title,
                &notice.subtitle,
                &notice.body,
                crate::app::notifications::Actions {
                    open: notice.target.as_ref().map(|_| crate::app::notifications::Action::OpenMail),
                    target: token.clone(),
                    buttons: notice
                        .buttons
                        .iter()
                        .map(|&button| crate::app::notifications::Action::Mail(button))
                        .collect(),
                },
            );
        }
    }

    /// Withdraws the notices whose counted mail no longer counts: read,
    /// filed elsewhere, or no longer held, the way the GTK window
    /// settles read mail.
    fn settle_notifications(
        &mut self,
        account_id: mailrs_domain::AccountId,
        thread_ids: &[String],
        cx: &mut Context<Self>,
    ) {
        use crate::notify;
        let asked = self.issued.in_threads(account_id, thread_ids);
        if asked.is_empty() {
            return;
        }
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let ids: Vec<String> = asked.iter().flat_map(|(_, ids)| ids.clone()).collect();
            let still = match bridge.still_unread(account_id, &ids).await {
                Ok(still) => still,
                Err(err) => {
                    tracing::warn!(error = %err, "could not read the mail behind a notification");
                    return;
                }
            };
            let _ = this.update(cx, |this, _| {
                let Some(notifier) = this.notifier.as_ref() else {
                    return;
                };
                for (token, ids) in asked {
                    if this.issued.settle(&token, &notify::settled_among(&ids, &still)) {
                        notifier.withdraw(&token);
                    }
                }
            });
        })
        .detach();
    }

    /// Carries out a notification click: the body opens the conversation,
    /// a button acts on its message, and Reply opens the composer on it.
    /// False when the shell is gone.
    fn carry_click(
        &mut self,
        actions: &crate::app::notifications::Actions,
        key: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        use crate::notify;
        use crate::app::notifications::Action;
        // Both deliveries name the body and the buttons by position. A
        // button is carried out by the key `Issued` recorded for it, so
        // a token no copy handed out still asks for nothing.
        let key = match actions.chosen(key) {
            Some(Some(choice @ (Action::OpenEvent | Action::Join | Action::Snooze))) => {
                return self.reminder_click(choice, &actions.target, cx);
            }
            Some(Some(Action::Mail(button))) => button.key(),
            _ => key,
        };
        let parameter = notify::parameter(&actions.target, key);
        let Some(request) = self.issued.request(&parameter) else {
            return true;
        };
        let notify::Request { target, choice } = request;
        match choice {
            notify::Choice::Open => {
                self.open_thread((target.account_id, target.thread_id), cx);
            }
            notify::Choice::Button(notify::Button::Reply) => {
                self.open_thread((target.account_id, target.thread_id.clone()), cx);
                self.open_compose(
                    target,
                    crate::compose::ReplyKind::Reply,
                    notify::Button::Reply.label(),
                    cx,
                );
            }
            notify::Choice::Button(button) => {
                let Some(action) = button.action() else {
                    return true;
                };
                let bridge = Arc::clone(&self.bridge);
                cx.spawn(async move |this, cx| {
                    let message = match target.message_id.clone() {
                        Some(id) => bridge.message_now(target.account_id, &id).await.ok().flatten(),
                        None => None,
                    };
                    let _ = this.update(cx, |this, cx| match message {
                        Some(message) if notify::still_applies(button, &message) => {
                            this.run_targets(vec![target], action, cx);
                        }
                        _ => {}
                    });
                })
                .detach();
            }
        }
        true
    }

    /// Carries out a reminder's click: Open Event shows it on the
    /// calendar, Join opens its call, and Snooze puts it off. The target
    /// is the reminder's key, as GTK's reminder actions take it.
    fn reminder_click(
        &mut self,
        action: crate::app::notifications::Action,
        target: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        use crate::app::notifications::Action;
        let Some(key) = notice::key_of(target) else {
            return true;
        };
        match action {
            Action::OpenEvent => self.show_reminder_event(key, cx),
            Action::Join => self.join_reminder(key, cx),
            Action::Snooze => self.snooze_reminder(key, cx),
            Action::OpenMail | Action::Mail(_) => {}
        }
        true
    }

    /// Brings the window forward and opens the reminder's occurrence on
    /// the calendar page, the way GTK's `show-event` does.
    fn show_reminder_event(&mut self, key: Key, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let all_day = bridge
                .calendar_event(key.account_id, key.calendar.clone(), key.event.clone())
                .await
                .ok()
                .flatten()
                .is_some_and(|event| event.all_day);
            let day = crate::ui::calendar::run::date_of(key.start, all_day);
            let _ = this.update(cx, |this, cx| {
                cx.activate(true);
                #[cfg(target_os = "macos")]
                this.views.clear();
                if this.calendar.is_none() {
                    this.calendar = Some(CalendarPage {
                        kind: CalendarKind::Month,
                        range: crate::ui::calendar::range::Range::around(
                            crate::ui::calendar::range::ViewKind::Month,
                            chrono::Local::now().date_naive(),
                        ),
                        occurrences: Vec::new(),
                        focus: None,
                    });
                }
                this.calendar_open = true;
                if let Some(page) = this.calendar.as_mut() {
                    page.kind = CalendarKind::Day;
                    page.range = crate::ui::calendar::range::Range::around(
                        crate::ui::calendar::range::ViewKind::Day,
                        day,
                    );
                    page.focus = Some(key);
                }
                this.load_calendar(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the event's call, reading the link from the stored event
    /// rather than the notification, the way GTK's `join-event` does.
    fn join_reminder(&mut self, key: Key, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |_, _| {
            let found = bridge
                .calendar_event(key.account_id, key.calendar.clone(), key.event.clone())
                .await;
            let Some(link) = found
                .ok()
                .flatten()
                .and_then(|event| event.conference)
                .filter(|link| notice::joinable(link))
            else {
                return;
            };
            bridge.open_url(&link);
        })
        .detach();
    }

    /// Puts the reminder off by [`SNOOZE`], records the new time under
    /// the same key GTK uses, and checks again at once.
    fn snooze_reminder(&mut self, key: Key, cx: &mut Context<Self>) {
        // Some notification servers keep a notification after a button
        // is pressed; this one comes back later instead.
        if let Some(notifier) = self.notifier.as_ref() {
            notifier.withdraw(&plan::notification_id(&key));
        }
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let now = now_millis();
            if let Err(err) = bridge.snooze_event_reminder(key, now, now + SNOOZE).await {
                tracing::warn!(error = %err, "could not snooze the event reminder");
            }
            let _ = this.update(cx, |this, cx| this.check_event_reminders(cx));
        })
        .detach();
    }

    /// Rebuilds the sidebar rows and rereads their counts, without moving
    /// the selection: a change event leaves the open mailbox alone.
    fn refresh_sidebar(&mut self, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        let accounts = self.accounts.clone();
        cx.spawn(async move |this, cx| {
            let mailbox = build_sidebar(&bridge, &accounts).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(mailbox) = mailbox {
                    this.sidebar = mailbox.entries;
                    this.counts = mailbox.counts;
                    this.sidebar_labels = mailbox.labels;
                    this.mailboxes = this
                        .sidebar
                        .iter()
                        .filter_map(|entry| match entry {
                            SidebarEntry::Row { mailbox, .. } => Some(mailbox.clone()),
                            SidebarEntry::Heading(_) => None,
                        })
                        .collect();
                    // The rows were rebuilt; the old index may point
                    // past the same mailbox, so keep the mailbox, not the
                    // number.
                    let showing = this.showing().cloned();
                    this.selected_mailbox = showing
                        .and_then(|mailbox| this.mailboxes.iter().position(|m| *m == mailbox))
                        .unwrap_or(0);
                }
                this.show_dock_badge();
                this.show_tray_unread();
                cx.notify();
            });
        })
        .detach();
    }

    /// Pokes every account and relists, the way the menu's Check for
    /// Mail does: the pull gesture and the action run through here.
    /// Opens Preferences, asking each account's server how full its
    /// mailbox is as the dialog comes up, the way GTK's page does.
    fn open_preferences(&mut self, cx: &mut Context<Self>) {
        self.preferences = true;
        self.startup_login = read_startup_login(self.bridge.demo());
        self.pref_space_asked = true;
        self.pref_space.clear();
        self.read_keyrings(cx);
        let bridge = Arc::clone(&self.bridge);
        let accounts: Vec<mailrs_domain::AccountId> =
            self.accounts.iter().map(|account| account.id).collect();
        cx.spawn(async move |this, cx| {
            for id in accounts {
                let all = bridge.all_folders(id).await;
                let lines = bridge.server_lines(id).await;
                let _ = this.update(cx, |this, cx| {
                    this.pref_all_folders.insert(id, all);
                    this.pref_servers.insert(
                        id,
                        lines
                            .into_iter()
                            .map(|line| (line.title, line.subtitle))
                            .collect(),
                    );
                    cx.notify();
                });
                let read = bridge.storage(id).await;
                let _ = this.update(cx, |this, cx| {
                    this.pref_space.insert(id, read.ok().flatten());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Reads what gpg and gpgsm hold for the Encryption page, the way
    /// GTK's fill_protection reads its rows: when the dialog opens, and
    /// again after an import.
    fn read_keyrings(&mut self, cx: &mut Context<Self>) {
        self.pref_pgp = None;
        self.pref_smime = None;
        let bridge = Arc::clone(&self.bridge);
        let addresses = self.signing_addresses();
        let (gpg, gpgsm) = (bridge.has_gpg(), bridge.has_gpgsm());
        cx.spawn(async move |this, cx| {
            if gpg {
                let ring = bridge.pgp_keyring(addresses.clone()).await;
                let _ = this.update(cx, |this, cx| {
                    this.pref_pgp = Some(ring);
                    cx.notify();
                });
            }
            if gpgsm {
                let ring = bridge.smime_keyring(addresses).await;
                let _ = this.update(cx, |this, cx| {
                    this.pref_smime = Some(ring);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Every address the person sends from, the list GTK's signing rows
    /// ask gpg and gpgsm about.
    fn signing_addresses(&self) -> Vec<String> {
        let mut addresses: Vec<String> =
            self.accounts.iter().map(|account| account.email.clone()).collect();
        for alias in self.bridge.settings().send_as.values().flatten() {
            addresses.push(alias.email.clone());
        }
        addresses.sort();
        addresses.dedup();
        addresses
    }

    /// Asks for the file that holds a key or a certificate for `kind`,
    /// then imports it through the bridge.
    fn pick_keys(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if self.key_busy.is_some() {
            return;
        }
        self.key_busy = Some(kind);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let chooser = match kind {
                Kind::Pgp => rfd::AsyncFileDialog::new()
                    .set_title(gettext("Import OpenPGP Keys"))
                    .add_filter(gettext("OpenPGP Keys"), &["asc", "gpg", "pgp", "key"]),
                Kind::Smime => rfd::AsyncFileDialog::new()
                    .set_title(gettext("Import S/MIME Certificates"))
                    .add_filter(gettext("Certificates"), &["p12", "pfx", "pem", "crt", "cer"]),
            }
            .add_filter(gettext("All Files"), &["*"]);
            let Some(picked) = chooser.pick_file().await else {
                let _ = this.update(cx, |this, cx| {
                    this.key_busy = None;
                    cx.notify();
                });
                return;
            };
            let named = picked.file_name();
            let read = std::fs::read(picked.path());
            let _ = this.update(cx, |this, cx| {
                this.key_busy = None;
                match read {
                    Ok(bytes) => this.import_keys(kind, Arc::new(bytes), cx),
                    Err(err) => {
                        let said = key_import::report(
                            kind,
                            Err(key_import::unreadable(&named, &err.to_string())),
                        );
                        this.key_report = Some(KeyReport {
                            kind,
                            said,
                            bytes: None,
                        });
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Imports `bytes` for `kind`, then opens GTK's dialog over what came
    /// in and reads the two rows again when anything did.
    fn import_keys(&mut self, kind: Kind, bytes: Arc<Vec<u8>>, cx: &mut Context<Self>) {
        self.key_busy = Some(kind);
        self.key_report = None;
        cx.notify();
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let ran = bridge.import_keys(kind, bytes.as_ref().clone()).await;
            let _ = this.update(cx, |this, cx| {
                this.key_busy = None;
                let said = key_import::report(
                    kind,
                    ran.as_ref()
                        .map(|found| found.as_slice())
                        .map_err(Clone::clone),
                );
                if ran.is_ok() {
                    this.read_keyrings(cx);
                }
                this.key_report = Some(KeyReport {
                    kind,
                    said,
                    bytes: Some(bytes),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// The Startup page's update section: GTK's daily-check switch and
    /// Check for Updates row, and the same row's install, restart and log
    /// entries as the state moves. A copy that does not update itself
    /// names who does, or shows nothing, as GTK's page does.
    fn update_rows(&self, cx: &mut Context<Self>, rows: Div) -> Div {
        use crate::settings::Change;
        let colors = cx.theme().colors;
        let Some(updater) = self.updater.as_ref() else {
            let Some(updated_by) = crate::packaging::BUILT_FOR.updated_by() else {
                return rows;
            };
            return rows.child(
                div()
                    .id("pref-row-updates")
                    .v_flex()
                    .gap_1()
                    .child(UiLabel::new(gettext("Updates")).id("pref-row-updates-label"))
                    .child(
                        UiLabel::new(updated_by.line())
                            .id("pref-row-updates-note")
                            .text_size(rems(0.85))
                            .text_color(colors.muted_foreground),
                    ),
            );
        };
        let on = self.bridge.settings().check_for_updates;
        let entry = update_entry(&updater.state());
        let toggle = cx.entity().downgrade();
        let run = cx.entity().downgrade();
        let mut rows = rows.child(
            div()
                .id("pref-row-update-check".to_string())
                .h_flex()
                .justify_between()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .v_flex()
                        .child(
                            UiLabel::new(gettext("Check for Updates"))
                                .id("pref-row-update-check-label"),
                        )
                        .child(
                            UiLabel::new(gettext("Look for a new release once a day"))
                                .id("pref-row-update-check-sub")
                                .text_size(rems(0.8))
                                .text_color(colors.muted_foreground),
                        ),
                )
                .child(
                    Switch::new("pref-update-check")
                        .checked(on)
                        .accessibility_label(gettext("Check for Updates"))
                        .on_click(cx.listener(move |_this, checked: &bool, _, cx| {
                            let _ = toggle.update(cx, |this, cx| {
                                this.apply_preference(Change::CheckForUpdates(*checked), cx);
                            });
                        })),
                ),
        );
        rows = rows.child(
            div()
                .id("pref-row-update-now".to_string())
                .h_flex()
                .justify_between()
                .items_center()
                .gap_3()
                .child(
                    Button::new("pref-update-now")
                        .ghost()
                        .compact()
                        .label(entry.label)
                        .disabled(!entry.enabled)
                        .on_click(move |_, _, cx| {
                            let _ = run.update(cx, |this, cx| this.run_update_entry(cx));
                        }),
                )
                .child(
                    UiLabel::new(entry.status)
                        .id("pref-update-state")
                        .text_size(rems(0.85))
                        .text_color(colors.muted_foreground),
                ),
        );
        // The path has no spaces to break at, so it gets the row's whole
        // width rather than sharing it with the button above.
        if let Some(log) = entry.log {
            rows = rows.child(
                UiLabel::new(fill(
                    &gettext("The installer's log is at {path}"),
                    &[("path", &log.display().to_string())],
                ))
                .id("pref-update-log")
                .text_size(rems(0.85))
                .text_color(colors.muted_foreground)
                .w_full()
                .min_w_0(),
            );
        }
        rows
    }

    /// Runs the update row's one button for the state on screen.
    fn run_update_entry(&mut self, cx: &mut Context<Self>) {
        match self.updater.as_ref().map(Updater::state) {
            Some(State::Available(_)) => self.install_update(cx),
            Some(State::Installed(_)) => self.restart_for_update(true, cx),
            Some(State::Failed { log, .. }) => open_external(&log.display().to_string()),
            Some(State::Idle | State::Current | State::Unreachable) => {
                self.check_for_updates(true, cx);
            }
            Some(State::Checking | State::Installing(_)) | None => {}
        }
    }

    /// Opens the page the release on offer names, as the tray's What's New
    /// line does.
    fn open_release_notes(&self) {
        if let Some(State::Available(release)) = self.updater.as_ref().map(Updater::state) {
            open_external(&release.page);
        }
    }

    /// Puts one update state in the updater, on screen and in the tray's
    /// menu.
    fn set_update_state(&mut self, state: State, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        let update = offered_version(&state);
        if let Some(updater) = &self.updater {
            updater.set(state);
        }
        #[cfg(target_os = "linux")]
        self.show_tray_update(update);
        cx.notify();
    }

    /// Hands the tray the version its menu offers, the way GTK's window
    /// hands over each state.
    #[cfg(target_os = "linux")]
    fn show_tray_update(&self, update: Option<String>) {
        let Some(handle) = self.tray.clone() else {
            return;
        };
        Arc::clone(self.bridge.core()).spawn(async move {
            handle
                .update(move |tray: &mut MailTray| tray.update = update)
                .await;
        });
    }

    /// Starts the daily check once the app has settled, as GTK's window
    /// does, so the check-for-updates switch means what it says. A copy
    /// that never updates itself starts no timer.
    fn start_update_checks(&mut self, cx: &mut Context<Self>) {
        if self.updater.is_none()
            || UPDATE_CHECKS_STARTED.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FIRST_UPDATE_CHECK).await;
            loop {
                if this
                    .update(cx, |this, cx| this.check_for_updates(false, cx))
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(UPDATE_TICK).await;
            }
        })
        .detach();
    }

    /// Asks GitHub for the latest release through the updater's own
    /// client, as GTK's check does: an asked check always answers,
    /// recording when it ran; a timed one is due once a day, and a
    /// failure leaves whatever was on offer.
    fn check_for_updates(&mut self, asked: bool, cx: &mut Context<Self>) {
        use crate::settings::Change;
        use crate::update::version;
        let Some(updater) = self.updater.as_ref() else {
            return;
        };
        if matches!(updater.state(), State::Installing(_) | State::Installed(_)) {
            return;
        }
        let settings = self.bridge.settings();
        let now = now_seconds();
        if !asked && !(settings.check_for_updates && update::due(settings.last_update_check, now)) {
            return;
        }
        if self.bridge.change_settings(Change::UpdateChecked(now)).is_err() {
            return;
        }
        let before = updater.state();
        let method = updater.method().clone();
        let client = updater.client();
        if asked {
            self.set_update_state(State::Checking, cx);
        }
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let found = bridge
                .core()
                .call(async move { update::github::latest(&client).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                let running = version::Version::running();
                match found {
                    Ok(Some(release)) if release.version > running => {
                        if version::pick(&release, &method).is_none() {
                            tracing::info!(
                                version = %release.version,
                                "the release has no file for this install"
                            );
                            this.set_update_state(State::Current, cx);
                            return;
                        }
                        let shown = release.version.to_string();
                        let new = this.bridge.settings().announced_update.as_deref()
                            != Some(shown.as_str());
                        if new || asked {
                            this.bridge
                                .change_settings(Change::UpdateAnnounced(shown))
                                .ok();
                            let (install, clicked) = async_channel::bounded(1);
                            update::announce(release.version, install);
                            cx.spawn(async move |this, cx| {
                                if clicked.recv().await.is_ok() {
                                    let _ = this.update(cx, |this, cx| this.install_update(cx));
                                }
                            })
                            .detach();
                        }
                        this.set_update_state(State::Available(release), cx);
                    }
                    Ok(_) => this.set_update_state(State::Current, cx),
                    Err(err) => {
                        tracing::info!(error = %err, "could not check for updates");
                        if asked {
                            this.set_update_state(State::Unreachable, cx);
                        } else {
                            this.set_update_state(before, cx);
                        }
                    }
                }
            });
        })
        .detach();
    }

    /// Downloads the release this copy can take, checks its sums against
    /// the project's key, and installs it the way GTK's window does. The
    /// work directory is GTK's, so a leftover from either window is
    /// unpacked over.
    fn install_update(&mut self, cx: &mut Context<Self>) {
        use crate::update::{install, signature, version};
        let Some(updater) = self.updater.as_ref() else {
            return;
        };
        let State::Available(release) = updater.state() else {
            return;
        };
        let Some(files) = version::pick(&release, updater.method()) else {
            return;
        };
        let version = release.version;
        let (package_name, package_asset, sums_asset, signature_asset) = (
            files.package.name.clone(),
            files.package.clone(),
            files.sums.clone(),
            files.signature.cloned(),
        );
        let work = update_work_dir(version);
        let method = updater.method().clone();
        let client = updater.client();
        self.set_update_state(State::Installing(version), cx);
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let outcome = bridge
                .core()
                .call(async move {
                    // A leftover from an earlier try would be unpacked over.
                    let _ = tokio::fs::remove_dir_all(&work).await;
                    tokio::fs::create_dir_all(&work).await?;
                    let log = work.join("install.log");
                    let failed = |reason: String| install::Failed {
                        reason,
                        log: log.clone(),
                    };
                    let package = work.join(&package_name);
                    // The sums count only once the project's key has
                    // signed them, and the package counts only once it
                    // matches them, so both checks come before apt or
                    // install-files.sh sees anything.
                    let result = async {
                        let fetch_failed = |err: anyhow::Error| failed(err.to_string());
                        let sums = update::github::text(&client, &sums_asset)
                            .await
                            .map_err(fetch_failed)?;
                        let signature = match &signature_asset {
                            Some(asset) => Some(
                                update::github::text(&client, asset)
                                    .await
                                    .map_err(fetch_failed)?,
                            ),
                            None => None,
                        };
                        let sums = signature::signed_sums(
                            &work,
                            &sums,
                            signature.as_deref(),
                            signature::RELEASE_KEY,
                        )
                        .await
                        .map_err(failed)?;
                        update::github::download(&client, &package_asset, &package)
                            .await
                            .map_err(fetch_failed)?;
                        install::verify(&package, &sums, &package_name).map_err(failed)?;
                        install::run(&method, version, &package, &work).await
                    }
                    .await;
                    if let Err(failed) = &result {
                        // The log says why even when the installer never ran.
                        let _ =
                            tokio::fs::write(&failed.log, format!("{}\n", failed.reason)).await;
                    }
                    anyhow::Ok(result)
                })
                .await;
            let _ = this.update(cx, |this, cx| match outcome {
                Ok(Ok(())) => {
                    tracing::info!(%version, "installed the update");
                    this.set_update_state(State::Installed(version), cx);
                    this.restart_for_update(false, cx);
                }
                Ok(Err(failed)) => {
                    tracing::warn!(%version, reason = %failed.reason, "the update failed");
                    this.set_update_state(
                        State::Failed {
                            version,
                            log: failed.log,
                        },
                        cx,
                    );
                }
                Err(err) => {
                    tracing::warn!(%version, error = %err, "the update failed");
                    this.set_update_state(State::Available(release), cx);
                }
            });
        })
        .detach();
    }

    /// Starts the new binary in this process's place once nothing in the
    /// way is still running, as GTK's window does: sync and Undo Send
    /// finish first, and an open composer waits for the person, since
    /// drafts save only when they ask. `asked` means they clicked
    /// Restart.
    fn restart_for_update(&mut self, asked: bool, cx: &mut Context<Self>) {
        use std::os::unix::process::CommandExt;
        let Some(updater) = self.updater.as_ref() else {
            return;
        };
        if !matches!(updater.state(), State::Installed(_)) {
            return;
        }
        let blockers = Blockers {
            syncing: self.bridge.core().busy(),
            sending: self.pending_send.is_some(),
            composing: self.compose.is_some(),
        };
        match restart_decision(blockers, asked) {
            Restart::Ask => {}
            Restart::Later => {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(RETRY_RESTART).await;
                    let _ = this.update(cx, |this, cx| this.restart_for_update(asked, cx));
                })
                .detach();
            }
            Restart::Now => {
                let Ok(exe) = crate::exe::launcher() else {
                    return;
                };
                let mut command = std::process::Command::new(exe);
                if !self.window_open() {
                    command.arg("--background");
                }
                tracing::info!("restarting into the update");
                // exec keeps the process, so the new copy takes over the
                // app's D-Bus name without racing the old one for it.
                let err = command.exec();
                tracing::warn!(error = %err, "could not restart into the update");
            }
        }
    }

    /// Whether this shell has a window up. A copy whose window has closed
    /// while another shell keeps the app alive restarts in the
    /// background.
    fn window_open(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.window_handle.is_some()
        }
        #[cfg(not(target_os = "linux"))]
        {
            true
        }
    }

    /// Flips the login item and shows what stuck: a failure leaves the
    /// switch where the item is.
    fn set_startup_login(&mut self, on: bool, cx: &mut Context<Self>) {
        // The demo's Startup page shows the unavailable line instead of a
        // switch, so a toggle that arrives anyway must not write the
        // person's real login item.
        if !self.bridge.demo()
            && let Some(path) = crate::autostart::path()
            && crate::autostart::apply(&path, on).is_err()
        {
            tracing::warn!("could not change the login item");
        }
        self.startup_login = read_startup_login(self.bridge.demo());
        cx.notify();
    }

    /// Saves whether the IMAP account shows every folder, and starts it
    /// again so the sidebar lists what the switch says.
    fn set_only_subscribed(&mut self, account: Account, only: bool, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        let id = account.id;
        cx.spawn(async move |this, cx| {
            let saved = bridge.set_all_folders(account, !only).await;
            let _ = this.update(cx, |this, cx| {
                this.pref_all_folders.insert(id, !only);
                match saved {
                    Ok(()) => this.reload_all(cx),
                    Err(err) => this.error = Some(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens Add Account on an empty address.
    fn open_add_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = cx.new(|cx| {
            InputState::new(window, cx).placeholder(gettext("name@example.com"))
        });
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(gettext("Password"))
                .masked(true)
        });
        let dav_password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(gettext("App Password for Calendar"))
                .masked(true)
        });
        self.preferences = true;
        self.startup_login = read_startup_login(self.bridge.demo());
        self.add_account = Some(AddAccountForm {
            address,
            password,
            dav_password,
            step: AddStep::Address,
            focus_password: false,
            line: None,
            browser_cancel: None,
        });
        cx.notify();
    }

    /// Opens GTK's Server Settings: the two servers typed by hand,
    /// guessed from the address until the person says otherwise.
    fn open_server_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.add_account.as_ref() else {
            return;
        };
        let typed = form.address.read(cx).value().trim().to_string();
        let domain = crate::add_account::Address::parse(&typed)
            .map(|address| address.domain)
            .unwrap_or_else(|| "example.com".to_string());
        let field = |window: &mut Window, cx: &mut Context<Self>, value: String, name: &str| {
            let _ = name;
            cx.new(move |cx: &mut Context<InputState>| {
                InputState::new(window, cx).default_value(value.clone())
            })
        };
        let incoming_host = field(window, cx, format!("imap.{domain}"), "host");
        let incoming_port = field(window, cx, "993".to_string(), "port");
        let smtp_host = field(window, cx, format!("smtp.{domain}"), "host");
        let smtp_port = field(window, cx, "465".to_string(), "port");
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(gettext("Password"))
                .masked(true)
        });
        let handle = password.read(cx).focus_handle(cx);
        if let Some(form) = self.add_account.as_mut() {
            form.step = AddStep::Manual(Box::new(AddManual {
                incoming_host,
                incoming_port,
                smtp_host,
                smtp_port,
                password,
                incoming_tls: true,
                smtp_tls: true,
            }));
        }
        window.focus(&handle, cx);
        cx.notify();
    }

    /// Opens Add Account on one of the first-run page's doors, with the
    /// step that door leads to already up.
    fn open_add_account_at(
        &mut self,
        opening: Opening,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_add_account(window, cx);
        match opening {
            Opening::Address => {}
            Opening::Browser(browser) => {
                if let Some(form) = self.add_account.as_mut() {
                    form.step = AddStep::Browser {
                        browser,
                        note: browser_note(browser),
                    };
                }
            }
            Opening::Manual => self.open_server_settings(window, cx),
        }
        cx.notify();
    }

    /// Whether the window shows GTK's first-run page: a store with no
    /// account, or the demo asked for it for screenshots, which GTK's
    /// window reads from `MAILRS_DEMO_FIRST_RUN` too.
    fn shows_first_run(&self) -> bool {
        self.first_run_demo || (self.accounts_read && self.accounts.is_empty())
    }

    /// GTK's first-run page: the band, its title and lede, the provider
    /// tiles with the line that explains the globe, and the row that types
    /// a server's settings. A tile opens Add Account on the step its
    /// provider signs in at.
    ///
    /// GTK's row that adds a calendar without mail is left out: the shell
    /// signs in no account that holds only a calendar, so the row would
    /// open nothing.
    fn first_account_page(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        use gpui_kit::component::scroll::ScrollableElement as _;
        let colors = cx.theme().colors;
        let microsoft = self.microsoft_sign_in;
        let mut page = div()
            .v_flex()
            .size_full()
            .items_center()
            .gap_4()
            .py_4()
            .overflow_y_scrollbar();
        // GTK's band art is an envelope drawn across the window; here the
        // band is a plain field a step off the window's own colour, with
        // the inbox mark centred.
        page = page.child(
            div()
                .w_full()
                .h(px(150.))
                .rounded(px(16.))
                .bg(colors.muted)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Inbox)
                        .size(px(64.))
                        .text_color(colors.muted_foreground),
                ),
        );
        page = page.child(
            UiLabel::new(gettext("Add your first account"))
                .id("first-account-title")
                .text_size(rems(1.6))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD),
        );
        page = page.child(
            div().max_w(px(520.)).child(
                UiLabel::new(gettext(
                    "Choose where your mail lives. You can add more later from the main menu.",
                ))
                .id("first-account-lede")
                .text_size(rems(1.0))
                .text_center()
                .text_color(colors.muted_foreground),
            ),
        );
        // Three tiles to a row, one 8 point gap apart, as GTK's grid lays
        // them out; a narrow window pairs them instead. The tiles take a
        // little more width than GTK's 136 so the longest subtitle,
        // "Custom domains too", reads whole in the shell's font.
        let mut grid = div()
            .h_flex()
            .flex_wrap()
            .justify_center()
            .gap_2()
            .max_w(px(460.));
        for tile in crate::add_account::post::tiles(microsoft) {
            grid = grid.child(self.tile_button(tile, cx));
        }
        page = page.child(grid);
        // The globe marks the tiles that sign in through the browser, as
        // it does under the tiles in Add Account.
        page = page.child(
            div()
                .h_flex()
                .items_center()
                .gap_2()
                .child(
                    gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Globe)
                        .size(px(14.))
                        .text_color(colors.muted_foreground),
                )
                .child(
                    UiLabel::new(gettext("Signs in through your browser"))
                        .id("first-account-legend")
                        .text_size(rems(0.85))
                        .text_color(colors.muted_foreground),
                ),
        );
        // The row under the rule sits in a centred column as wide as two
        // tiles, the narrowest the grid gets, as on GTK's page. It is a
        // plain div rather than a kit button, whose own content box would
        // leave the text painted below the part the pointer lands on.
        let by_hand_label = gettext("Enter server settings by hand");
        let by_hand = div()
            .id("first-account-by-hand")
            .role(Role::Button)
            .aria_label(by_hand_label.clone())
            .h_flex()
            .items_center()
            .gap_2()
            .h(px(44.))
            .w_full()
            .px_3()
            .rounded(px(10.))
            .cursor_pointer()
            .hover(|style| style.bg(colors.list_active))
            .child(
                gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Settings)
                    .size(px(16.))
                    .text_color(colors.muted_foreground),
            )
            .child(
                UiLabel::new(by_hand_label)
                    .id("first-account-by-hand-label")
                    .text_size(rems(0.9)),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_add_account_at(Opening::Manual, window, cx);
            }));
        page = page.child(
            div()
                .v_flex()
                .items_center()
                .gap_3()
                .w(px(300.))
                .child(div().h(px(1.)).w_full().bg(colors.border))
                .child(by_hand),
        );
        page.into_any_element()
    }

    /// One provider tile: the stamp's colour and letter, the name and what
    /// it serves, and the globe where the provider signs in through the
    /// browser. A press opens Add Account on that provider's step.
    fn tile_button(
        &self,
        tile: crate::add_account::post::Tile,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let colors = cx.theme().colors;
        let stamp = tile.stamp();
        // Any server grey, the stamp's own when the colour parses.
        let tint =
            u32::from_str_radix(stamp.colour.trim_start_matches('#'), 16).unwrap_or(0x504945);
        let mut top = div()
            .h_flex()
            .w_full()
            .items_start()
            .justify_between()
            .child(
                div()
                    .size(px(38.))
                    .rounded_full()
                    .bg(gpui_kit::rgb(tint))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        UiLabel::new(stamp.letter.to_string())
                            .id(format!("first-tile-mark-{tile:?}"))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(gpui_kit::white()),
                    ),
            );
        if tile.in_browser() {
            top = top.child(
                gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Globe)
                    .size(px(14.))
                    .text_color(colors.muted_foreground),
            );
        }
        Button::new(format!("first-tile-{tile:?}"))
            .w(px(148.))
            .min_h(px(112.))
            .rounded(px(10.))
            .accessibility_label(tile.described())
            .child(
                div()
                    .v_flex()
                    .w_full()
                    .items_start()
                    .gap_1()
                    .child(top)
                    .child(
                        UiLabel::new(tile.title())
                            .id(format!("first-tile-name-{tile:?}"))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD),
                    )
                    .child(
                        UiLabel::new(tile.subtitle())
                            .id(format!("first-tile-sub-{tile:?}"))
                            .text_size(rems(0.75))
                            .text_color(colors.muted_foreground),
                    ),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                let opening = match tile.browser() {
                    Some(browser) => Opening::Browser(browser),
                    None => Opening::Address,
                };
                this.open_add_account_at(opening, window, cx);
            }))
            .into_any_element()
    }

    /// Starts the browser sign-in the discovery asked for, and keeps the
    /// cancel side on the form.
    fn sign_in_in_browser(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.add_account.as_ref() else {
            return;
        };
        let AddStep::Browser { browser, .. } = &form.step else {
            return;
        };
        let browser = *browser;
        let typed = form.address.read(cx).value().trim().to_string();
        let wanted = match (browser, crate::add_account::Address::parse(&typed)) {
            (_, None) => mailrs_sync::sign_in::Wanted::Anyone,
            (mailrs_sync::sign_in::Browser::Google, Some(address)) => {
                mailrs_sync::sign_in::Wanted::Only(address.full())
            }
            (mailrs_sync::sign_in::Browser::Microsoft, Some(address)) => {
                mailrs_sync::sign_in::Wanted::Suggested(address.full())
            }
        };
        let (cancel, canceled) = async_channel::bounded::<()>(1);
        if let Some(form) = self.add_account.as_mut() {
            form.browser_cancel = Some(cancel);
            form.line = Some(gettext("Waiting for the browser…"));
        }
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let signed = bridge.sign_in_browser(browser, wanted, canceled).await;
            let _ = this.update(cx, |this, cx| {
                let Some(form) = this.add_account.as_mut() else {
                    return;
                };
                form.browser_cancel = None;
                match signed {
                    Ok(_) => {
                        this.add_account = None;
                        this.preferences = false;
                        this.reload_all(cx);
                    }
                    Err(err) => {
                        form.line = Some(err.to_string());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Signs in to the JMAP session on the provider's own page, the way
    /// the Google and Microsoft sign-ins do: the bridge opens each page
    /// the server names, and dropping the cancel side stops the wait.
    fn sign_in_jmap_in_browser(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.add_account.as_ref() else {
            return;
        };
        let AddStep::Jmap {
            proposal, confirmed, ..
        } = &form.step
        else {
            return;
        };
        if !crate::add_account::can_sign_in_jmap_browser(proposal, *confirmed, false) {
            return;
        }
        let offer = crate::add_account::jmap_browser(proposal);
        let address = proposal.address.clone();
        let dav = form.dav_password.read(cx).value().to_string();
        let dav = (!dav.is_empty()).then_some(dav);
        let (cancel, canceled) = async_channel::bounded::<()>(1);
        if let Some(form) = self.add_account.as_mut() {
            form.browser_cancel = Some(cancel);
            form.line = Some(gettext("Waiting for the browser…"));
        }
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let signed = bridge
                .sign_in_jmap_browser(offer, address, dav, canceled)
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(form) = this.add_account.as_mut() else {
                    return;
                };
                form.browser_cancel = None;
                match signed {
                    Ok(_) => {
                        this.add_account = None;
                        this.preferences = false;
                        this.reload_all(cx);
                    }
                    Err(err) => {
                        let line = match &form.step {
                            AddStep::Jmap { proposal, .. } => {
                                crate::add_account::jmap_browser_failure(&err, proposal).line
                            }
                            _ => err.to_string(),
                        };
                        form.line = Some(line);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Signs in to the servers typed in Server Settings.
    fn sign_in_manual(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.add_account.as_ref() else {
            return;
        };
        let AddStep::Manual(manual) = &form.step else {
            return;
        };
        let typed = form.address.read(cx).value().trim().to_string();
        let Some(address) = crate::add_account::Address::parse(&typed) else {
            if let Some(form) = self.add_account.as_mut() {
                form.line = Some(gettext("That is not an email address."));
            }
            cx.notify();
            return;
        };
        let port = |state: &Entity<InputState>| -> u16 {
            state.read(cx).value().trim().parse().unwrap_or(0)
        };
        let server = |host: String, port: u16, tls: bool| mailrs_discover::Server {
            host,
            port,
            security: match tls {
                true => mailrs_discover::Security::Tls,
                false => mailrs_discover::Security::StartTls,
            },
            user_name: mailrs_discover::UserName::Address,
        };
        let incoming = server(
            manual.incoming_host.read(cx).value().trim().to_string(),
            port(&manual.incoming_port),
            manual.incoming_tls,
        );
        let smtp = server(
            manual.smtp_host.read(cx).value().trim().to_string(),
            port(&manual.smtp_port),
            manual.smtp_tls,
        );
        if incoming.host.is_empty() || smtp.host.is_empty() || port(&manual.incoming_port) == 0 {
            if let Some(form) = self.add_account.as_mut() {
                form.line = Some(gettext("Each server needs a name and a port."));
            }
            cx.notify();
            return;
        }
        let proposal = crate::add_account::Proposal {
            address: address.full(),
            provider_name: address.domain.clone(),
            info: None,
            protocol: crate::add_account::Protocol::Imap,
            incoming,
            smtp,
            incoming_user: None,
            smtp_user: None,
            confirm: false,
            source: Some(mailrs_discover::Source::Manual),
            remaining: Vec::new(),
            pop3_offer: None,
            pop3_remove: None,
            own_smtp_password: false,
        };
        let password = manual.password.read(cx).value().to_string();
        let attempt = crate::add_account::attempt(&address, &proposal, &password, "");
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let signed = bridge.sign_in_imap(attempt).await;
            let _ = this.update(cx, |this, cx| match signed {
                Ok(_) => {
                    this.add_account = None;
                    this.preferences = false;
                    this.reload_all(cx);
                }
                Err(err) => {
                    if let Some(form) = this.add_account.as_mut() {
                        form.line = Some(err.to_string());
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// One press of the Add Account button: look the address up, then sign
    /// in to what it found.
    fn add_account_step(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.add_account.as_ref() else {
            return;
        };
        let typed = form.address.read(cx).value().trim().to_string();
        let Some(address) = crate::add_account::Address::parse(&typed) else {
            if let Some(form) = self.add_account.as_mut() {
                form.line = Some(gettext("That is not an email address."));
            }
            cx.notify();
            return;
        };
        match &form.step {
            AddStep::Asking | AddStep::Manual(_) | AddStep::Browser { .. } => {}
            AddStep::Address => {
                if let Some(form) = self.add_account.as_mut() {
                    form.step = AddStep::Asking;
                    form.line = None;
                }
                let bridge = Arc::clone(&self.bridge);
                let asked = address.full();
                cx.spawn(async move |this, cx| {
                    let found = bridge.discover(asked).await;
                    let _ = this.update(cx, |this, cx| {
                        let Some(form) = this.add_account.as_mut() else {
                            return;
                        };
                        match found {
                            Ok((found, jmap)) => {
                                use crate::add_account::Next;
                                match crate::add_account::after_discovery(
                                    found, jmap, &address, true,
                                ) {
                                    Next::Password(proposal) => {
                                        let note = crate::add_account::found_line(&proposal);
                                        form.step = AddStep::Servers {
                                            proposal: Box::new(proposal),
                                            note,
                                        };
                                        form.focus_password = true;
                                    }
                                    Next::Manual { proposal, line } => {
                                        form.step = AddStep::Servers {
                                            proposal: Box::new(proposal),
                                            note: line,
                                        };
                                        form.focus_password = true;
                                    }
                                    Next::Closed(said) | Next::Say(said) => {
                                        form.step = AddStep::Address;
                                        form.line = Some(said);
                                    }
                                    Next::Google => {
                                        form.step = AddStep::Browser {
                                            browser: mailrs_sync::sign_in::Browser::Google,
                                            note: browser_note(
                                                mailrs_sync::sign_in::Browser::Google,
                                            ),
                                        };
                                    }
                                    Next::Microsoft => {
                                        form.step = AddStep::Browser {
                                            browser: mailrs_sync::sign_in::Browser::Microsoft,
                                            note: browser_note(
                                                mailrs_sync::sign_in::Browser::Microsoft,
                                            ),
                                        };
                                    }
                                    Next::Jmap(proposal) => {
                                        let token = crate::add_account::token_only(&proposal)
                                            || proposal.token;
                                        let offer =
                                            crate::add_account::jmap_browser(&proposal);
                                        let session = proposal.session_url.clone();
                                        form.step = AddStep::Jmap {
                                            proposal: Box::new(proposal),
                                            address: address.clone(),
                                            token,
                                            confirmed: false,
                                            browser_offer: false,
                                        };
                                        form.focus_password = true;
                                        let bridge = Arc::clone(&this.bridge);
                                        cx.spawn(async move |this, cx| {
                                            let ready =
                                                bridge.jmap_browser_ready(offer).await;
                                            let _ = this.update(cx, |this, cx| {
                                                if let Some(form) = this.add_account.as_mut()
                                                    && let AddStep::Jmap {
                                                        proposal,
                                                        browser_offer,
                                                        ..
                                                    } = &mut form.step
                                                    && proposal.session_url == session
                                                    && ready
                                                {
                                                    *browser_offer = true;
                                                }
                                                cx.notify();
                                            });
                                        })
                                        .detach();
                                    }
                                }
                            }
                            Err(err) => {
                                form.step = AddStep::Address;
                                form.line = Some(err.to_string());
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            AddStep::Servers { proposal, .. } => {
                let proposal = proposal.as_ref().clone();
                let password = form.password.read(cx).value().to_string();
                let attempt = crate::add_account::attempt(&address, &proposal, &password, "");
                let bridge = Arc::clone(&self.bridge);
                cx.spawn(async move |this, cx| {
                    let signed = bridge.sign_in_imap(attempt).await;
                    let _ = this.update(cx, |this, cx| match signed {
                        Ok(_) => {
                            this.add_account = None;
                            this.preferences = false;
                            this.reload_all(cx);
                        }
                        Err(err) => {
                            if let Some(form) = this.add_account.as_mut() {
                                form.line = Some(err.to_string());
                            }
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            AddStep::Jmap {
                proposal,
                token,
                confirmed,
                ..
            } => {
                let proposal = proposal.as_ref().clone();
                let (token, confirmed) = (*token, *confirmed);
                let secret = form.password.read(cx).value().to_string();
                let dav = form.dav_password.read(cx).value().to_string();
                if !crate::add_account::can_sign_in_jmap(&secret, &proposal, confirmed, false) {
                    return;
                }
                let attempt = crate::add_account::jmap_attempt(
                    &address, &proposal, &secret, &dav, token,
                );
                let bridge = Arc::clone(&self.bridge);
                cx.spawn(async move |this, cx| {
                    let signed = bridge.sign_in_jmap(attempt).await;
                    let _ = this.update(cx, |this, cx| match signed {
                        Ok(_) => {
                            this.add_account = None;
                            this.preferences = false;
                            this.reload_all(cx);
                        }
                        Err(err) => {
                            if let Some(form) = this.add_account.as_mut() {
                                form.line = Some(
                                    crate::add_account::jmap_failure(&err, &proposal, token).line,
                                );
                            }
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
    }

    /// Takes an account off this computer, then rebuilds everything that
    /// listed it.
    fn remove_account(&mut self, account: Account, cx: &mut Context<Self>) {
        self.pref_remove = None;
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let removed = bridge.remove_account(account).await;
            let _ = this.update(cx, |this, cx| match removed {
                Ok(()) => {
                    this.preferences = false;
                    this.reload_all(cx);
                    cx.notify();
                }
                Err(err) => {
                    this.error = Some(err.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Moves an account one row up or down in every account list, then
    /// rereads them in the saved order.
    fn move_account(&mut self, email: String, step: isize, cx: &mut Context<Self>) {
        let emails: Vec<String> = self
            .accounts
            .iter()
            .map(|account| account.email.clone())
            .collect();
        match self.bridge.change_settings(crate::settings::Change::MoveAccount {
            emails,
            email,
            step,
        }) {
            Ok(_) => self.reload_all(cx),
            Err(err) => {
                self.error = Some(err.to_string());
                cx.notify();
            }
        }
    }

    /// The header's slots in the order the settings keep, GTK's own
    /// default until someone customizes them.
    fn toolbar_slots(&self) -> Vec<crate::settings::ToolbarSlot> {
        self.bridge
            .settings()
            .toolbar
            .clone()
            .unwrap_or_else(|| crate::settings::ToolbarSlot::DEFAULT.to_vec())
    }

    /// Opens GTK's Customize Toolbar over the saved order.
    fn open_customize_toolbar(&mut self, cx: &mut Context<Self>) {
        self.customize_toolbar = Some(self.toolbar_slots());
        cx.notify();
    }

    /// Every mailbox the Favorites page offers, in `mailbox_choices`
    /// order: the sidebar's own accounts with their labels, the smart
    /// mailboxes and the VIPs row, as GTK's page lists them.
    fn favorite_choices(&self) -> Vec<crate::ui::sidebar::MailboxChoice> {
        let settings = self.bridge.settings();
        let mut labeled: Vec<(Account, Vec<Label>)> = Vec::new();
        for account in self.accounts.iter().filter(|a| a.provider.serves_mail()) {
            let labels = self
                .sidebar_labels
                .get(&account.id)
                .map(|(labels, _)| labels.clone())
                .unwrap_or_default();
            labeled.push((account.clone(), labels));
        }
        crate::ui::sidebar::mailbox_choices(&labeled, &settings.smart_mailboxes, &vips(&settings))
    }

    /// Opens GTK's Customize Mailboxes over the saved layout.
    fn open_customize_mailboxes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let layout = self.bridge.settings().sidebar;
        let mut places = customizable_places();
        places.sort_by_key(|place| {
            layout
                .mailboxes
                .iter()
                .position(|key| key == &place.key())
                .unwrap_or(usize::MAX)
        });
        let rows = places
            .into_iter()
            .map(|place| {
                let shown = layout.visible(&place.key(), place_by_default(place));
                (place, shown)
            })
            .collect();
        let all = self.favorite_choices();
        let list = layout.favorites();
        let mut names = std::collections::HashMap::new();
        for favorite in &list {
            if all.iter().any(|choice| choice.key == favorite.key) {
                let saved = favorite.name.clone();
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(gettext("Favorite name"))
                        .default_value(saved.clone())
                });
                names.insert(favorite.key.clone(), input);
            }
        }
        self.customize_favorites = Some(CustomizeFavorites {
            list,
            names,
            all,
            section: layout.visible("section:favorites", true),
        });
        let accounts = self.customize_accounts_state();
        self.customize_accounts = Some(accounts);
        self.customize_page = 0;
        self.customize_mailboxes = Some(rows);
        cx.notify();
    }

    /// Adds a mailbox to the Favorites page's list, as the arrow beside
    /// it under Available Mailboxes does.
    fn add_customize_favorite(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.customize_favorites.as_mut() else {
            return;
        };
        if page.list.iter().any(|favorite| favorite.key == key)
            || !page.all.iter().any(|choice| choice.key == key)
        {
            return;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(gettext("Favorite name"))
        });
        page.list.push(crate::settings::FavoriteMailbox {
            key: key.to_string(),
            name: String::new(),
        });
        page.names.insert(key.to_string(), input);
    }

    /// Takes a favorite off the list, as its arrow does.
    fn remove_customize_favorite(&mut self, key: &str) {
        let Some(page) = self.customize_favorites.as_mut() else {
            return;
        };
        page.list.retain(|favorite| favorite.key != key);
        page.names.remove(key);
    }

    /// Moves a favorite one place among the rows the page shows, stepping
    /// over a saved favorite whose mailbox has gone, as GTK's arrows do.
    fn move_customize_favorite(&mut self, key: &str, step: isize) {
        let Some(page) = self.customize_favorites.as_mut() else {
            return;
        };
        let shown: Vec<usize> = page
            .list
            .iter()
            .enumerate()
            .filter_map(|(at, favorite)| page.names.contains_key(&favorite.key).then_some(at))
            .collect();
        let Some(at) = shown.iter().position(|at| page.list[*at].key == key) else {
            return;
        };
        let Some(to) = at
            .checked_add_signed(step)
            .and_then(|next| shown.get(next))
            .copied()
        else {
            return;
        };
        page.list.swap(shown[at], to);
    }

    /// Puts the Favorites page back to the layout's defaults, where
    /// Restore Defaults puts both pages at once.
    fn reset_customize_favorites(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.customize_favorites.as_mut() else {
            return;
        };
        let list = crate::settings::SidebarLayout::default().favorites();
        let mut names = std::collections::HashMap::new();
        for favorite in &list {
            if page.all.iter().any(|choice| choice.key == favorite.key) {
                let input = cx.new(|cx| {
                    InputState::new(window, cx).placeholder(gettext("Favorite name"))
                });
                names.insert(favorite.key.clone(), input);
            }
        }
        page.list = list;
        page.names = names;
        page.section = true;
    }

    /// Reads the Accounts page from the saved layout: one block per mail
    /// account, its folders in the order the sidebar draws them.
    fn customize_accounts_state(&self) -> CustomizeAccounts {
        let settings = self.bridge.settings();
        let blocks = self
            .accounts
            .iter()
            .filter(|account| account.provider.serves_mail())
            .map(|account| {
                let root = format!("account:{}", account.email.to_ascii_lowercase());
                let (labels, stored) = self
                    .sidebar_labels
                    .get(&account.id)
                    .cloned()
                    .unwrap_or_default();
                let positions = settings
                    .sidebar
                    .label_order
                    .get(&root)
                    .map(|ids| positions_of(ids))
                    .unwrap_or_else(|| stored.clone());
                let folders = folder_rows(&labels, &positions);
                let shown_folders = folders
                    .iter()
                    .map(|folder| {
                        let key = format!("{root}:label:{}", folder.id);
                        (folder.id.clone(), settings.sidebar.visible(&key, true))
                    })
                    .collect();
                CustomizeAccount {
                    email: account.email.clone(),
                    name: settings
                        .account_names
                        .get(&account.email)
                        .cloned()
                        .unwrap_or_else(|| account.email.clone()),
                    shown: settings.sidebar.visible(&root, true),
                    labels,
                    stored,
                    folders,
                    shown_folders,
                    order: None,
                    root,
                }
            })
            .collect();
        CustomizeAccounts {
            blocks,
            restored: false,
        }
    }

    /// Moves one account's block, folders and all.
    fn move_customize_account(&mut self, at: usize, step: isize) {
        let Some(page) = self.customize_accounts.as_mut() else {
            return;
        };
        let Some(to) = at
            .checked_add_signed(step)
            .filter(|to| *to < page.blocks.len())
        else {
            return;
        };
        page.blocks.swap(at, to);
    }

    /// Moves one folder among its siblings, holding the order the sidebar
    /// reads until Save writes it, as GTK's arrow does.
    fn move_customize_folder(&mut self, at: usize, id: &str, step: i32) {
        let Some(page) = self.customize_accounts.as_mut() else {
            return;
        };
        let Some(block) = page.blocks.get_mut(at) else {
            return;
        };
        let ids = block
            .order
            .clone()
            .unwrap_or_else(|| block.folders.iter().map(|folder| folder.id.clone()).collect());
        let rows = tree::label_rows(&block.labels, &positions_of(&ids));
        let Some(placement) = tree::step(&rows, id, step) else {
            return;
        };
        let ids = crate::settings::reorder_siblings(
            rows.iter().map(|row| row.label.id.clone()).collect(),
            &placement.order,
        );
        block.folders = folder_rows(&block.labels, &positions_of(&ids));
        block.order = Some(ids);
    }

    /// Puts the Accounts page back to the layout's defaults, where
    /// Restore Defaults puts every page.
    fn reset_customize_accounts(&mut self) {
        let Some(page) = self.customize_accounts.as_mut() else {
            return;
        };
        page.restored = true;
        for block in &mut page.blocks {
            block.shown = true;
            block.order = None;
            block.folders = folder_rows(&block.labels, &block.stored);
            block.shown_folders = block
                .folders
                .iter()
                .map(|folder| (folder.id.clone(), true))
                .collect();
        }
    }

    /// Writes the Accounts page's block order through the account order
    /// GTK's block arrows move, one adjacent step at a time.
    fn save_customize_account_order(&mut self, blocks: &[CustomizeAccount]) {
        let wanted: Vec<String> = blocks.iter().map(|block| block.email.clone()).collect();
        let mut order: Vec<String> = self
            .accounts
            .iter()
            .filter(|account| account.provider.serves_mail())
            .map(|account| account.email.clone())
            .collect();
        let moved = place_blocks(&mut order, &wanted, |emails, email, step| {
            let _ = self
                .bridge
                .change_settings(crate::settings::Change::MoveAccount {
                    emails: emails.to_vec(),
                    email: email.to_string(),
                    step,
                });
        });
        if moved {
            let settings = self.bridge.settings();
            self.accounts
                .sort_by_key(|account| settings.account_rank(&account.email));
        }
    }

    /// Moves one place in the Customize Mailboxes order.
    fn move_mailbox_place(&mut self, place: crate::ui::sidebar::sections::Place, step: isize) {
        let Some(rows) = self.customize_mailboxes.as_mut() else {
            return;
        };
        let Some(at) = rows.iter().position(|(p, _)| *p == place) else {
            return;
        };
        let to = at as isize + step;
        if to < 0 || to as usize >= rows.len() {
            return;
        }
        rows.swap(at, to as usize);
    }

    /// Puts the dragged place where `target` sits, as Customize
    /// Toolbar's drop does when the pointer comes down on a row.
    fn drop_mailbox_place(
        &mut self,
        place: crate::ui::sidebar::sections::Place,
        target: crate::ui::sidebar::sections::Place,
    ) {
        let Some(rows) = self.customize_mailboxes.as_mut() else {
            return;
        };
        if place == target {
            return;
        }
        let (Some(from), Some(to)) = (
            rows.iter().position(|(p, _)| *p == place),
            rows.iter().position(|(p, _)| *p == target),
        ) else {
            return;
        };
        let moved = rows.remove(from);
        rows.insert(to, moved);
    }

    /// Writes the dialog's order, ticks and favorites the way GTK's
    /// pages do, then puts the sidebar's blocks in the account order.
    fn save_customize_mailboxes(&mut self, cx: &mut Context<Self>) {
        let Some(rows) = self.customize_mailboxes.take() else {
            return;
        };
        let accounts = self.customize_accounts.take();
        let favorites = self.customize_favorites.take().map(|page| {
            let mut list = page.list;
            for favorite in &mut list {
                if let Some(input) = page.names.get(&favorite.key) {
                    favorite.name = input.read(cx).value().trim().to_string();
                }
            }
            (list, page.section)
        });
        let mut layout = self.bridge.settings().sidebar;
        layout.mailboxes = rows.iter().map(|(place, _)| place.key()).collect();
        for (place, shown) in &rows {
            set_shown(&mut layout, &place.key(), *shown, place_by_default(*place));
        }
        if let Some((list, section)) = favorites {
            if list != layout.favorites() {
                layout.favorites = Some(list);
            }
            set_shown(&mut layout, "section:favorites", section, true);
        }
        if let Some(page) = &accounts {
            for block in &page.blocks {
                set_shown(&mut layout, &block.root, block.shown, true);
                for folder in &block.folders {
                    let key = format!("{}:label:{}", block.root, folder.id);
                    let shown = block.shown_folders.get(&folder.id).copied().unwrap_or(true);
                    set_shown(&mut layout, &key, shown, true);
                }
                match &block.order {
                    Some(ids) => {
                        layout.label_order.insert(block.root.clone(), ids.clone());
                    }
                    None if page.restored => {
                        layout.label_order.remove(&block.root);
                    }
                    None => {}
                }
            }
        }
        let _ = self
            .bridge
            .change_settings(crate::settings::Change::Sidebar(layout));
        if let Some(page) = &accounts {
            self.save_customize_account_order(&page.blocks);
        }
        self.customize_page = 0;
        self.refresh_sidebar(cx);
        cx.notify();
    }

    /// GTK's Customize Mailboxes: a row of tabs, then the page on screen,
    /// over the same layout Save writes.
    fn customize_mailboxes_dialog(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(rows) = self.customize_mailboxes.clone() else {
            return div().into_any_element();
        };
        let page = self.customize_page;
        // GTK's StackSwitcher, one button per page, the page on screen's
        // button carrying the accent.
        let mailboxes_tab = cx.entity().downgrade();
        let favorites_tab = cx.entity().downgrade();
        let accounts_tab = cx.entity().downgrade();
        let mut mailboxes_button = Button::new("customize-tab-mailboxes")
            .compact()
            .label(gettext("Mailboxes"))
            .on_click(move |_, _, cx| {
                let _ = mailboxes_tab.update(cx, |this, cx| {
                    this.customize_page = 0;
                    cx.notify();
                });
            });
        let mut favorites_button = Button::new("customize-tab-favorites")
            .compact()
            .label(gettext("Favorites"))
            .on_click(move |_, _, cx| {
                let _ = favorites_tab.update(cx, |this, cx| {
                    this.customize_page = 1;
                    cx.notify();
                });
            });
        let mut accounts_button = Button::new("customize-tab-accounts")
            .compact()
            .label(gettext("Accounts"))
            .on_click(move |_, _, cx| {
                let _ = accounts_tab.update(cx, |this, cx| {
                    this.customize_page = 2;
                    cx.notify();
                });
            });
        if page == 0 {
            mailboxes_button = mailboxes_button.primary();
        } else if page == 1 {
            favorites_button = favorites_button.primary();
        } else {
            accounts_button = accounts_button.primary();
        }
        let tabs = div()
            .h_flex()
            .gap_1()
            .child(mailboxes_button)
            .child(favorites_button)
            .child(accounts_button);
        let body = match page {
            0 => Self::customize_mailboxes_page(&rows, cx),
            1 => match self.customize_favorites.clone() {
                Some(favorites) => Self::customize_favorites_page(&favorites, cx),
                None => div().into_any_element(),
            },
            _ => match self.customize_accounts.clone() {
                Some(accounts) => Self::customize_accounts_page(&accounts, cx),
                None => div().into_any_element(),
            },
        };
        let cancel = cx.entity().downgrade();
        let save = cx.entity().downgrade();
        let reset = cx.entity().downgrade();
        dialog_layer()
            .child(
                AlertDialog::new(cx)
                    .confirm()
                    .width(px(760.))
                    .title(
                        UiLabel::new(gettext("Customize Mailboxes"))
                            .id("customize-mailboxes-heading"),
                    )
                    .description(div().v_flex().gap_3().child(tabs).child(body))
                    .footer(
                        DialogFooter::new()
                            .child(
                                Button::new("customize-mailboxes-reset")
                                    .ghost()
                                    .compact()
                                    .label(gettext("Restore Defaults"))
                                    .on_click(move |_, window, cx| {
                                        let _ = reset.update(cx, |this, cx| {
                                            this.customize_mailboxes = Some(
                                                customizable_places()
                                                    .into_iter()
                                                    .map(|place| {
                                                        (place, place_by_default(place))
                                                    })
                                                    .collect(),
                                            );
                                            this.reset_customize_favorites(window, cx);
                                            this.reset_customize_accounts();
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                Button::new("customize-mailboxes-cancel")
                                    .ghost()
                                    .compact()
                                    .label(gettext("Cancel"))
                                    .on_click(move |_, _, cx| {
                                        let _ = cancel.update(cx, |this, cx| {
                                            this.customize_mailboxes = None;
                                            this.customize_favorites = None;
                                            this.customize_accounts = None;
                                            this.customize_page = 0;
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                Button::new("customize-mailboxes-save")
                                    .compact()
                                    .primary()
                                    .label(gettext("Save"))
                                    .on_click(move |_, _, cx| {
                                        let _ = save.update(cx, |this, cx| {
                                            this.save_customize_mailboxes(cx);
                                        });
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// The Mailboxes page: each place with its tick, a drag handle and
    /// the arrows.
    fn customize_mailboxes_page(
        rows: &[(crate::ui::sidebar::sections::Place, bool)],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors;
        let mut list = div().v_flex().gap_1();
        for (at, (place, shown)) in rows.iter().enumerate() {
            let weak = cx.entity().downgrade();
            let toggle = *place;
            // The handle drags the row anywhere in the list, as GTK's
            // list-drag-handle does; a drop puts the row where the one
            // under the pointer sits, and the arrows stay as the path
            // without a pointer. GTK's handle is an image a screen reader
            // skips, so this one carries no role: a person hears the
            // row's label and its arrows instead.
            let handle = div()
                .id(SharedString::from(format!("mailbox-place-handle-{at}")))
                .cursor_pointer()
                .child(UiLabel::new("⠿"))
                .on_drag(MailboxDrag(*place), |drag, _, _, cx| {
                    cx.stop_propagation();
                    cx.new(|_| drag.clone())
                });
            let drop_place = *place;
            let mut row = div()
                .id(SharedString::from(format!("mailbox-place-row-{at}")))
                .h_flex()
                .items_center()
                .gap_2()
                .on_drop(cx.listener(move |this, drag: &MailboxDrag, _, cx| {
                    this.drop_mailbox_place(drag.0, drop_place);
                    cx.notify();
                }))
                .child(handle)
                .child(
                    Checkbox::new(SharedString::from(format!("mailbox-place-{at}")))
                        .checked(*shown)
                        .accessibility_label(fill(
                            &gettext("Show {mailbox}"),
                            &[("mailbox", &place_label(*place))],
                        ))
                        .on_click(move |checked: &bool, _, cx| {
                            let (place, checked) = (toggle, *checked);
                            let _ = weak.update(cx, |this, cx| {
                                if let Some(rows) = this.customize_mailboxes.as_mut()
                                    && let Some(row) =
                                        rows.iter_mut().find(|(p, _)| *p == place)
                                {
                                    row.1 = checked;
                                }
                                cx.notify();
                            });
                        }),
                )
                .child(
                    UiLabel::new(place_label(*place))
                        .id(SharedString::from(format!("mailbox-place-label-{at}"))),
                );
            let weak_up = cx.entity().downgrade();
            let weak_down = cx.entity().downgrade();
            let (up_place, down_place) = (*place, *place);
            row = row
                .child(
                    Button::new(SharedString::from(format!("mailbox-place-up-{at}")))
                        .ghost()
                        .compact()
                        .label("↑")
                        .accessibility_label(fill(
                            &gettext("Move {button} Up"),
                            &[("button", &place_label(*place))],
                        ))
                        .on_click(move |_, _, cx| {
                            let _ = weak_up.update(cx, |this, cx| {
                                this.move_mailbox_place(up_place, -1);
                                cx.notify();
                            });
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!("mailbox-place-down-{at}")))
                        .ghost()
                        .compact()
                        .label("↓")
                        .accessibility_label(fill(
                            &gettext("Move {button} Down"),
                            &[("button", &place_label(*place))],
                        ))
                        .on_click(move |_, _, cx| {
                            let _ = weak_down.update(cx, |this, cx| {
                                this.move_mailbox_place(down_place, 1);
                                cx.notify();
                            });
                        }),
                );
            list = list.child(row);
        }
        div()
            .v_flex()
            .gap_2()
            .child(
                UiLabel::new(gettext(
                    "Choose the rows under Mailboxes, then use the arrows to change their order.",
                ))
                .id("customize-mailboxes-hint")
                .text_size(rems(0.85))
                .text_color(colors.muted_foreground),
            )
            .child(list)
            .into_any_element()
    }

    /// The Accounts page: each account's heading and its folders, each
    /// row with a tick and arrows that move one place or the whole block.
    fn customize_accounts_page(accounts: &CustomizeAccounts, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::component::scroll::ScrollableElement as _;
        let mut list = div().v_flex().gap_3();
        for (at, block) in accounts.blocks.iter().enumerate() {
            let weak_shown = cx.entity().downgrade();
            let mut heading = div()
                .id(SharedString::from(format!("customize-account-{at}")))
                .h_flex()
                .items_center()
                .gap_2()
                .child(
                    Checkbox::new(SharedString::from(format!(
                        "customize-account-show-{at}"
                    )))
                    .checked(block.shown)
                    .accessibility_label(fill(
                        &gettext("Show {mailbox}"),
                        &[("mailbox", &block.name)],
                    ))
                    .on_click(move |checked: &bool, _, cx| {
                        let checked = *checked;
                        let _ = weak_shown.update(cx, |this, cx| {
                            if let Some(page) = this.customize_accounts.as_mut()
                                && let Some(block) = page.blocks.get_mut(at)
                            {
                                block.shown = checked;
                            }
                            cx.notify();
                        });
                    }),
                )
                .child(div().flex_1().min_w_0().child(
                    UiLabel::new(block.name.clone())
                        .id(SharedString::from(format!("customize-account-name-{at}"))),
                ));
            let weak_up = cx.entity().downgrade();
            let weak_down = cx.entity().downgrade();
            let (up_name, down_name) = (block.name.clone(), block.name.clone());
            heading = heading
                .child(
                    Button::new(SharedString::from(format!("customize-account-up-{at}")))
                        .ghost()
                        .compact()
                        .label("↑")
                        .disabled(at == 0)
                        .accessibility_label(fill(
                            &gettext("Move {button} Up"),
                            &[("button", &up_name)],
                        ))
                        .on_click(move |_, _, cx| {
                            let _ = weak_up.update(cx, |this, cx| {
                                this.move_customize_account(at, -1);
                                cx.notify();
                            });
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!("customize-account-down-{at}")))
                        .ghost()
                        .compact()
                        .label("↓")
                        .disabled(at + 1 >= accounts.blocks.len())
                        .accessibility_label(fill(
                            &gettext("Move {button} Down"),
                            &[("button", &down_name)],
                        ))
                        .on_click(move |_, _, cx| {
                            let _ = weak_down.update(cx, |this, cx| {
                                this.move_customize_account(at, 1);
                                cx.notify();
                            });
                        }),
                );
            let mut card = div()
                .id(SharedString::from(format!("customize-account-block-{at}")))
                .v_flex()
                .gap_1()
                .child(heading);
            for folder in &block.folders {
                let shown = block.shown_folders.get(&folder.id).copied().unwrap_or(true);
                let weak_check = cx.entity().downgrade();
                let check_id = folder.id.clone();
                let mut line = div()
                    .id(SharedString::from(format!(
                        "customize-folder-{at}-{}",
                        folder.id
                    )))
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .pl(px(20.0 + 20.0 * folder.depth as f32))
                    .child(
                        Checkbox::new(SharedString::from(format!(
                            "customize-folder-show-{at}-{}",
                            folder.id
                        )))
                        .checked(shown)
                        .accessibility_label(fill(
                            &gettext("Show {mailbox}"),
                            &[("mailbox", &folder.name)],
                        ))
                        .on_click(move |checked: &bool, _, cx| {
                            let (checked, id) = (*checked, check_id.clone());
                            let _ = weak_check.update(cx, |this, cx| {
                                if let Some(page) = this.customize_accounts.as_mut()
                                    && let Some(block) = page.blocks.get_mut(at)
                                {
                                    block.shown_folders.insert(id, checked);
                                }
                                cx.notify();
                            });
                        }),
                    )
                    .child(div().flex_1().min_w_0().child(
                        UiLabel::new(folder.name.clone()).id(SharedString::from(format!(
                            "customize-folder-name-{at}-{}",
                            folder.id
                        ))),
                    ));
                let weak_up = cx.entity().downgrade();
                let weak_down = cx.entity().downgrade();
                let (up_id, down_id) = (folder.id.clone(), folder.id.clone());
                let (up_name, down_name) = (folder.name.clone(), folder.name.clone());
                line = line
                    .child(
                        Button::new(SharedString::from(format!(
                            "customize-folder-up-{at}-{}",
                            folder.id
                        )))
                        .ghost()
                        .compact()
                        .label("↑")
                        .accessibility_label(fill(
                            &gettext("Move {button} Up"),
                            &[("button", &up_name)],
                        ))
                        .on_click(move |_, _, cx| {
                            let _ = weak_up.update(cx, |this, cx| {
                                this.move_customize_folder(at, &up_id, -1);
                                cx.notify();
                            });
                        }),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "customize-folder-down-{at}-{}",
                            folder.id
                        )))
                        .ghost()
                        .compact()
                        .label("↓")
                        .accessibility_label(fill(
                            &gettext("Move {button} Down"),
                            &[("button", &down_name)],
                        ))
                        .on_click(move |_, _, cx| {
                            let _ = weak_down.update(cx, |this, cx| {
                                this.move_customize_folder(at, &down_id, 1);
                                cx.notify();
                            });
                        }),
                    );
                card = card.child(line);
            }
            list = list.child(card);
        }
        div()
            .v_flex()
            .max_h(px(460.))
            .overflow_y_scrollbar()
            .child(list)
            .into_any_element()
    }

    /// The Favorites page: the section's tick, the mailboxes left to add
    /// on the left and the favorites on the right, each with its arrow
    /// and name field.
    fn customize_favorites_page(
        favorites: &CustomizeFavorites,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use gpui_kit::component::scroll::ScrollableElement as _;
        let colors = cx.theme().colors;
        let weak_section = cx.entity().downgrade();
        let section = div()
            .h_flex()
            .items_center()
            .gap_2()
            .child(
                Checkbox::new("customize-favorites-section")
                    .checked(favorites.section)
                    .accessibility_label(gettext("Favorites"))
                    .on_click(move |checked: &bool, _, cx| {
                        let checked = *checked;
                        let _ = weak_section.update(cx, |this, cx| {
                            if let Some(page) = this.customize_favorites.as_mut() {
                                page.section = checked;
                            }
                            cx.notify();
                        });
                    }),
            )
            .child(
                UiLabel::new(gettext("Favorites")).id("customize-favorites-section-label"),
            );
        let mut available = div()
            .v_flex()
            .gap_1()
            .max_h(px(360.))
            .overflow_y_scrollbar();
        for (at, choice) in favorites
            .all
            .iter()
            .filter(|choice| {
                !favorites
                    .list
                    .iter()
                    .any(|favorite| favorite.key == choice.key)
            })
            .enumerate()
        {
            let weak = cx.entity().downgrade();
            let key = choice.key.clone();
            let mut words = div().v_flex().child(
                UiLabel::new(choice.name.clone())
                    .id(SharedString::from(format!("favorite-available-{at}"))),
            );
            if let Some(account) = choice
                .key
                .strip_prefix("account:")
                .and_then(|rest| rest.split(':').next())
            {
                words = words.child(
                    UiLabel::new(account.to_string())
                        .id(SharedString::from(format!(
                            "favorite-available-account-{at}"
                        )))
                        .text_size(rems(0.85))
                        .text_color(colors.muted_foreground),
                );
            }
            available = available.child(
                div()
                    .id(SharedString::from(format!("favorite-available-row-{at}")))
                    .h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(words)
                    .child(
                        Button::new(SharedString::from(format!("favorite-add-{at}")))
                            .ghost()
                            .compact()
                            .icon(IconName::ChevronRight)
                            .accessibility_label(gettext("Add to Favorites"))
                            .tooltip(gettext("Add to Favorites"))
                            .on_click(move |_, window, cx| {
                                let key = key.clone();
                                let _ = weak.update(cx, |this, cx| {
                                    this.add_customize_favorite(&key, window, cx);
                                    cx.notify();
                                });
                            }),
                    ),
            );
        }
        let shown: Vec<crate::settings::FavoriteMailbox> = favorites
            .list
            .iter()
            .filter(|favorite| favorites.names.contains_key(&favorite.key))
            .cloned()
            .collect();
        let mut chosen = div()
            .v_flex()
            .gap_1()
            .max_h(px(360.))
            .overflow_y_scrollbar();
        for (at, favorite) in shown.iter().enumerate() {
            let choice = favorites
                .all
                .iter()
                .find(|choice| choice.key == favorite.key);
            let title = choice
                .map(|choice| choice.name.clone())
                .unwrap_or_else(|| favorite.key.clone());
            let Some(input) = favorites.names.get(&favorite.key) else {
                continue;
            };
            let weak_gone = cx.entity().downgrade();
            let weak_up = cx.entity().downgrade();
            let weak_down = cx.entity().downgrade();
            let (gone_key, up_key, down_key) = (
                favorite.key.clone(),
                favorite.key.clone(),
                favorite.key.clone(),
            );
            let aria = fill(
                &gettext("Name for {mailbox} in Favorites"),
                &[("mailbox", &title)],
            );
            let row = div()
                .id(SharedString::from(format!("favorite-row-{at}")))
                .h_flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new(SharedString::from(format!("favorite-remove-{at}")))
                        .ghost()
                        .compact()
                        .icon(IconName::ChevronLeft)
                        .accessibility_label(gettext("Remove from Favorites"))
                        .tooltip(gettext("Remove from Favorites"))
                        .on_click(move |_, _, cx| {
                            let key = gone_key.clone();
                            let _ = weak_gone.update(cx, |this, cx| {
                                this.remove_customize_favorite(&key);
                                cx.notify();
                            });
                        }),
                )
                .child(div().flex_1().min_w_0().child(
                    UiLabel::new(title.clone())
                        .id(SharedString::from(format!("favorite-label-{at}"))),
                ))
                .child(
                    Button::new(SharedString::from(format!("favorite-up-{at}")))
                        .ghost()
                        .compact()
                        .label("↑")
                        .disabled(at == 0)
                        .accessibility_label(fill(
                            &gettext("Move {button} Up"),
                            &[("button", &title)],
                        ))
                        .on_click(move |_, _, cx| {
                            let key = up_key.clone();
                            let _ = weak_up.update(cx, |this, cx| {
                                this.move_customize_favorite(&key, -1);
                                cx.notify();
                            });
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!("favorite-down-{at}")))
                        .ghost()
                        .compact()
                        .label("↓")
                        .disabled(at + 1 >= shown.len())
                        .accessibility_label(fill(
                            &gettext("Move {button} Down"),
                            &[("button", &title)],
                        ))
                        .on_click(move |_, _, cx| {
                            let key = down_key.clone();
                            let _ = weak_down.update(cx, |this, cx| {
                                this.move_customize_favorite(&key, 1);
                                cx.notify();
                            });
                        }),
                )
                .child(
                    Input::new(input)
                        .id(SharedString::from(format!(
                            "favorite-name-{}",
                            favorite.key
                        )))
                        .w(px(150.))
                        .aria_label(aria),
                );
            chosen = chosen.child(row);
        }
        let heading = |text: String, id: &'static str| {
            UiLabel::new(text).id(id).text_size(rems(0.95))
        };
        div()
            .v_flex()
            .gap_3()
            .child(section)
            .child(
                div()
                    .h_flex()
                    .items_start()
                    .gap_4()
                    .child(
                        div()
                            .v_flex()
                            .gap_1()
                            .flex_1()
                            .child(heading(
                                gettext("Available Mailboxes"),
                                "favorite-available-heading",
                            ))
                            .child(available),
                    )
                    .child(
                        div()
                            .v_flex()
                            .gap_1()
                            .flex_1()
                            .child(heading(gettext("Favorites"), "favorite-chosen-heading"))
                            .child(chosen),
                    ),
            )
            .into_any_element()
    }

    /// Opens GTK's smart-mailbox editor on an empty form.
    fn open_smart_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.smart_edit = Some(self.smart_form(window, cx, None));
        cx.notify();
    }

    fn smart_form(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        existing: Option<&mailrs_domain::SmartMailbox>,
    ) -> SmartForm {
        let value = |window: &mut Window, cx: &mut Context<Self>, text: String| {
            cx.new(move |cx: &mut Context<InputState>| {
                InputState::new(window, cx).default_value(text.clone())
            })
        };
        let (id, name, from, subject, match_all) = match existing {
            Some(mailbox) => (
                Some(mailbox.id.clone()),
                mailbox.name.clone(),
                condition_value(mailbox, mailrs_domain::smart::Field::From),
                condition_value(mailbox, mailrs_domain::smart::Field::Subject),
                mailbox.match_all,
            ),
            None => (None, String::new(), String::new(), String::new(), true),
        };
        SmartForm {
            id,
            name: value(window, cx, name),
            from: value(window, cx, from),
            subject: value(window, cx, subject),
            match_all,
        }
    }

    /// Fills the form from a saved mailbox, so its rows can be changed.
    fn edit_smart(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let existing = self
            .bridge
            .settings()
            .smart_mailboxes
            .into_iter()
            .find(|mailbox| mailbox.id == id);
        if let Some(existing) = existing {
            self.smart_edit = Some(self.smart_form(window, cx, Some(&existing)));
            cx.notify();
        }
    }

    /// Writes the form's mailbox, keeping its id when it was already one.
    fn save_smart(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.smart_edit.as_ref() else {
            return;
        };
        let name = form.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            return;
        }
        let conditions: Vec<mailrs_domain::smart::Condition> = [
            (mailrs_domain::smart::Field::From, form.from.read(cx).value().trim().to_string()),
            (
                mailrs_domain::smart::Field::Subject,
                form.subject.read(cx).value().trim().to_string(),
            ),
        ]
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(field, value)| mailrs_domain::smart::Condition { field, value })
        .collect();
        let id = form.id.clone().unwrap_or_else(|| {
            format!(
                "smart-{}",
                chrono::Local::now().timestamp_millis()
            )
        });
        let mailbox = mailrs_domain::SmartMailbox {
            id,
            name,
            account: None,
            match_all: form.match_all,
            conditions,
            unread_count: Default::default(),
            trash_sent_without_asking: false,
        };
        let _ = self.bridge.change_settings(
            crate::settings::Change::SaveSmartMailbox(Box::new(mailbox)),
        );
        self.smart_edit = None;
        self.reload_all(cx);
        cx.notify();
    }

    /// Forgets a smart mailbox.
    fn delete_smart(&mut self, id: String, cx: &mut Context<Self>) {
        let _ = self
            .bridge
            .change_settings(crate::settings::Change::DeleteSmartMailbox(id));
        self.reload_all(cx);
        cx.notify();
    }

    /// Moves a slot one place in the dialog's order.
    fn move_toolbar_slot(&mut self, slot: crate::settings::ToolbarSlot, step: isize) {
        let Some(order) = self.customize_toolbar.as_mut() else {
            return;
        };
        let Some(at) = order.iter().position(|s| *s == slot) else {
            return;
        };
        let to = at as isize + step;
        if to < 0 || to as usize >= order.len() {
            return;
        }
        order.swap(at, to as usize);
    }

    /// Puts the dragged slot where `target` sits, as GTK's drop target
    /// does when the pointer comes down on a row.
    fn drop_toolbar_slot(
        &mut self,
        slot: crate::settings::ToolbarSlot,
        target: crate::settings::ToolbarSlot,
    ) {
        let Some(order) = self.customize_toolbar.as_mut() else {
            return;
        };
        if slot == target {
            return;
        }
        let (Some(from), Some(to)) = (
            order.iter().position(|s| *s == slot),
            order.iter().position(|s| *s == target),
        ) else {
            return;
        };
        let moved = order.remove(from);
        order.insert(to, moved);
    }

    /// Saves the dialog's order and closes it.
    fn save_customize_toolbar(&mut self, cx: &mut Context<Self>) {
        let Some(order) = self.customize_toolbar.take() else {
            return;
        };
        let saved = match order == crate::settings::ToolbarSlot::DEFAULT.to_vec() {
            true => None,
            false => Some(order),
        };
        let _ = self
            .bridge
            .change_settings(crate::settings::Change::Toolbar(saved));
        cx.notify();
    }

    fn check_for_mail(&mut self, cx: &mut Context<Self>) {
        self.bridge.poke_all();
        self.request_listing(cx);
        self.toast = Some(gettext("Checking for mail"));
    }

    /// Folds one wheel event over the list into the pull gesture, and
    /// checks for mail once the pull is long and slow enough. The person
    /// turns the gesture on in reading preferences; off by default, as in
    /// GTK.
    fn pulled(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        if !self.bridge.settings().pull_to_refresh {
            return;
        }
        let ScrollDelta::Pixels(delta) = event.delta else {
            self.pull.reset();
            return;
        };
        let at_top = self.list.as_ref().is_some_and(|list| {
            list.read(cx).scroll_handle().base_handle().offset().y <= px(0.)
        });
        let now = std::time::Instant::now();
        if self.pull.scroll(at_top, delta.x.into(), delta.y.into(), now) {
            self.check_for_mail(cx);
        }
        cx.notify();
    }

    /// The mailbox on screen, if it still has a row.
    fn showing(&self) -> Option<&Mailbox> {
        self.mailboxes.get(self.selected_mailbox)
    }

    /// The sidebar's rows with each row's unread count. Rows whose
    /// mailbox asks for no unread badge, or whose count is zero, show
    /// no badge: the same rule `set_counts` draws by.
    fn sidebar_snapshot(&self) -> Vec<SidebarRow> {
        // A window of its own has no sidebar to draw.
        if self.detached {
            return Vec::new();
        }
        self.sidebar
            .iter()
            .map(|entry| match entry {
                SidebarEntry::Heading(name) => SidebarRow::Heading(name.clone()),
                SidebarEntry::Row {
                    mailbox,
                    name,
                    depth,
                } => {
                    let count = self.counts.mailboxes.get(mailbox).copied().unwrap_or(0);
                    let badge = count > 0
                        && (mailbox.counts_unread()
                            || matches!(
                                mailbox,
                                Mailbox::Scheduled
                                    | Mailbox::Outbox
                                    | Mailbox::Reminders
                                    | Mailbox::FollowUp
                                    | Mailbox::Flag(_)
                            )
                            || mailbox.standard() == Some(Standard::Drafts));
                    SidebarRow::Row {
                        mailbox: mailbox.clone(),
                        name: name.clone(),
                        depth: *depth,
                        count: if badge { count } else { 0 },
                    }
                }
            })
            .collect()
    }

    /// Opens the picked sidebar row: the same ticket bump a mailbox
    /// switch makes, so rows on their way belong to another mailbox.
    fn select_sidebar(&mut self, mailbox: Mailbox, cx: &mut Context<Self>) {
        if self.showing() == Some(&mailbox) {
            return;
        }
        if let Some(index) = self.mailboxes.iter().position(|m| *m == mailbox) {
            self.selected_mailbox = index;
            let ticket = self.feed.shown();
            self.load_first_page(ticket, cx);
        }
    }

    /// Tracks the sidebar row a drag is over, so it tints as the drop's
    /// target, and stops tinting the one it left. Every droppable row
    /// hears every pointer move of the drag, and clears only its own
    /// tint, so the row under the pointer keeps its word.
    fn row_dragged(
        &mut self,
        mailbox: &Mailbox,
        event: &DragMoveEvent<DragMail>,
        cx: &mut Context<Self>,
    ) {
        let changed = match event.bounds.contains(&event.event.position) {
            true if self.drag_over.as_ref() != Some(mailbox) => {
                self.drag_over = Some(mailbox.clone());
                true
            }
            false if self.drag_over.as_ref() == Some(mailbox) => {
                self.drag_over = None;
                true
            }
            _ => false,
        };
        if changed {
            cx.notify();
        }
    }

    /// Tracks where a dragged label would land: the row under the pointer
    /// and which third of it, the mark GTK's `show_zone` paints. Every
    /// label row hears every move of the drag and clears only its own
    /// mark, so the row under the pointer keeps its word. Another
    /// account's label and the row the drag started from mark nothing, as
    /// GTK turns them away at the row.
    fn label_dragged(
        &mut self,
        row: &Mailbox,
        event: &DragMoveEvent<DragLabel>,
        cx: &mut Context<Self>,
    ) {
        let Some((account_id, label_id)) = label_of(row) else {
            return;
        };
        let dragged = event.drag(cx);
        let over = (dragged.account_id == account_id
            && dragged.label_id != label_id
            && event.bounds.contains(&event.event.position))
        .then(|| LabelOver {
            account_id,
            label_id: label_id.to_string(),
            zone: tree::zone(
                f64::from(event.event.position.y - event.bounds.origin.y),
                f64::from(event.bounds.size.height),
            ),
        });
        let changed = match &over {
            Some(over) => self.label_over.as_ref() != Some(over),
            None => self
                .label_over
                .as_ref()
                .is_some_and(|held| held.account_id == account_id && held.label_id == label_id),
        };
        if changed {
            self.label_over = over;
            cx.notify();
        }
    }

    /// The label row under the pointer and which third of it, from where
    /// the rows stood on the last frame. A drop lands where it is let go,
    /// as GTK's drop event does, rather than on the row a pointer move
    /// last reached.
    fn label_under(&self, window: &Window) -> Option<(AccountId, String, tree::Zone)> {
        let at = window.mouse_position();
        let rows = self.label_bounds.borrow();
        let row = rows.iter().find(|row| row.bounds.contains(&at))?;
        Some((
            row.account_id,
            row.label_id.clone(),
            tree::zone(
                f64::from(at.y - row.bounds.origin.y),
                f64::from(row.bounds.size.height),
            ),
        ))
    }

    /// A drag over a closed account's row: resting there for GTK's two
    /// seconds opens the account, and moving on calls the beat off.
    fn heading_dragged(
        &mut self,
        account: AccountId,
        event: &DragMoveEvent<DragMail>,
        cx: &mut Context<Self>,
    ) {
        if !event.bounds.contains(&event.event.position) {
            self.mail_holds.left(account);
            return;
        }
        if self.mail_holds.resting_on(account) {
            return;
        }
        let ticket = self.mail_holds.arrived(account);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MAIL_HOLD).await;
            let _ = this.update(cx, |this, cx| {
                if this.mail_holds.rang(account, ticket) && this.folded.remove(&account) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Carries out mail dropped on a sidebar row: GTK's `drop_on`, which
    /// moves the dragged threads there by the same rule and in the same
    /// words, and says why when they stay.
    fn drop_mail(&mut self, mail: DragMail, to: Mailbox, cx: &mut Context<Self>) {
        self.mail_holds.left_all();
        self.drag_over = None;
        let Some(from) = self.showing().cloned() else {
            cx.notify();
            return;
        };
        let bridge = Arc::clone(&self.bridge);
        let moves = |id: AccountId| !bridge.offers(id).labels;
        let lands = to.account().is_some_and(|id| bridge.offers(id).lands_mail);
        match drop_decision(&mail.targets, &from, &to, &moves, lands) {
            DropStep::Nothing => cx.notify(),
            DropStep::Refuse(words) => {
                self.toast = Some(words);
                cx.notify();
            }
            DropStep::Act(action, words) => {
                let from = from.moved_from();
                self.run_targets_words(mail.targets, action, from, words, cx);
            }
        }
    }

    /// Whether a release on `mailbox` belongs to the drag rather than to
    /// a person: the marks the drag left name its target, and GPUI fires
    /// the row's button before the row hears the drop.
    fn drop_lands_on(&self, mailbox: &Mailbox) -> bool {
        if self.drag_over.as_ref() == Some(mailbox) {
            return true;
        }
        match (self.label_over.as_ref(), label_of(mailbox)) {
            (Some(over), Some((account_id, label_id))) => {
                over.account_id == account_id && over.label_id == label_id
            }
            _ => false,
        }
    }

    /// Carries out a label dropped on another row of its account: moves
    /// it among its siblings, nests it under the row it landed inside or
    /// takes it out of one, and says why when it stays. GTK's
    /// `drop_label`, over the same `tree::place`.
    fn drop_label(&mut self, drag: DragLabel, window: &Window, cx: &mut Context<Self>) {
        self.label_over = None;
        // The row the release landed on, and which third of it, decided
        // from where the pointer let go: GTK's drop carries the point too.
        let Some((account_id, label_id, zone)) = self.label_under(window) else {
            cx.notify();
            return;
        };
        // A label of another account, and the row the drag started from,
        // take no drop, as GTK turns them away at the row.
        if account_id != drag.account_id || label_id == drag.label_id {
            cx.notify();
            return;
        }
        let filing = crate::offered::Filing::of([self.bridge.offers(account_id)]);
        let root = self
            .accounts
            .iter()
            .find(|account| account.id == account_id)
            .map(|account| format!("account:{}", account.email.to_lowercase()));
        let bridge = Arc::clone(&self.bridge);
        let (dragged, target) = (drag.label_id, label_id);
        cx.spawn(async move |this, cx| {
            let labels = bridge.account_labels(account_id).await;
            // The rows as the sidebar built them: the settings' order over
            // the store's.
            let settings = bridge.settings();
            let _ = this.update(cx, |this, cx| {
                let (labels, mut order) = match labels {
                    Ok(read) => read,
                    Err(err) => {
                        this.error = Some(err.to_string());
                        cx.notify();
                        return;
                    }
                };
                if let Some(ids) = root
                    .as_deref()
                    .and_then(|root| settings.sidebar.label_order.get(root))
                {
                    order = ids
                        .iter()
                        .enumerate()
                        .map(|(position, id)| (id.clone(), position as i64))
                        .collect();
                }
                let rows = tree::label_rows(&labels, &order);
                match tree::place(&rows, &dragged, &target, zone) {
                    Ok(None) => {}
                    Ok(Some(placement)) => this.place_label(account_id, dragged, placement, cx),
                    Err(tree::Refusal::OwnSubtree) => {
                        this.toast = Some(filing.inside_itself());
                    }
                    Err(tree::Refusal::Taken(name)) => {
                        this.toast = Some(filing.name_taken(&name));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Puts `label_id` where the tree says it goes, by its new name and
    /// its siblings' order, through the account's own service, and says
    /// GTK's words when the server refuses.
    fn place_label(
        &mut self,
        account_id: AccountId,
        label_id: String,
        placement: tree::Placement,
        cx: &mut Context<Self>,
    ) {
        let core = Arc::clone(self.bridge.core());
        let Some(sync) = core.account(account_id) else {
            self.toast = Some(gettext("That account is not connected"));
            cx.notify();
            return;
        };
        let filing = crate::offered::Filing::of([self.bridge.offers(account_id)]);
        cx.spawn(async move |this, cx| {
            let tree::Placement { name, order } = placement;
            let placed = core
                .call_for(account_id, async move {
                    sync.place_label(&label_id, &name, &order).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Err(err) = placed {
                    this.toast = Some(fill(
                        &filing.rename_failed(),
                        &[("reason", &err.to_string())],
                    ));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn reload_all(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let accounts = match bridge.accounts().await {
                Ok(accounts) => accounts,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some(err.to_string());
                        cx.notify();
                    });
                    return;
                }
            };
            let mailbox = match build_sidebar(&bridge, &accounts).await {
                Ok(built) => built,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some(err.to_string());
                        cx.notify();
                    });
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.scope = Scope::of_mail_accounts(&accounts);
                this.accounts = accounts;
                this.accounts_read = true;
                this.sidebar = mailbox.entries;
                this.counts = mailbox.counts;
                this.sidebar_labels = mailbox.labels;
                this.mailboxes = this
                    .sidebar
                    .iter()
                    .filter_map(|entry| match entry {
                        SidebarEntry::Row { mailbox, .. } => Some(mailbox.clone()),
                        SidebarEntry::Heading(_) => None,
                    })
                    .collect();
                this.selected_mailbox = 0;
                // The sidebar changed under any page on its way.
                let ticket = this.feed.shown();
                this.load_first_page(ticket, cx);
                this.show_dock_badge();
                this.show_tray_unread();
                cx.notify();
            });
        })
        .detach();
    }

    /// Follows the engine's change feed: relists the mailbox on screen,
    /// announces new mail, and settles the notices for mail that moved
    /// on. One loop reads the feed, so no event is lost to a second
    /// reader, and the mailbox list is rebuilt when an account starts.
    fn follow_events(&self, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| loop {
            let Some(event) = bridge.next_event().await else {
                return;
            };
            let coalesced = this
                .update(cx, |this, cx| {
                    this.heard(&event, cx);
                    let named = match &event {
                        mailrs_domain::ChangeEvent::ThreadsChanged {
                            account_id,
                            thread_ids,
                        } => Some(
                            thread_ids
                                .iter()
                                .map(|id| (*account_id, id.clone()))
                                .collect(),
                        ),
                        // Labels moving, mail arriving, or an account
                        // starting all need a whole rebuild, which names
                        // no threads.
                        mailrs_domain::ChangeEvent::LabelsChanged { .. }
                        | mailrs_domain::ChangeEvent::LabelsPlaced { .. }
                        | mailrs_domain::ChangeEvent::NewMail { .. }
                        | mailrs_domain::ChangeEvent::AccountStateChanged { .. } => {
                            Some(Vec::new())
                        }
                        // The rest changes nothing the list shows.
                        _ => None,
                    };
                    named.map(|named| this.feed.changed(named))
                });
            let Ok(coalesced) = coalesced else {
                return;
            };
            let Some(coalesced) = coalesced else {
                continue;
            };
            if coalesced == Coalesce::Joined {
                continue;
            }
            cx.background_executor().timer(COALESCE).await;
            let refresh = this.update(cx, |this, _| this.feed.fire());
            let Ok(refresh) = refresh else { return };
            match refresh {
                Refresh::Reload => {
                    let listed = this
                        .update(cx, |this, cx| {
                            this.request_listing(cx);
                            this.refresh_sidebar(cx);
                        })
                        .is_ok();
                    if !listed {
                        return;
                    }
                }
                Refresh::Splice(ticket, named) => {
                    let spliced = this
                        .update(cx, |this, cx| {
                            this.splice_named(ticket, named, cx);
                        })
                        .is_ok();
                    if !spliced {
                        return;
                    }
                }
            }
        })
        .detach();
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| loop {
            if bridge.next_started().await.is_err() {
                return;
            }
            let rebuild = this
                .update(cx, |this, cx| {
                    this.reload_all(cx);
                })
                .is_ok();
            if !rebuild {
                return;
            }
        })
        .detach();
    }

    /// Hands one change to the notifications: new mail is announced, and
    /// threads that moved on settle their notices. Everything else is
    /// the feed's business.
    fn heard(&mut self, event: &mailrs_domain::ChangeEvent, cx: &mut Context<Self>) {
        use mailrs_domain::ChangeEvent;
        match event {
            ChangeEvent::NewMail {
                account_id,
                message_ids,
            } => self.announce_found(*account_id, message_ids.clone(), cx),
            ChangeEvent::ThreadsChanged {
                account_id,
                thread_ids,
            } => self.settle_notifications(*account_id, thread_ids, cx),
            _ => {}
        }
    }

    /// Lists the mailbox on screen again from its first page, leaving
    /// its rows up until the new ones land. A typed query lists the
    /// stored matches for it instead, the way the GTK search does.
    fn request_listing(&mut self, cx: &mut Context<Self>) {
        let query = self
            .search
            .as_ref()
            .map(|search| search.read(cx).value().to_string())
            .unwrap_or_default();
        if !query.is_empty() {
            self.load_search_page(query, cx);
            return;
        }
        let ticket = self.feed.reload();
        self.load_first_page(ticket, cx);
    }

    /// Keeps the open thread's reader through a relist when the thread is
    /// still listed: a change event must not clear the page, reset its
    /// scroll, or rebuild its web views. Otherwise the reader follows the
    /// selection, or the top row.
    fn keep_reader_or_open(&mut self, cx: &mut Context<Self>) {
        let listed = self.open.clone().filter(|key| {
            self.rows
                .iter()
                .any(|row| (row.account_id, row.id.clone()) == *key)
        });
        match listed {
            Some(key) => {
                if self.open.as_ref() != Some(&key) || self.bodies.is_empty() {
                    self.open_thread(key, cx);
                } else {
                    cx.notify();
                }
            }
            None => {
                self.bodies.clear();
                #[cfg(target_os = "macos")]
                self.views.clear();
                // The selection may still name a thread the new list does
                // not: it goes too, and the reader follows the top row.
                self.selected.retain(|key| {
                    self.rows
                        .iter()
                        .any(|row| (row.account_id, row.id.clone()) == *key)
                });
                match self.first_selected() {
                    Some(key) => self.open_thread(key, cx),
                    None if !self.rows.is_empty() => self.select_thread(0, true, cx),
                    None => cx.notify(),
                }
            }
        }
    }

    /// Lists the first page under `ticket`, which the feed dropped all
    /// earlier requests for.
    fn load_first_page(&mut self, ticket: Ticket, cx: &mut Context<Self>) {
        let Some(mailbox) = self.mailboxes.get(self.selected_mailbox).cloned() else {
            self.rows.clear();
            self.held = Loaded::nothing();
            self.more = false;
            self.bodies.clear();
            #[cfg(target_os = "macos")]
            self.views.clear();
            self.refresh_list(cx);
            return;
        };
        let (bridge, scope, view) = (Arc::clone(&self.bridge), self.scope.clone(), self.view());
        cx.spawn(async move |this, cx| {
            let listing = bridge.list(&mailbox, &scope, &view).await;
            let _ = this.update(cx, |this, cx| {
                let Some(landed) = this.feed.first_page(ticket, &listing) else {
                    return;
                };
                match listing {
                    Ok(listing) => {
                        this.rows = without_inflight(listing.rows, &this.inflight);
                        this.held = Loaded::rows(&this.rows);
                        this.more = listing.more;
                        this.title = listing.title.clone();
                        this.subtitle = listing.subtitle.clone();
                        this.empty_title = listing.empty.title.clone();
                        this.empty_subtitle = listing.empty.description.clone();
                        this.refresh_list(cx);
                        this.selected.retain(|key| {
                            this.rows
                                .iter()
                                .any(|row| (row.account_id, row.id.clone()) == *key)
                        });
                        this.keep_reader_or_open(cx);
                        let _ = landed;
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Lists the first page of the stored matches for `query`, then, under
    /// the same ticket, the servers' answer in its place, the way the GTK
    /// search does. A newer query stops the servers' search, whose answer
    /// then stays off screen and the stored rows stay.
    fn load_search_page(&mut self, query: String, cx: &mut Context<Self>) {
        let ticket = self.feed.reload();
        let stop = Stop::default();
        self.searching = Some(stop.clone());
        let (bridge, scope, view) = (
            Arc::clone(&self.bridge),
            self.scope.clone(),
            self.view(),
        );
        cx.spawn(async move |this, cx| {
            let stored = bridge.stored_search(&query, &scope, view.clone()).await;
            let _ = this.update(cx, |this, cx| this.land_search(ticket, stored, cx));
            if stop.stopped() {
                return;
            }
            let found = bridge
                .server_search(&query, &scope, view, stop.clone())
                .await;
            let _ = this.update(cx, |this, cx| {
                if !stop.stopped() {
                    this.land_search(ticket, found, cx);
                }
            });
        })
        .detach();
    }

    /// Puts a search's answer on screen while its ticket is the current
    /// one: the stored answer first, then the servers'.
    fn land_search(
        &mut self,
        ticket: Ticket,
        listing: anyhow::Result<mailrs_sync::Listing>,
        cx: &mut Context<Self>,
    ) {
        if self.feed.first_page(ticket, &listing).is_none() {
            return;
        }
        match listing {
            Ok(listing) => {
                self.rows = without_inflight(listing.rows, &self.inflight);
                self.held = Loaded::nothing();
                self.more = false;
                self.title = listing.title.clone();
                self.subtitle = listing.subtitle.clone();
                self.empty_title = listing.empty.title.clone();
                self.empty_subtitle = listing.empty.description.clone();
                self.refresh_list(cx);
                self.keep_reader_or_open(cx);
            }
            Err(err) => {
                self.error = Some(err.to_string());
                cx.notify();
            }
        }
    }

    /// Rebuilds the rows named by a change event in place, without
    /// dropping the pages around them. A mailbox that cannot splice
    /// single rows, or one the person scrolled past, lists again.
    fn splice_named(
        &mut self,
        ticket: Ticket,
        named: Vec<(AccountId, String)>,
        cx: &mut Context<Self>,
    ) {
        let Some(mailbox) = self.mailboxes.get(self.selected_mailbox).cloned() else {
            return;
        };
        let (bridge, view, held) = (
            Arc::clone(&self.bridge),
            self.view(),
            self.held.clone(),
        );
        let this = cx.entity();
        cx.spawn(async move |_, cx| {
            let fresh = bridge.changed(&mailbox, &named, &view).await.unwrap_or(None);
            let (fresh, subtitle) = match fresh {
                Some(changed) => (Some(changed.rows), changed.subtitle),
                None => (None, String::new()),
            };
            this.update(cx, |this: &mut MailShell, cx| {
                let prunes = mailbox.folder().is_some() && !this.filter.active();
                match this.feed.spliced(ticket, fresh, prunes) {
                    Splice::Stale => {}
                    Splice::Reload => this.request_listing(cx),
                    Splice::Put(rows) => {
                        let kept = without_inflight(this.feed.place(rows, &held), &this.inflight);
                        splice_into(&mut this.rows, &named, kept);
                        this.held = Loaded::rows(&this.rows);
                        if !subtitle.is_empty() {
                            this.subtitle = subtitle.clone();
                        }
                        this.refresh_list(cx);
                        cx.notify();
                    }
                    Splice::Prune => {
                        this.rows.retain(|row| {
                            !named.contains(&(row.account_id, row.id.clone()))
                        });
                        this.held = Loaded::rows(&this.rows);
                        this.refresh_list(cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Loads the next page when the reader scrolled near the end of the
    /// list. Answers for a scrolled-past mailbox are dropped by the feed.
    fn load_next_page(&mut self, cx: &mut Context<Self>) {
        let Some(ticket) = self.feed.scrolled_to_end() else {
            return;
        };
        let Some(mailbox) = self.mailboxes.get(self.selected_mailbox).cloned() else {
            return;
        };
        let (bridge, scope, view, held) = (
            Arc::clone(&self.bridge),
            self.scope.clone(),
            self.view(),
            self.held.clone(),
        );
        cx.spawn(async move |this, cx| {
            let listing = bridge.list_more(&mailbox, &scope, &view, held).await;
            let _ = this.update(cx, |this, cx| {
                if !this.feed.next_page(ticket, &listing) {
                    return;
                }
                match listing {
                    Ok(listing) => {
                        this.rows.extend(listing.rows);
                        this.held = Loaded::rows(&this.rows);
                        this.more = listing.more;
                        this.refresh_list(cx);
                        cx.notify();
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// The settings that change what the mailbox on screen lists: row
    /// filters, the inbox slice, threading, Follow Up, and the clock.
    fn view(&self) -> View {
        let settings = self.bridge.settings();
        let takes = self.showing().is_some_and(|m| m.takes_categories());
        View {
            filter: self.filter,
            threading: settings.threading,
            category: takes.then_some(self.category),
            follow_ups: settings.suggest_follow_ups,
            now: now_millis(),
            limit: None,
        }
    }

    /// The thread the reader follows: the first selected row that is
    /// still on screen.
    fn first_selected(&self) -> Option<(AccountId, String)> {
        self.selected.iter().next().cloned()
    }

    /// Opens the thread at `index`: selects it and reads its bodies.
    /// When `replace`, the old selection goes; otherwise the row joins
    /// the multi-select and the reader keeps following the first.
    fn select_thread(&mut self, index: usize, replace: bool, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index).cloned() else {
            return;
        };
        let key = (row.account_id, row.id.clone());
        if replace {
            self.selected.clear();
            self.selected.insert(key.clone());
        } else if !self.selected.insert(key.clone()) {
            self.selected.remove(&key);
        }
        self.refresh_list(cx);
        // The picker reads the selection's labels from the last open, so
        // keep it warm as the selection moves.
        self.open_labels(cx);
        let Some(first) = self.first_selected() else {
            self.bodies.clear();
            #[cfg(target_os = "macos")]
            self.views.clear();
            cx.notify();
            return;
        };
        // The same thread is already open, but a relist may have cleared
        // its bodies: only keep the reader when something is on it.
        if self.open_key() == Some(first.clone()) && !self.bodies.is_empty() {
            cx.notify();
            return;
        }
        self.open_thread(first, cx);
    }

    /// The thread whose bodies are on screen, if any.
    fn open_key(&self) -> Option<(AccountId, String)> {
        self.open.clone()
    }

    /// Writes one message through the desktop's save dialog as the
    /// `.eml` file other mail programs read, saying where it went.
    fn export_message(
        &mut self,
        target: mailrs_domain::Target,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let Some(message_id) = target.message_id.clone() else {
            return;
        };
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let saved = rfd::AsyncFileDialog::new()
                .set_file_name(&name)
                .save_file()
                .await;
            let Some(path) = saved.map(|file| file.path().to_path_buf()) else {
                return;
            };
            let written = bridge
                .save_message(target.account_id, &message_id, path)
                .await;
            let _ = this.update(cx, |this, cx| match written {
                Ok(()) => {
                    this.toast = Some(fill(&gettext("Saved {file}"), &[("file", &name)]));
                    cx.notify();
                }
                Err(err) => {
                    this.error = Some(fill(
                        &gettext("Could not export the mail: {reason}"),
                        &[("reason", &err.to_string())],
                    ));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Fetches one attachment and asks where to save it: GTK's Save As…
    /// with the desktop's own dialog.
    fn save_attachment(
        &mut self,
        target: mailrs_domain::Target,
        attachment_id: String,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let Some(message_id) = target.message_id.clone() else {
            return;
        };
        let shown = crate::ui::window::attachment_name(&name);
        self.toast = Some(fill(&gettext("Downloading {file}…"), &[("file", &name)]));
        cx.notify();
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let data = bridge
                .attachment(target.account_id, &message_id, &attachment_id)
                .await;
            let data = match data {
                Ok(Some(data)) => data,
                Ok(None) => {
                    let _ = this.update(cx, |this, cx| {
                        this.toast = Some(gettext("That account is not connected"));
                        cx.notify();
                    });
                    return;
                }
                Err(err) => {
                    let reason = err.to_string();
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some(fill(
                            &gettext("Could not save {file}: {reason}"),
                            &[("file", &shown), ("reason", &reason)],
                        ));
                        cx.notify();
                    });
                    return;
                }
            };
            let mut dialog = rfd::AsyncFileDialog::new().set_file_name(&shown);
            if let Some(downloads) = downloads_dir() {
                dialog = dialog.set_directory(downloads);
            }
            let Some(path) = dialog.save_file().await.map(|file| file.path().to_path_buf()) else {
                return;
            };
            let saved = bridge.save_bytes(path, data).await;
            let _ = this.update(cx, |this, cx| match saved {
                Ok(()) => {
                    this.toast = Some(fill(&gettext("Saved {file}"), &[("file", &shown)]));
                    cx.notify();
                }
                Err(err) => {
                    let reason = err.to_string();
                    this.error = Some(fill(
                        &gettext("Could not save {file}: {reason}"),
                        &[("file", &shown), ("reason", &reason)],
                    ));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Fetches every attachment of one message under a folder the person
    /// picks, naming clashes aside, the way GTK's Save All does.
    fn save_all_attachments(
        &mut self,
        target: mailrs_domain::Target,
        attachments: Vec<mailrs_domain::Attachment>,
        cx: &mut Context<Self>,
    ) {
        let Some(message_id) = target.message_id.clone() else {
            return;
        };
        let count = attachments.len();
        self.toast = Some(fill_plural(
            "Saving {count} attachment…",
            "Saving {count} attachments…",
            count,
            &[("count", &count.to_string())],
        ));
        cx.notify();
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let Some(folder) = rfd::AsyncFileDialog::new()
                .pick_folder()
                .await
                .map(|folder| folder.path().to_path_buf())
            else {
                return;
            };
            let mut saved = 0usize;
            let mut failed: Vec<String> = Vec::new();
            for file in &attachments {
                let Some(attachment_id) = file.attachment_id.clone() else {
                    continue;
                };
                let data = bridge
                    .attachment(target.account_id, &message_id, &attachment_id)
                    .await;
                let Ok(Some(data)) = data else {
                    failed.push(file.filename.clone());
                    continue;
                };
                let path = crate::ui::window::unique_path(&folder, &file.filename);
                match bridge.save_bytes(path, data).await {
                    Ok(()) => saved += 1,
                    Err(_) => failed.push(file.filename.clone()),
                }
            }
            let where_to = folder
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| folder.to_string_lossy().into_owned());
            let _ = this.update(cx, |this, cx| {
                if failed.is_empty() {
                    this.toast = Some(fill_plural(
                        "Saved {count} attachment to {folder}",
                        "Saved {count} attachments to {folder}",
                        saved,
                        &[("count", &saved.to_string()), ("folder", &where_to)],
                    ));
                } else {
                    this.error = Some(fill(
                        &gettext("Saved {count} to {folder}. Could not save {files}"),
                        &[
                            ("count", &saved.to_string()),
                            ("folder", &where_to),
                            ("files", &failed.join(", ")),
                        ],
                    ));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens one attachment: a picture in a window of its own, the way
    /// GTK's Quick Look does, and anything else in the desktop's own
    /// program. The bytes go to a private copy first.
    fn quick_look(
        &mut self,
        target: mailrs_domain::Target,
        attachment_id: String,
        name: String,
        mime_type: String,
        cx: &mut Context<Self>,
    ) {
        let Some(message_id) = target.message_id.clone() else {
            return;
        };
        let bridge = Arc::clone(&self.bridge);
        self.toast = Some(fill(&gettext("Downloading {file}…"), &[("file", &name)]));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let data = bridge
                .attachment(target.account_id, &message_id, &attachment_id)
                .await;
            let data = match data {
                Ok(Some(data)) => data,
                Ok(None) => return,
                Err(err) => {
                    let reason = err.to_string();
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some(fill(
                            &gettext("Could not open {file}"),
                            &[("file", &reason)],
                        ));
                        cx.notify();
                    });
                    return;
                }
            };
            let (folder, shown) = (
                crate::ui::window::previews::folder(),
                crate::ui::window::attachment_name(&name),
            );
            let written = std::panic::catch_unwind(|| {
                crate::ui::window::previews::write(&folder, &shown, &data)
            });
            let Ok(Ok(path)) = written else {
                let _ = this.update(cx, |this, cx| {
                    this.toast = Some(fill(&gettext("Could not open {file}"), &[("file", &name)]));
                    cx.notify();
                });
                return;
            };
            let picture = mime_type.starts_with("image/");
            let (weak, options, title) = (
                this.clone(),
                gpui_kit::WindowOptions {
                    titlebar: Some(gpui_kit::TitlebarOptions {
                        title: Some(name.clone().into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                name.clone(),
            );
            let _ = this.update(cx, move |this, cx| {
                this.toast = None;
                cx.notify();
                if !picture {
                    let shown = path.to_string_lossy().into_owned();
                    open_external(&shown);
                    return;
                }
                let (path, name, target, attachment_id) = (
                    path.clone(),
                    title.clone(),
                    target.clone(),
                    attachment_id.clone(),
                );
                let opened = gpui_kit::open_window(options, cx, move |_, cx| {
                    cx.new(|_| PictureView {
                        path: path.clone(),
                        name: name.clone(),
                        target: target.clone(),
                        attachment_id: attachment_id.clone(),
                        shell: weak.clone(),
                    })
                });
                if let Err(err) = opened {
                    tracing::error!(error = %err, "could not open the picture window");
                }
            });
        })
        .detach();
    }

    /// Asks for an `.eml` file and opens it as a message of its own, the
    /// way GTK reads one from Files or the command line.
    fn open_mail_file(&mut self, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        let weak = cx.entity().downgrade();
        cx.spawn(async move |this, cx| {
            let picked = rfd::AsyncFileDialog::new()
                .add_filter(gettext("Mail file"), &["eml", "mail"])
                .pick_file()
                .await;
            let Some(path) = picked.map(|file| file.path().to_path_buf()) else {
                return;
            };
            let read = crate::ui::eml_file::read_message(&path);
            let _ = this.update(cx, move |this, cx| match read {
                Ok(bytes) => {
                    let fallback = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned());
                    if let Err(err) =
                        open_loose_window(&bytes, fallback, bridge, Some(weak), path.clone(), cx)
                    {
                        tracing::error!(error = %err, "could not open the mail file");
                    }
                }
                Err(why) => {
                    this.error = Some(why);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Opens the open conversation in a window of its own, titled with
    /// its subject, the way Cmd+O does in GTK.
    fn open_detached_window(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.open_key() else {
            return;
        };
        let subject = self
            .bodies
            .first()
            .map(|body| body.subject.trim().to_string())
            .filter(|subject| !subject.is_empty())
            .unwrap_or_else(|| gettext("Conversation"));
        let bridge = Arc::clone(&self.bridge);
        let options = gpui_kit::WindowOptions {
            titlebar: Some(gpui_kit::TitlebarOptions {
                title: Some(subject.into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let opened = gpui_kit::open_window(options, cx, move |_, cx| {
            cx.new(move |cx| MailShell::detached(Arc::clone(&bridge), key.clone(), cx))
        });
        if let Err(err) = opened {
            tracing::error!(error = %err, "could not open the conversation window");
        }
    }

    /// Shows the open thread's newest message as it arrived, in a window
    /// of its own: GTK's source window, monospace and scrolled.
    fn open_source_window(&mut self, cx: &mut Context<Self>) {
        let Some((account_id, _thread)) = self.open.clone() else {
            return;
        };
        let Some(body) = self.bodies.last() else {
            return;
        };
        let (message_id, subject) = (body.id.clone(), body.subject.clone());
        let bridge = Arc::clone(&self.bridge);
        let title = match subject.trim().is_empty() {
            true => gettext("Message Source"),
            false => format!("{} — {}", gettext("Message Source"), subject),
        };
        cx.spawn(async move |this, cx| {
            let raw = bridge.raw_message(account_id, &message_id).await;
            let _ = this.update(cx, |this, cx| match raw {
                Ok(Some(bytes)) => {
                    let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
                    let options = gpui_kit::WindowOptions {
                        titlebar: Some(gpui_kit::TitlebarOptions {
                            title: Some(title.clone().into()),
                            ..Default::default()
                        }),
                        ..Default::default()
                    };
                    let opened = gpui_kit::open_window(options, cx, move |_, cx| {
                        cx.new(|_| SourceView { text: text.into() })
                    });
                    if let Err(err) = opened {
                        tracing::error!(error = %err, "could not open the source window");
                    }
                }
                Ok(None) => {
                    this.toast = Some(gettext("That account is not connected"));
                    cx.notify();
                }
                Err(err) => {
                    this.error = Some(err.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_thread(&mut self, key: (AccountId, String), cx: &mut Context<Self>) {
        self.open = Some(key.clone());
        // The bodies land under the key, not under where the row sits:
        // rows splice while they are read, so an answer for a thread
        // the reader has moved past is dropped.
        let wanted = key.clone();
        let (account_id, thread_id) = key;
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let bodies = bridge.thread_bodies(account_id, &thread_id).await;
            let _ = this.update(cx, |this, cx| {
                if this.open.as_ref() != Some(&wanted) {
                    return;
                }
                match bodies {
                    Ok(bodies) => {
                        #[cfg(target_os = "macos")]
                        this.views.clear();
                        #[cfg(target_os = "macos")]
                        for body in &bodies {
                            this.inline
                                .remember(account_id, &body.id, &body.drawn);
                        }
                        let had_unread = bodies.iter().any(|body| body.unread);
                        this.bodies = bodies;
                        this.reader_scroll.set_offset(point(px(0.), px(0.)));
                        if had_unread {
                            this.mark_read_after_open(wanted.clone(), cx);
                        }
                        // Another thread under an open bar recounts: the
                        // views rebuild on the next frame and highlight
                        // there, since none exist yet to run a script in.
                        if this.find.is_some() {
                            let query = this.find.as_ref().map(|find| find.place.query.clone()).unwrap_or_default();
                            this.find_typed(query, cx);
                        }
                        this.ask_protection(cx);
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Leaves the narrow window's reader page for the list. The pages'
    /// web views go with it: a native view outside the layout keeps its
    /// last frame over whatever is drawn beneath it.
    fn leave_narrow_reader(&mut self, cx: &mut Context<Self>) {
        self.narrow_reader = false;
        #[cfg(target_os = "macos")]
        {
            self.views.clear();
            self.view_heights.clear();
        }
        cx.notify();
    }

    /// Moves the reader's column by a screenful, the way Page Up and Page
    /// Down move GTK's page.
    fn scroll_reader(&mut self, fraction: f32, cx: &mut Context<Self>) -> bool {
        let height = f32::from(self.reader_scroll.bounds().size.height);
        if height <= 0.0 {
            return false;
        }
        let offset = self.reader_scroll.offset();
        let moved = f32::from(offset.y) + fraction * height;
        self.reader_scroll
            .set_offset(point(px(0.), px(moved.max(0.0))));
        cx.notify();
        true
    }

    /// Moves the selection one row down or up and scrolls the list to it,
    /// opening the thread under it the way a click does. The list keeps the
    /// place in view; the shell keeps the selection.
    fn move_selection(
        &mut self,
        step: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.rows.is_empty() {
            return false;
        }
        let current = self
            .selected
            .iter()
            .find_map(|key| {
                self.rows
                    .iter()
                    .position(|row| (row.account_id, row.id.clone()) == *key)
            })
            .unwrap_or(0);
        let last = self.rows.len() as i32 - 1;
        let next = (current as i32 + step).clamp(0, last) as usize;
        self.narrow_reader = true;
        self.select_thread(next, true, cx);
        if let Some(list) = self.list.clone() {
            let row = IndexPath::new(next);
            list.update(cx, |list, cx| {
                list.scroll_to_item(row, gpui_kit::ScrollStrategy::Center, window, cx);
            });
        }
        true
    }

    /// What the More menu lists for the mail on screen: the selection the
    /// toolbar's buttons act on, the conversation its message items act
    /// on, and the account's labels and tags. The toolbar's More button
    /// and the row menu its keys open read one gathering, so the two
    /// doors never drift apart.
    fn more_menu(&self, weak: WeakEntity<MailShell>) -> MoreMenu {
        let reached = self.reached_accounts();
        let shown_ids: Vec<AccountId> = self.accounts.iter().map(|a| a.id).collect();
        let filing = crate::offered::Filing::picker(&reached, &shown_ids, |id| {
            self.bridge.offers(id)
        });
        // GTK shows Tags only where the mail on screen comes from one
        // account that keeps tags. With no row picked, the mailbox on
        // screen speaks for the account, as GTK's reach does.
        let tag_reached: Vec<AccountId> = match reached.is_empty() {
            true => match self.showing().and_then(|mailbox| mailbox.account()) {
                Some(account_id) => vec![account_id],
                None => self
                    .accounts
                    .iter()
                    .filter(|account| account.provider.serves_mail())
                    .map(|account| account.id)
                    .collect(),
            },
            false => reached.clone(),
        };
        let blockable = self
            .open
            .as_ref()
            .map(|(account_id, _)| *account_id)
            .and_then(|account_id| {
                let body = self.bodies.first()?;
                let email = body.sender.clone()?;
                // GTK's `Address::display` names the sender, falling
                // back to the address.
                let sender = match body.from.trim() {
                    "" => email.clone(),
                    shown => shown.to_string(),
                };
                Some((account_id, email, sender))
            });
        // GTK's More always lists Categorize Sender and turns its rows
        // off where the account sorts nothing, so the door stays in the
        // same place for every account.
        let categorize_from = blockable.clone().map(|(account_id, sender, _)| {
            let offers = self.bridge.offers(account_id);
            (
                account_id,
                sender,
                crate::offered::categorize_choices(offers),
                (offers.categories || offers.focused) && offers.rules,
            )
        });
        MoreMenu {
            weak,
            in_junk: self.showing().is_some_and(|m| m.folder() == Some(Folder::Junk)),
            empty: self.selected.is_empty(),
            detached: self.detached,
            filing,
            label_rows: match reached.as_slice() {
                [_] => self.label_rows.clone(),
                _ => Vec::new(),
            },
            applied_labels: self.applied_labels.clone(),
            label_account: match reached.as_slice() {
                [account] => Some(*account),
                _ => None,
            },
            single: matches!(reached.as_slice(), [_]),
            keeps_tags: crate::offered::tags_on(&tag_reached, |id| self.bridge.offers(id)),
            tag_rows: self.tag_rows.clone(),
            // Over a multi-selection the ticks would speak for one
            // thread's mail, so none show, the way GTK drops them when it
            // reaches many.
            tag_applied: match self.selected.len() {
                0 | 1 => self.applied_tags.clone(),
                _ => std::collections::HashSet::new(),
            },
            blockable,
            categorize_from,
        }
    }

    /// Opens the selected row's menu from the keyboard, at the row it
    /// acts on: Shift+F10 and the Menu key, as GTK's list answers them.
    /// Says whether there was a row to open it for.
    fn open_row_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.row_menu.is_some() {
            return true;
        }
        let Some(at) = self.selected_row_bounds(cx) else {
            return false;
        };
        let builder = self.more_menu(cx.entity().downgrade()).builder();
        let focus = self.focus.clone();
        let menu = PopupMenu::build(window, cx, move |menu, window, cx| {
            // The shell takes the focus back when the menu goes away,
            // and the menu's items act through the same path a button's
            // click does.
            builder(menu, window, cx).action_context(focus)
        });
        menu.focus_handle(cx).focus(window, cx);
        let dismissed = cx.subscribe(&menu, |this: &mut MailShell, _, _: &DismissEvent, cx| {
            this.row_menu = None;
            cx.notify();
        });
        self.row_menu = Some(RowMenu {
            menu,
            at,
            _dismissed: dismissed,
        });
        cx.notify();
        true
    }

    /// The row of the sidebar the keyboard's menu acts on: the row whose
    /// own focus handle holds the keyboard, as GTK's list acts on the
    /// row it focused.
    fn focused_sidebar_row(&self, window: &Window) -> Option<usize> {
        self.sidebar_handles
            .iter()
            .find(|(_, handle)| handle.is_focused(window))
            .map(|(position, _)| *position)
    }

    /// Opens the menu of `position` in the sidebar at the row it belongs
    /// to. A row that carries no menu opens nothing.
    fn open_sidebar_row_menu(
        &mut self,
        position: usize,
        at: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.sidebar_menu.is_some() {
            return true;
        }
        let Some(entry) = self.sidebar_snapshot().get(position).cloned() else {
            return false;
        };
        let SidebarRow::Row {
            mailbox,
            name,
            depth,
            ..
        } = entry
        else {
            return false;
        };
        // A label's menu, or the account's own row: GTK gives both a menu
        // at the row's end and on the keys.
        let menu = match label_of(&mailbox) {
            Some((account_id, label_id)) => {
                let Some(label) = self
                    .sidebar_labels
                    .get(&account_id)
                    .and_then(|(labels, _)| labels.iter().find(|l| l.id == label_id))
                    .cloned()
                else {
                    return false;
                };
                let spoken = crate::offered::Filing::of([self.bridge.offers(account_id)])
                    .options_name(&label.name.replace('/', " \u{203a} "));
                self.label_menu(account_id, label, spoken, window, cx)
            }
            None if depth == 0
                && matches!(
                    mailbox,
                    Mailbox::Standard {
                        which: Standard::Inbox,
                        ..
                    }
                ) =>
            {
                let Some(account_id) = mailbox.account() else {
                    return false;
                };
                let spoken = fill(
                    &gettext("Options for {account}"),
                    &[("account", &name)],
                );
                self.account_menu(account_id, spoken, window, cx)
            }
            None => return false,
        };
        menu.focus_handle(cx).focus(window, cx);
        let dismissed = cx.subscribe(&menu, |this: &mut MailShell, _, _: &DismissEvent, cx| {
            this.sidebar_menu = None;
            cx.notify();
        });
        self.sidebar_menu = Some(RowMenu {
            menu,
            at,
            _dismissed: dismissed,
        });
        cx.notify();
        true
    }

    /// Opens the menu of the sidebar row that has the keyboard, or says
    /// there was none for the keys to open.
    fn open_sidebar_menu_from_keys(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.sidebar_menu.is_some() {
            return true;
        }
        let Some(position) = self.focused_sidebar_row(window) else {
            return false;
        };
        let at = self.sidebar_bounds.borrow().get(&position).copied();
        let Some(at) = at else {
            return false;
        };
        self.open_sidebar_row_menu(position, at, window, cx)
    }

    /// A label's menu, worded and ordered as GTK's: Rename… and New
    /// Label Inside…, Color where the account's labels take one, Move Up
    /// and Move Down where the label has a sibling to change places with,
    /// and Delete… in the danger section.
    fn label_menu(
        &self,
        account_id: AccountId,
        label: Label,
        spoken: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<PopupMenu> {
        let offers = self.bridge.offers(account_id);
        let filing = crate::offered::Filing::of([offers]);
        let moves = self
            .sidebar_labels
            .get(&account_id)
            .map(|(labels, order)| {
                tree::moves(&tree::label_rows(labels, order), &label.id)
            })
            .unwrap_or(tree::Moves {
                up: false,
                down: false,
            });
        let weak = cx.entity().downgrade();
        let focus = self.focus.clone();
        PopupMenu::build(window, cx, move |mut menu, window, cx| {
            menu = menu.accessibility_label(spoken.clone());
            let renaming = weak.clone();
            let (account, id) = (account_id, label.id.clone());
            menu = menu.item(PopupMenuItem::new(gettext("Rename…")).on_click(
                move |_, window, cx| {
                    let (renaming, id) = (renaming.clone(), id.clone());
                    let _ = renaming.update(cx, |this, cx| {
                        this.start_label_rename(account, id, window, cx);
                    });
                },
            ));
            let inside = weak.clone();
            let (account, id) = (account_id, label.id.clone());
            menu = menu.item(
                PopupMenuItem::new(filing.new_inside_item()).on_click(
                    move |_, window, cx| {
                        let (inside, id) = (inside.clone(), id.clone());
                        let _ = inside.update(cx, |this, cx| {
                            this.start_label_inside(account, id, window, cx);
                        });
                    },
                ),
            );
            if offers.label_colors {
                let colors = weak.clone();
                let (account, id) = (account_id, label.id.clone());
                let submenu = PopupMenu::build(window, cx, move |mut menu, _, _| {
                    for index in 0..crate::ui::LABEL_COLORS.len() {
                        let colors = colors.clone();
                        let (account, id) = (account, id.clone());
                        menu = menu.item(
                            PopupMenuItem::new(crate::ui::label_color_name(index)).on_click(
                                move |_, _, cx| {
                                    let (colors, id) = (colors.clone(), id.clone());
                                    let _ = colors.update(cx, |this, cx| {
                                        this.color_label(account, id, index, cx);
                                    });
                                },
                            ),
                        );
                    }
                    menu
                });
                menu = menu.item(PopupMenuItem::submenu(gettext("Color"), submenu));
            }
            // Move Up and Move Down show only where they would move the
            // label, as GTK's menu leaves them out at either end.
            if moves.up || moves.down {
                menu = menu.separator();
                for (by, shown, text) in [
                    (-1, moves.up, gettext("Move Up")),
                    (1, moves.down, gettext("Move Down")),
                ] {
                    if !shown {
                        continue;
                    }
                    let moving = weak.clone();
                    let (account, id) = (account_id, label.id.clone());
                    menu = menu.item(PopupMenuItem::new(text).on_click(
                        move |_, _, cx| {
                            let (moving, id) = (moving.clone(), id.clone());
                            let _ = moving.update(cx, |this, cx| {
                                this.move_label(account, id, by, cx);
                            });
                        },
                    ));
                }
            }
            menu = menu.separator();
            let deleting = weak.clone();
            let (account, id, name) =
                (account_id, label.id.clone(), label.name.clone());
            menu.item(
                PopupMenuItem::new(gettext("Delete…"))
                    .danger()
                    .on_click(move |_, _, cx| {
                        let (deleting, id, name) =
                            (deleting.clone(), id.clone(), name.clone());
                        let _ = deleting.update(cx, |this, cx| {
                            this.label_delete = Some(LabelDelete {
                                account_id: account,
                                label_id: id,
                                name,
                            });
                            cx.notify();
                        });
                    }),
            )
            .action_context(focus)
        })
    }

    /// An account's own row's menu: GTK's three settings rows, each shown
    /// only where the account offers it.
    fn account_menu(
        &self,
        account_id: AccountId,
        spoken: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<PopupMenu> {
        let enabled = crate::offered::account_menu_actions(self.bridge.offers(account_id));
        let shows = move |name: &str| {
            enabled
                .iter()
                .any(|(action, on)| *action == name && *on)
        };
        let weak = cx.entity().downgrade();
        let focus = self.focus.clone();
        PopupMenu::build(window, cx, move |mut menu, _, _| {
            menu = menu.accessibility_label(spoken.clone());
            if shows("vacation") {
                let vacation = weak.clone();
                menu = menu.item(
                    PopupMenuItem::new(gettext("Automatic Reply…")).on_click(
                        move |_, window, cx| {
                            let _ = vacation.update(cx, |this, cx| {
                                this.open_vacation_for(account_id, window, cx);
                            });
                        },
                    ),
                );
            }
            if shows("rules") {
                let rules = weak.clone();
                menu = menu.item(
                    PopupMenuItem::new(gettext("Rules…")).on_click(move |_, _, cx| {
                        let _ = rules.update(cx, |this, cx| {
                            this.open_rules_for(account_id, cx);
                        });
                    }),
                );
            }
            if shows("hide-my-email") {
                let hidden = weak.clone();
                menu = menu.item(
                    PopupMenuItem::new(gettext("Hide My Email…")).on_click(
                        move |_, _, cx| {
                            let _ = hidden.update(cx, |this, cx| {
                                this.open_hidden_for(account_id, cx);
                            });
                        },
                    ),
                );
            }
            menu.action_context(focus)
        })
    }

    /// Opens GTK's Rename Label over the label `id`, its entry holding
    /// the name it has now.
    fn start_label_rename(
        &mut self,
        account_id: AccountId,
        label_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(current) = self
            .sidebar_labels
            .get(&account_id)
            .and_then(|(labels, _)| labels.iter().find(|l| l.id == label_id))
            .map(|label| label.name.clone())
        else {
            return;
        };
        let entry = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(gettext("Name, or Parent/Name to nest it"))
                .default_value(current.clone())
        });
        entry.update(cx, |entry, cx| entry.focus(window, cx));
        self.label_form = Some(LabelForm {
            account_id,
            renaming: Some((label_id, current)),
            entry,
        });
        cx.notify();
    }

    /// Opens GTK's New Label with `parent_id`'s name and a slash already
    /// typed, so the new one nests under it.
    fn start_label_inside(
        &mut self,
        account_id: AccountId,
        parent_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(parent) = self
            .sidebar_labels
            .get(&account_id)
            .and_then(|(labels, _)| labels.iter().find(|l| l.id == parent_id))
            .map(|label| label.name.clone())
        else {
            return;
        };
        let start = format!("{parent}/");
        let entry = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(gettext("Name, or Parent/Name to nest it"))
                .default_value(start.clone())
        });
        entry.update(cx, |entry, cx| entry.focus(window, cx));
        self.label_form = Some(LabelForm {
            account_id,
            renaming: None,
            entry,
        });
        cx.notify();
    }

    /// Carries out the label dialog: renames the label, or creates the
    /// one nested inside another, in GTK's words when the server refuses.
    fn save_label_form(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.label_form.take() else {
            return;
        };
        let entry = form.entry;
        let name = entry.read(cx).value().trim().to_string();
        if name.is_empty() {
            cx.notify();
            return;
        }
        let filing = crate::offered::Filing::of([self.bridge.offers(form.account_id)]);
        let bridge = Arc::clone(&self.bridge);
        let account_id = form.account_id;
        match form.renaming {
            Some((label_id, current)) => {
                if name == current {
                    cx.notify();
                    return;
                }
                cx.spawn(async move |this, cx| {
                    let renamed = bridge.rename_label(account_id, &label_id, &name).await;
                    let _ = this.update(cx, |this, cx| {
                        if let Err(err) = renamed {
                            this.toast = Some(fill(
                                &filing.rename_failed(),
                                &[("reason", &err.to_string())],
                            ));
                        } else {
                            this.refresh_sidebar(cx);
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            None => {
                cx.spawn(async move |this, cx| {
                    let created = bridge.create_label(account_id, &name).await;
                    let _ = this.update(cx, |this, cx| {
                        match created {
                            Ok(_) => {
                                this.toast = Some(fill(
                                    &gettext("Created “{name}”"),
                                    &[("name", &name)],
                                ));
                                this.refresh_sidebar(cx);
                            }
                            Err(err) => {
                                this.toast = Some(fill(
                                    &filing.create_failed(),
                                    &[("reason", &err.to_string())],
                                ));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// Moves a label one place up (`-1`) or down (`1`) among its
    /// siblings, through the tree GTK's `move_label` reads.
    fn move_label(
        &mut self,
        account_id: AccountId,
        label_id: String,
        by: i32,
        cx: &mut Context<Self>,
    ) {
        let Some((labels, order)) = self.sidebar_labels.get(&account_id).cloned() else {
            return;
        };
        let rows = tree::label_rows(&labels, &order);
        if let Some(placement) = tree::step(&rows, &label_id, by) {
            self.place_label(account_id, label_id, placement, cx);
        }
    }

    /// Gives a label one of Gmail's colours, as GTK's label menu does.
    fn color_label(
        &mut self,
        account_id: AccountId,
        label_id: String,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let Some((background, text)) = crate::ui::LABEL_COLORS.get(index) else {
            return;
        };
        let color = mailrs_gmail::LabelColor {
            background_color: background.to_string(),
            text_color: text.to_string(),
        };
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let colored = bridge
                .set_label_color(account_id, &label_id, color)
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Err(err) = colored {
                    this.toast = Some(fill(
                        &gettext("Could not change the color: {reason}"),
                        &[("reason", &err.to_string())],
                    ));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Deletes the label the question was asked about, in GTK's words:
    /// its mail stays, without the label.
    fn delete_label_now(&mut self, cx: &mut Context<Self>) {
        let Some(gone) = self.label_delete.take() else {
            return;
        };
        let bridge = Arc::clone(&self.bridge);
        let filing = crate::offered::Filing::of([self.bridge.offers(gone.account_id)]);
        cx.spawn(async move |this, cx| {
            let deleted = bridge
                .delete_label(gone.account_id, &gone.label_id)
                .await;
            let _ = this.update(cx, |this, cx| {
                match deleted {
                    Ok(()) => {
                        this.toast = Some(fill(
                            &gettext("Deleted “{name}”"),
                            &[("name", &gone.name)],
                        ));
                        this.refresh_sidebar(cx);
                    }
                    Err(err) => {
                        this.toast = Some(fill(
                            &filing.delete_failed(),
                            &[("reason", &err.to_string())],
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The bounds the last frame painted the row the keys act on, which
    /// the row menu points at. `None` while no row is selected, or before
    /// the selected row has been drawn.
    fn selected_row_bounds(&self, cx: &App) -> Option<Bounds<Pixels>> {
        let key = self.first_selected()?;
        let index = self
            .rows
            .iter()
            .position(|row| (row.account_id, row.id.clone()) == key)?;
        let list = self.list.as_ref()?;
        let (painted, bounds) = (*list.read(cx).delegate().selected_row.borrow())?;
        (painted == index).then_some(bounds)
    }

    /// Marks the thread on screen read after the wait the preferences
    /// ask for. A thread left before the wait ends keeps its own marks:
    /// the act runs only while the thread is still the one shown.
    fn mark_read_after_open(&mut self, wanted: (AccountId, String), cx: &mut Context<Self>) {
        let delay = match self.bridge.settings().mark_read {
            crate::settings::MarkRead::Immediately => Duration::ZERO,
            crate::settings::MarkRead::AfterDelay => Duration::from_secs(2),
            crate::settings::MarkRead::Manually => return,
        };
        let (account_id, thread_id) = wanted.clone();
        let target = mailrs_domain::Target {
            account_id,
            thread_id,
            message_id: None,
        };
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let on_screen = this
                .update(cx, |this, _| this.open.as_ref() == Some(&wanted))
                .unwrap_or(false);
            if !on_screen {
                return;
            }
            let outcome = bridge
                .act(
                    &[target],
                    MailAction::Triage(TriageAction::MarkRead),
                    History::Record,
                )
                .await;
            let _ = this.update(cx, |this, cx| match outcome {
                // The list redraws from the store and the badges follow:
                // marking read does not wait for a change event.
                Ok(_) => {
                    this.refresh_sidebar(cx);
                    this.request_listing(cx);
                }
                Err(err) => {
                    tracing::warn!(error = %err, "could not mark the open thread read");
                }
            });
        })
        .detach();
    }

    /// Asks the engines about the open thread's messages, newest first,
    /// and puts each answer's mark above its message. A message no engine
    /// has anything to say about keeps no card. Answers land under the
    /// thread key, so one for a thread already left is dropped.
    fn ask_protection(&mut self, cx: &mut Context<Self>) {
        let Some((account_id, _)) = self.open.clone() else {
            return;
        };
        let wanted = self.open.clone();
        // Newest first, the way the GTK protection run claims them.
        let ids: Vec<String> = self.bodies.iter().rev().map(|b| b.id.clone()).collect();
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let cached = bridge.cached_bodies(account_id, &ids).await.unwrap_or_default();
            let mut marks: Vec<(String, Option<crate::protection::Mark>)> = Vec::new();
            for id in &ids {
                let Some(body) = cached.get(id) else {
                    continue;
                };
                // One message at a time: a passphrase prompt may stand in
                // front of the person until they type it.
                match bridge.protection(account_id, id, body).await {
                    Ok(read) => marks.push((id.clone(), read.map(|read| read.mark))),
                    Err(_) => marks.push((id.clone(), None)),
                }
            }
            let _ = this.update(cx, |this, cx| {
                if this.open != wanted {
                    return;
                }
                for (id, mark) in marks {
                    if let Some(body) = this.bodies.iter_mut().find(|b| b.id == id) {
                        // Newest first, so an earlier mark never covers a
                        // later answer for the same message.
                        if body.protection.is_none() {
                            body.protection = mark;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The smart mailbox on screen, when the list shows one's matches.
    fn showing_smart(&self) -> Option<mailrs_domain::SmartMailbox> {
        match self.showing() {
            Some(Mailbox::Smart(smart)) => Some(smart.clone()),
            _ => None,
        }
    }

    /// Counts down a Trash from a smart mailbox: the sent messages it
    /// would leave behind are read first, then GTK's question decides
    /// whether they go along, remembers Don't Ask Again, or calls the
    /// whole Trash off. Nothing moves before the answer.
    fn prepare_smart_trash(
        &mut self,
        targets: Vec<mailrs_domain::Target>,
        smart: mailrs_domain::SmartMailbox,
        cx: &mut Context<Self>,
    ) {
        if targets.iter().all(|t| t.message_id.is_some()) {
            self.run_targets(targets, MailAction::Triage(TriageAction::Trash), cx);
            return;
        }
        let saved = self
            .bridge
            .settings()
            .smart_mailboxes
            .iter()
            .find(|m| m.id == smart.id)
            .cloned();
        // No saved row left: GTK calls the Trash off rather than guess.
        let Some(saved) = saved else {
            return;
        };
        // A remembered answer still carries the matching sent messages
        // along, the way the saved question's answer does.
        if saved.trash_sent_without_asking {
            let bridge = Arc::clone(&self.bridge);
            cx.spawn(async move |this, cx| {
                let sent = bridge.sent_in_smart(&targets, &smart).await;
                let _ = this.update(cx, |this, cx| match sent {
                    Ok(sent) => this.trash_smart_sent(targets, sent, cx),
                    Err(err) => {
                        this.error = Some(mailrs_domain::translate::with_reason(
                            &gettext("Could not check sent messages: {reason}"),
                            &err,
                            &[],
                        ));
                    }
                });
            })
            .detach();
            return;
        }
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let sent = bridge.sent_in_smart(&targets, &smart).await;
            let _ = this.update(cx, |this, cx| {
                match sent {
                    Ok(sent) if sent.is_empty() => this.trash_smart_sent(targets, sent, cx),
                    Ok(sent) => {
                        this.smart_trash = Some(SmartTrash { targets, smart, sent });
                        cx.notify();
                    }
                    Err(err) => {
                        this.error = Some(mailrs_domain::translate::with_reason(
                            &gettext("Could not check sent messages: {reason}"),
                            &err,
                            &[],
                        ));
                    }
                }
            });
        })
        .detach();
    }

    /// Calls off the Trash the sent-messages question held: Cancel
    /// answers no, and the mail stays where it is.
    fn forget_smart_trash(&mut self, cx: &mut Context<Self>) {
        self.smart_trash = None;
        self.smart_trash_remember = false;
        cx.notify();
    }

    /// Trashes `targets` carrying `sent` along, for an answer nothing
    /// asks about: a remembered Don't Ask Again, or no sent messages to
    /// ask over. Empty `sent` trashes the threads alone.
    fn trash_smart_sent(
        &mut self,
        targets: Vec<mailrs_domain::Target>,
        sent: Vec<mailrs_domain::Target>,
        cx: &mut Context<Self>,
    ) {
        let from = MovedFrom::nowhere().including_sent(sent);
        self.run_targets_from(targets, MailAction::Triage(TriageAction::Trash), from, cx);
    }

    /// Trashes what the sent-messages question held, carrying the
    /// matching sent messages along when `with_sent` says so, and
    /// remembers Don't Ask Again on the smart mailbox when ticked.
    fn trash_smart(&mut self, with_sent: bool, remember: bool, cx: &mut Context<Self>) {
        let Some(held) = self.smart_trash.take() else {
            return;
        };
        if remember {
            let mut mailbox = held.smart.clone();
            mailbox.trash_sent_without_asking = true;
            let _ = self
                .bridge
                .change_settings(crate::settings::Change::SaveSmartMailbox(Box::new(mailbox)));
        }
        match with_sent {
            true => self.trash_smart_sent(held.targets, held.sent, cx),
            false => self.run_targets(held.targets, MailAction::Triage(TriageAction::Trash), cx),
        }
    }

    /// Runs `action` on the selected threads and records it for Undo.
    fn run_action(&mut self, action: MailAction, cx: &mut Context<Self>) {
        let mut targets: Vec<mailrs_domain::Target> = self
            .selected
            .iter()
            .map(|(account_id, id)| mailrs_domain::Target::thread(*account_id, id.clone()))
            .collect();
        // A mailbox the list does not select from — Remind Me, Send
        // Later — still acts on the conversation it shows, as GTK's
        // toolbar does.
        if targets.is_empty()
            && let Some((account_id, thread_id)) = self.open.clone()
        {
            targets.push(mailrs_domain::Target::thread(account_id, thread_id));
        }
        // Trashing from a smart mailbox asks about the matching sent
        // messages first, the way GTK asks before anything moves.
        if action == MailAction::Triage(TriageAction::Trash)
            && let Some(smart) = self.showing_smart()
        {
            self.prepare_smart_trash(targets, smart, cx);
            return;
        }
        self.run_targets(targets, action, cx);
    }

    /// Runs `action` on `targets` and records it for Undo, the way the GTK
    /// mail buttons do. The toast carries GTK's words for the action, or
    /// clears when the change speaks for itself.
    fn run_targets(
        &mut self,
        targets: Vec<mailrs_domain::Target>,
        action: MailAction,
        cx: &mut Context<Self>,
    ) {
        self.run_targets_from(targets, action, MovedFrom::nowhere(), cx);
    }

    /// Runs `action` on `targets` picked from `from`, as [`Self::run_targets`]
    /// does on mail picked from nowhere: the trashing a smart mailbox's
    /// question approved, carrying the matching sent messages with it.
    fn run_targets_from(
        &mut self,
        targets: Vec<mailrs_domain::Target>,
        action: MailAction,
        from: MovedFrom,
        cx: &mut Context<Self>,
    ) {
        self.run_targets_words(targets, action, from, None, cx);
    }

    /// As [`Self::run_targets_from`], with `words` in place of the action's
    /// own toast. A drop names the mailbox it carried the mail to, and
    /// says the account's own words when the mail did not go, as GTK's
    /// `say_now` does.
    fn run_targets_words(
        &mut self,
        targets: Vec<mailrs_domain::Target>,
        action: MailAction,
        from: MovedFrom,
        words: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() {
            return;
        }
        // Rows the action takes out of this list leave at once and stay
        // out of every refresh until it ends, as GTK's in-flight rows do.
        // Message targets keep today's behavior: filing one message of a
        // thread rarely takes its row away.
        let mailbox = self.mailboxes.get(self.selected_mailbox);
        let held = match mailbox {
            Some(mailbox)
                if crate::ui::window::aftermath::leaves(&action, mailbox) =>
            {
                targets
                    .iter()
                    .filter(|target| target.message_id.is_none())
                    .map(|target| (target.account_id, target.thread_id.clone()))
                    .collect::<Vec<_>>()
            }
            _ => Vec::new(),
        };
        if !held.is_empty() {
            for key in &held {
                self.inflight.insert(key.clone());
            }
            self.rows
                .retain(|row| !self.inflight.contains(&(row.account_id, row.id.clone())));
            self.keep_reader_or_open(cx);
            cx.notify();
        }
        let threading = self.bridge.settings().threading;
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let outcome =
                bridge.act_from(&targets, action.clone(), History::Record, &from).await;
            let _ = this.update(cx, |this, cx| {
                let held_any = !held.is_empty();
                for key in held {
                    this.inflight.remove(&key);
                }
                match outcome {
                    Ok(outcome) => {
                        // A drop says the account's own words when the
                        // mail did not go, in place of its mailbox toast,
                        // as GTK's `say_now` does.
                        this.toast = match (words.is_some(), outcome.first_error()) {
                            (true, Some(error)) => Some(error.to_string()),
                            _ => words.clone().or_else(|| {
                                done_message(&action, outcome.done.len(), threading)
                            }),
                        };
                        // A filed label must tick when its menu opens
                        // again, so reread the picker's rows and ticks.
                        if matches!(action, MailAction::Triage(_)) {
                            this.open_labels(cx);
                        }
                        // The sidebar's counts follow the mail, the way
                        // GTK's do: a reminder taken back drops its badge.
                        this.refresh_sidebar(cx);
                        this.request_listing(cx);
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
                        match held_any {
                            true => this.request_listing(cx),
                            false => cx.notify(),
                        }
                    }
                }
            });
        })
        .detach();
    }

    /// Reverses the action on top of the undo stack, with GTK's words for
    /// what it took back.
    fn undo(&mut self, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let undone = bridge.undo().await;
            let _ = this.update(cx, |this, cx| {
                let Some(undone) = undone else {
                    this.toast = Some(gettext("Nothing to undo"));
                    cx.notify();
                    return;
                };
                if let Some(error) = undone.outcome.first_error() {
                    this.toast = Some(error.to_string());
                    cx.notify();
                } else {
                    this.toast = Some(fill(
                        &gettext("{action} undone"),
                        &[("action", &undone.words)],
                    ));
                    this.request_listing(cx);
                }
            });
        })
        .detach();
    }

    /// The accounts the selected threads belong to, in order: what the
    /// Labels picker files.
    fn reached_accounts(&self) -> Vec<AccountId> {
        let mut reached: Vec<AccountId> = self.selected.iter().map(|(id, _)| *id).collect();
        reached.sort_unstable();
        reached.dedup();
        reached
    }

    /// Reads the one reached account's labels into the picker, filtered to
    /// what its filing offers: user labels under Labels, user and system
    /// labels without the Inbox under Folders. The open thread's
    /// memberships come with them, so applied labels tick; a message sits
    /// in one folder, so a folder picker ticks none.
    fn open_labels(&mut self, cx: &mut Context<Self>) {
        let reached = self.reached_accounts();
        let [account_id] = reached.as_slice() else {
            self.label_rows.clear();
            self.tag_rows.clear();
            self.applied_labels.clear();
            self.applied_tags.clear();
            return;
        };
        let account_id = *account_id;
        let filing = crate::offered::Filing::of([self.bridge.offers(account_id)]);
        let bridge = Arc::clone(&self.bridge);
        let ids: Vec<String> = self.bodies.iter().map(|b| b.id.clone()).collect();
        cx.spawn(async move |this, cx| {
            let labels = bridge.account_labels(account_id).await;
            let memberships = bridge.memberships(account_id, &ids).await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                match labels {
                    Ok((labels, _)) => {
                        let mut rows: Vec<Label> = labels
                            .iter()
                            .filter(|l| match filing {
                                crate::offered::Filing::Labels => {
                                    l.kind == mailrs_domain::LabelKind::User
                                }
                                crate::offered::Filing::Folders => {
                                    matches!(
                                        l.kind,
                                        mailrs_domain::LabelKind::User
                                            | mailrs_domain::LabelKind::System
                                    ) && l.role != Some(mailrs_domain::Role::Inbox)
                                }
                            })
                            .cloned()
                            .collect();
                        rows.sort_by_key(|l| l.name.to_lowercase());
                        this.label_rows = rows.clone();
                        let mut tags: Vec<Label> = labels
                            .into_iter()
                            .filter(|l| l.kind == mailrs_domain::LabelKind::Tag)
                            .collect();
                        tags.sort_by_key(|l| l.name.to_lowercase());
                        this.tag_rows = tags;
                        // Tags tick from the same mailboxes whichever
                        // way the picker files, since a tag is applied
                        // whether the account moves mail or not.
                        this.applied_tags = memberships.into_values().flatten().collect();
                        this.applied_labels = match filing {
                            crate::offered::Filing::Labels => this.applied_tags.clone(),
                            crate::offered::Filing::Folders => {
                                std::collections::HashSet::new()
                            }
                        };
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Puts the label with `label_id` on the selection, or takes it off
    /// when `applied`: one row of the picker, the way filing_choice()
    /// reads it.
    fn toggle_label(&mut self, label_id: String, applied: bool, cx: &mut Context<Self>) {
        let triage = match applied {
            true => TriageAction::RemoveLabel(label_id),
            false => TriageAction::AddLabel(label_id),
        };
        self.run_action(MailAction::Triage(triage), cx);
    }

    /// Opens New Label for `account_id`, naming through the dialog's own
    /// entry. Creating applies the new label to the selection, the way
    /// the picker's New Label row does.
    fn ask_new_label(&mut self, account_id: AccountId, cx: &mut Context<Self>) {
        // A fresh entry each time: the last name must not linger.
        self.new_label_entry = None;
        self.new_label_in = Some(account_id);
        cx.notify();
    }

    /// Creates the label named in the dialog and puts it on the
    /// selection. An empty name creates nothing.
    fn create_label(&mut self, cx: &mut Context<Self>) {
        let Some(account_id) = self.new_label_in.take() else {
            return;
        };
        let name = self
            .new_label_entry
            .as_ref()
            .map(|entry| entry.read(cx).value().trim().to_string())
            .unwrap_or_default();
        // A fresh entry each time: the last name must not linger.
        self.new_label_entry = None;
        if name.is_empty() {
            cx.notify();
            return;
        }
        let filing = crate::offered::Filing::of([self.bridge.offers(account_id)]);
        let targets: Vec<mailrs_domain::Target> = self
            .selected
            .iter()
            .map(|(account_id, id)| mailrs_domain::Target::thread(*account_id, id.clone()))
            .collect();
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let created = bridge.create_label(account_id, &name).await;
            let _ = this.update(cx, |this, cx| {
                match created {
                    Ok(label) => {
                        this.open_labels(cx);
                        this.run_targets(
                            targets,
                            MailAction::Triage(TriageAction::AddLabel(label.id)),
                            cx,
                        );
                    }
                    Err(err) => {
                        this.toast = Some(fill(
                            &filing.create_failed(),
                            &[("reason", &err.to_string())],
                        ));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// The way off the thread's list, from its newest message: one click,
    /// a request mail, or a page. `None` when no message offers one.
    fn unsubscribe_way(&self) -> Option<(usize, mailrs_sync::Unsubscribe)> {
        // The newest message speaks last, so its way out wins.
        self.bodies
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, body)| {
                body.unsubscribe
                    .clone()
                    .map(|way| (index, way))
            })
    }

    /// Opens the find bar over the reader, focusing its entry. A second
    /// open keeps the query and recounts, the way the bar does when the
    /// thread under it changes.
    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            let entry = cx.new(|cx| {
                InputState::new(window, cx).placeholder(gettext("Find in the conversation"))
            });
            cx.subscribe(&entry, |this: &mut MailShell, state, event, cx| {
                if !matches!(event, &InputEvent::Change) {
                    return;
                }
                let query = state.read(cx).value().to_string();
                this.find_typed(query, cx);
            })
            .detach();
            self.find = Some(Find {
                entry: entry.clone(),
                place: FindPlace::default(),
            });
            entry.update(cx, |entry, cx| entry.focus(window, cx));
        }
        let query = self.find.as_ref().map(|find| find.place.query.clone()).unwrap_or_default();
        self.find_typed(query, cx);
        cx.notify();
    }

    /// The query changed: recount over the bodies on screen and move the
    /// web views' highlight to the first match. Every body counts over
    /// its plain text in Rust; the web views only mark what the bar
    /// counted.
    fn find_typed(&mut self, query: String, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.place.start(&query);
        if !query.is_empty() {
            let mut total = 0;
            for body in &self.bodies {
                total += count_matches(plain_text(body).as_str(), &query);
            }
            find.place.counted(total);
        }
        self.find_rehighlight(cx);
        cx.notify();
    }

    /// Steps the highlight to the next match, or the previous one,
    /// wrapping at the ends.
    fn find_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let stepped = match self.find.as_mut() {
            Some(find) if find.place.matches > 0 => {
                find.place.step(forward);
                true
            }
            _ => false,
        };
        if stepped {
            self.find_rehighlight(cx);
            cx.notify();
        }
    }

    /// A page asked to leave for `url`. A link whose address can pass
    /// itself off asks first; every other one goes to the desktop.
    #[cfg(target_os = "macos")]
    fn link_clicked(&mut self, url: String, cx: &mut Context<Self>) {
        match link_warning(&url) {
            Some(pending) => {
                self.pending_link = Some(pending);
                cx.notify();
            }
            None => open_external(&url),
        }
    }

    /// Closes the find bar and clears the highlight.
    fn close_find(&mut self, cx: &mut Context<Self>) {
        self.find = None;
        self.find_rehighlight(cx);
        cx.notify();
    }

    /// Marks the query's matches in every reader web view and scrolls
    /// the one holding the bar's place into view. macOS only: other
    /// platforms render bodies in TextView and labels, which hold no
    /// highlight, so the bar counts without one.
    fn find_rehighlight(&self, cx: &Context<Self>) {
        #[cfg(target_os = "macos")]
        {
            use super::find::{find_script, FIND_CLEAR};
            let Some(find) = self.find.as_ref() else {
                return;
            };
            if find.place.query.is_empty() || find.place.matches == 0 {
                for view in self.views.values() {
                    view.read_with(cx, |view, _| {
                        let _ = view.raw().evaluate_script(FIND_CLEAR);
                    });
                }
                return;
            }
            for index in 0..self.bodies.len() {
                let Some(view) = self.views.get(&index) else {
                    continue;
                };
                let local = self.find_local_at(index, &find.place.query, find.place.at);
                let script = find_script(&find.place.query, local);
                view.read_with(cx, |view, _| {
                    let _ = view.raw().evaluate_script(&script);
                });
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = cx;
        }
    }

    /// Which match of body `index` the bar's place points at, or 0 when
    /// the place sits in another body: each web view marks its own
    /// matches and only scrolls the one holding the place.
    #[cfg(target_os = "macos")]
    fn find_local_at(&self, index: usize, query: &str, at: usize) -> usize {
        let mut before = 0;
        for body in self.bodies.iter().take(index) {
            before += count_matches(plain_text(body).as_str(), query);
        }
        let count = self.bodies.get(index).map(|body| count_matches(plain_text(body).as_str(), query)).unwrap_or(0);
        match at > before && at <= before + count {
            true => at - before,
            false => 0,
        }
    }

    /// GTK's key table, where the shell has the behaviour behind it.
    /// Returns whether the key was one of these, so the window stops
    /// looking. Letters arrive only when no field took them: a text
    /// field consumes what it types.
    fn run_shortcut(
        &mut self,
        key: &str,
        shift: bool,
        alt: bool,
        secondary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // A dialog on top takes the keys, as GTK's modals do.
        if self.compose.is_some() || self.rule_form.is_some() {
            return false;
        }
        if secondary && alt {
            return match key {
                "a" => {
                    self.run_action(MailAction::Triage(TriageAction::Archive), cx);
                    cx.notify();
                    true
                }
                "m" => {
                    self.open_labels(cx);
                    true
                }
                "1" | "2" | "3" | "4" | "5" | "6" | "7" => {
                    let at = key.parse::<usize>().unwrap_or(1).saturating_sub(1);
                    match FlagColor::ALL.get(at).copied() {
                        Some(color) => {
                            self.run_action(MailAction::Flag(Some(color)), cx);
                            cx.notify();
                            true
                        }
                        None => false,
                    }
                }
                _ => false,
            };
        }
        if secondary && shift {
            return match key {
                "r" => {
                    self.reply_from_keyboard(crate::compose::ReplyKind::ReplyAll, cx);
                    true
                }
                "f" => {
                    self.reply_from_keyboard(crate::compose::ReplyKind::Forward, cx);
                    true
                }
                "j" => {
                    self.junk_from_keyboard(cx);
                    true
                }
                "l" => {
                    self.star_from_keyboard(cx);
                    true
                }
                "u" => {
                    self.read_from_keyboard(cx);
                    true
                }
                "n" => {
                    self.check_for_mail(cx);
                    true
                }
                _ => false,
            };
        }
        if secondary {
            return match key {
                "p" => {
                    self.print_open(cx);
                    true
                }
                // GTK's win.toggle-mailboxes: put the sidebar away and
                // bring it back.
                "b" => {
                    self.sidebar_hidden = !self.sidebar_hidden;
                    cx.notify();
                    true
                }
                "," | "comma" => {
                    self.open_preferences(cx);
                    cx.notify();
                    true
                }
                // macOS hands over "?" with shift already folded in.
                "?" => {
                    self.shortcuts = true;
                    cx.notify();
                    true
                }
                "/" | "slash" if shift => {
                    self.shortcuts = true;
                    cx.notify();
                    true
                }
                "z" => {
                    self.undo(cx);
                    true
                }
                "a" => {
                    self.select_every_row(cx);
                    true
                }
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" => {
                    let at = key.parse::<usize>().unwrap_or(1).saturating_sub(1);
                    match self.mailboxes.get(at).cloned() {
                        Some(mailbox) => {
                            self.select_sidebar(mailbox, cx);
                            true
                        }
                        None => false,
                    }
                }
                "plus" | "equal" | "+" | "=" => {
                    self.step_text_size(1, cx);
                    true
                }
                "minus" | "-" => {
                    self.step_text_size(-1, cx);
                    true
                }
                "0" => {
                    self.choose_text_size(crate::settings::TextSize::Normal, cx);
                    true
                }
                _ => false,
            };
        }
        if shift {
            return match key {
                "m" => {
                    self.mute_from_keyboard(cx);
                    true
                }
                _ => false,
            };
        }
        match key {
            "j" => self.move_selection(1, window, cx),
            "k" => self.move_selection(-1, window, cx),
            "e" => {
                self.run_action(MailAction::Triage(TriageAction::Archive), cx);
                cx.notify();
                true
            }
            "delete" | "backspace" | "numbersign" | "#" => {
                let action = self.trash_action();
                self.run_action(action, cx);
                cx.notify();
                true
            }
            "s" => {
                self.star_from_keyboard(cx);
                true
            }
            "u" => {
                self.read_from_keyboard(cx);
                true
            }
            "l" => {
                self.open_labels(cx);
                true
            }
            "c" => {
                self.new_message(cx);
                true
            }
            "r" => {
                self.reply_from_keyboard(crate::compose::ReplyKind::Reply, cx);
                true
            }
            "a" => {
                self.reply_from_keyboard(crate::compose::ReplyKind::ReplyAll, cx);
                true
            }
            "f" => {
                self.reply_from_keyboard(crate::compose::ReplyKind::Forward, cx);
                true
            }
            "/" | "slash" => self.focus_search(window, cx),
            _ => false,
        }
    }

    /// Applies one preference change and redraws what it makes stale.
    /// The settings file is the GTK window's own, so either shell's
    /// change lands in both.
    /// Saves the send-as form's address, and says why when it cannot:
    /// GTK turns down an address that is not one, and the account's own.
    fn save_sender_form(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.pref_sender_form.as_ref() else {
            return;
        };
        let email = form.email.read(cx).value().trim().to_string();
        let name = form.name.read(cx).value().trim().to_string();
        let account = form.account.clone();
        let sender = crate::compose::SendAsAddress {
            email: email.clone(),
            name: (!name.is_empty()).then_some(name),
            ..Default::default()
        };
        let change = crate::settings::Change::SaveSender {
            account: account.clone(),
            was: None,
            sender,
        };
        match self.bridge.change_settings(change) {
            Ok(_) => {
                self.pref_sender_form = None;
                self.error = None;
            }
            Err(err) => self.error = Some(err.to_string()),
        }
        cx.notify();
    }

    fn apply_preference(&mut self, change: crate::settings::Change, cx: &mut Context<Self>) {
        match self.bridge.change_settings(change) {
            Ok(effects) => {
                use crate::settings::Effect;
                if effects.has(Effect::TextSize) {
                    self.text_size = self.bridge.text_size();
                    self.apply_zoom(cx);
                }
                if effects.has(Effect::ListShape) {
                    self.request_listing(cx);
                }
                if effects.has(Effect::Categories)
                    || effects.has(Effect::FollowUps)
                    || effects.has(Effect::Accounts)
                {
                    self.refresh_sidebar(cx);
                }
                cx.notify();
            }
            Err(err) => {
                self.error = Some(err.to_string());
                cx.notify();
            }
        }
    }

    /// Opens GTK's Choose a Time dialog: a calendar and an hour and
    /// minute, an hour from now to start.
    fn open_remind_form(&mut self, cx: &mut Context<Self>) {
        let start = chrono::Local::now() + chrono::Duration::hours(1);
        let day = start.date_naive();
        self.remind_form = Some(RemindForm {
            month: day.with_day(1).unwrap_or(day),
            day,
            hour: start.hour(),
            minute: 0,
        });
        cx.notify();
    }

    /// Answers the Remind Me dialog: the local day and time become the
    /// moment the mail comes back.
    fn confirm_remind_form(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.remind_form.take() else {
            return;
        };
        let Some(naive) = form
            .day
            .and_hms_opt(form.hour, form.minute, 0)
            .and_then(|time| chrono::Local.from_local_datetime(&time).earliest())
        else {
            self.error = Some(gettext("That time does not exist on this clock"));
            cx.notify();
            return;
        };
        self.remind_at(naive.timestamp_millis(), cx);
        cx.notify();
    }

    /// Archives the selection and brings it back at `at`, with GTK's
    /// toast naming when.
    fn remind_at(&mut self, at: i64, cx: &mut Context<Self>) {
        let targets: Vec<mailrs_domain::Target> = self
            .selected
            .iter()
            .map(|(account_id, id)| mailrs_domain::Target::thread(*account_id, id.clone()))
            .collect();
        if targets.is_empty() {
            return;
        }
        let when = crate::format::future_date(at, chrono::Local::now());
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let outcome = bridge
                .act(&targets, MailAction::Remind { at }, History::Record)
                .await;
            let _ = this.update(cx, |this, cx| {
                match outcome {
                    Ok(_) => {
                        this.toast = Some(fill(
                            &gettext("Will remind you {when}"),
                            &[("when", &when)],
                        ));
                        this.request_listing(cx);
                    }
                    Err(err) => this.error = Some(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// What Delete does where the mailbox is the action: in Remind Me it
    /// cancels the reminder instead of trashing the mail, as GTK's
    /// Delete does.
    fn trash_action(&self) -> MailAction {
        match self.showing() {
            Some(Mailbox::Reminders) => MailAction::CancelReminder,
            _ => MailAction::Triage(TriageAction::Trash),
        }
    }

    /// Stars or unstars the selection the way the toolbar's button does.
    fn star_from_keyboard(&mut self, cx: &mut Context<Self>) {
        let state = selection_state(&self.rows, &self.selected);
        let triage = match state.all_starred {
            true => TriageAction::Unstar,
            false => TriageAction::Star,
        };
        self.run_action(MailAction::Triage(triage), cx);
        cx.notify();
    }

    /// Marks the selection read or unread, the way the toolbar's button
    /// reads the same state.
    fn read_from_keyboard(&mut self, cx: &mut Context<Self>) {
        let state = selection_state(&self.rows, &self.selected);
        let triage = match state.any_unread {
            true => TriageAction::MarkRead,
            false => TriageAction::MarkUnread,
        };
        self.run_action(MailAction::Triage(triage), cx);
        cx.notify();
    }

    /// Junk, or brings mail back in the Junk mailbox, as the toolbar's
    /// one button does.
    fn junk_from_keyboard(&mut self, cx: &mut Context<Self>) {
        let triage = match self
            .showing()
            .is_some_and(|m| m.folder() == Some(Folder::Junk))
        {
            true => TriageAction::NotJunk,
            false => TriageAction::Junk,
        };
        self.run_action(MailAction::Triage(triage), cx);
        cx.notify();
    }

    /// Asks GTK's Block Sender question about `sender`, which the
    /// toolbar's button and the narrow window's More menu both open.
    /// `email` is the address the rule blocks; `sender` is who the
    /// question names, as GTK's `Address::display` names them.
    fn ask_block(
        &mut self,
        account_id: AccountId,
        email: String,
        sender: String,
        cx: &mut Context<Self>,
    ) {
        self.block_question = Some((account_id, email, sender));
        cx.notify();
    }

    /// Mutes or unmutes the selection. The sync layer already has the
    /// action; nothing in the window called it.
    fn mute_from_keyboard(&mut self, cx: &mut Context<Self>) {
        let targets: Vec<mailrs_domain::Target> = self
            .selected
            .iter()
            .map(|(account_id, id)| mailrs_domain::Target::thread(*account_id, id.clone()))
            .collect();
        if targets.is_empty() {
            return;
        }
        let mut muted = true;
        for row in &self.rows {
            if self.selected.contains(&(row.account_id, row.id.clone())) {
                muted &= row.muted;
            }
        }
        self.run_targets(targets, MailAction::Mute { muted: !muted }, cx);
        cx.notify();
    }

    /// Opens the composer on the newest message of the open thread, the
    /// way the toolbar's reply capsule does.
    fn reply_from_keyboard(&mut self, kind: crate::compose::ReplyKind, cx: &mut Context<Self>) {
        let (Some((account_id, thread_id)), Some(body)) = (self.open.clone(), self.bodies.last())
        else {
            return;
        };
        let target = mailrs_domain::Target {
            account_id,
            thread_id,
            message_id: Some(body.id.clone()),
        };
        let title = match kind {
            crate::compose::ReplyKind::Reply => gettext("Reply"),
            crate::compose::ReplyKind::ReplyAll => gettext("Reply All"),
            crate::compose::ReplyKind::Forward => gettext("Forward"),
        };
        self.open_compose(target, kind, title, cx);
        cx.notify();
    }

    /// Selects every row the list holds, as GTK's Cmd+A does.
    fn select_every_row(&mut self, cx: &mut Context<Self>) {
        self.selected = self
            .rows
            .iter()
            .map(|row| (row.account_id, row.id.clone()))
            .collect();
        if let Some(key) = self.selected.iter().next().cloned() {
            self.open_thread(key, cx);
        }
        cx.notify();
    }

    /// Moves the reading text size one step up or down the four GTK
    /// offers, stopping at the ends.
    fn step_text_size(&mut self, step: i32, cx: &mut Context<Self>) {
        let all = crate::settings::TextSize::ALL;
        let at = all
            .iter()
            .position(|size| *size == self.text_size)
            .unwrap_or(1) as i32;
        let next = (at + step).clamp(0, all.len() as i32 - 1) as usize;
        self.choose_text_size(all[next], cx);
    }

    /// Puts the cursor in the search field, as "/" does in GTK.
    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let search = self.search_field(window, cx);
        search.update(cx, |state, cx| state.focus(window, cx));
        true
    }

    /// Moves the reading text size to `size`, saving it where GTK reads
    /// it and scaling every open body at once.
    fn choose_text_size(&mut self, size: crate::settings::TextSize, cx: &mut Context<Self>) {
        if size == self.text_size {
            return;
        }
        self.text_size = size;
        if let Err(err) = self.bridge.set_text_size(size) {
            self.error = Some(err.to_string());
        }
        self.apply_zoom(cx);
        cx.notify();
    }

    /// Prints the newest message of the open thread, the one the reader
    /// ends on. The web view opens the desktop's own print panel; the
    /// GTK reader prints its whole page, which needs a page the GPUI
    /// reader does not build yet.
    /// The page one message's web view shows: cleaned the way the GTK
    /// reader cleans it, laid in the reader's own column, with remote
    /// pictures gated by the preference. The print run reads the same
    /// page, so a printed thread looks like the reader.
    #[cfg(target_os = "macos")]
    fn message_page(&self, body: &ReaderBody, account: Option<mailrs_domain::AccountId>) -> String {
        let page = match &body.html {
            Some(html) => match account {
                Some(account_id) => self.inline.page(account_id, &body.id, html),
                None => crate::sanitize::sanitize_html(html, None),
            },
            None => crate::render::render_text(&body.text),
        };
        let page = format!("<style>{READER_CSS}</style>{page}");
        match self.bridge.settings().remote_images {
            crate::settings::RemoteImages::Always => page,
            crate::settings::RemoteImages::Ask => {
                // A sender the person allowed once keeps their pictures,
                // the way the GTK reader remembers the answer.
                if crate::images::allowed(&self.image_senders, body.sender.as_deref()) {
                    page
                } else {
                    gate_remote_images(&page)
                }
            }
        }
    }

    fn print_open(&mut self, #[allow(unused_variables)] cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        {
            let Some(index) = self.bodies.len().checked_sub(1) else {
                return;
            };
            let Some(view) = self.views.get(&index).cloned() else {
                return;
            };
            let account = self.open.as_ref().map(|(account_id, _)| *account_id);
            // GTK prints the whole conversation as one page: every
            // message's cleaned body under its sender and subject, in
            // the order the reader stacks them.
            let mut page = String::from(
                "<!doctype html><html><head><meta charset=\"utf-8\"><style>\
                 body{font:13px/1.45 -apple-system,BlinkMacSystemFont,sans-serif;margin:0}\
                 .pm-print-head{padding:14px 0 6px;border-top:1px solid #d8d8d8}\
                 .pm-print-head:first-child{border-top:0;padding-top:0}\
                 .pm-print-from{font-weight:600}\
                 .pm-print-subject{color:#444}\
                 </style></head><body>",
            );
            for (at, body) in self.bodies.iter().enumerate() {
                let class = match at {
                    0 => "pm-print-head",
                    _ => "pm-print-head",
                };
                page.push_str(&format!(
                    "<div class=\"{class}\"><div class=\"pm-print-from\">{}</div>\
                     <div class=\"pm-print-subject\">{}</div></div>",
                    html_text(&body.from),
                    html_text(&body.subject),
                ));
                page.push_str(&self.message_page(body, account));
            }
            page.push_str("</body></html>");
            // The newest view prints the combined page, then carries the
            // message it showed before, so the reader is left as it was.
            let restore = self.message_page(&self.bodies[index], account);
            let _ = view.read_with(cx, |view, _| view.raw().load_html(&page));
            cx.spawn(async move |_, cx| {
                // A local page with no pictures from the network needs
                // nothing fetched, so a moment is enough for layout.
                cx.background_executor()
                    .timer(Duration::from_millis(2500))
                    .await;
                view.read_with(cx, |view, _| {
                    if let Err(err) = view.raw().print() {
                        tracing::warn!(error = %err, "could not print the conversation");
                    }
                    // The print panel has closed by now; put the message
                    // back the way the reader draws it.
                    if let Err(err) = view.raw().load_html(&restore) {
                        tracing::warn!(error = %err, "could not restore the reader page");
                    }
                });
            })
            .detach();
        }
    }

    /// Scales the open bodies to the reading text size. macOS only: the
    /// Linux reader renders bodies in TextView, which takes no zoom yet.
    fn apply_zoom(&self, #[allow(unused_variables)] cx: &Context<Self>) {
        #[cfg(target_os = "macos")]
        {
            let zoom = self.text_size.zoom();
            for view in self.views.values() {
                view.read_with(cx, |view, _| {
                    let _ = view.set_zoom(zoom);
                    // The viewport narrows with a bigger zoom, so the page
                    // measures itself again for the reader's height.
                    let _ = view.raw().evaluate_script(&page_scripts());
                });
            }
        }
    }

    /// Opens the unsubscribe question for the thread's list, with the
    /// sender's name in its heading.
    fn ask_unsubscribe(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(body) = self.bodies.get(index) else {
            return;
        };
        let Some(way) = body.unsubscribe.clone() else {
            return;
        };
        self.pending_unsubscribe = Some((index, way));
        cx.notify();
    }



    /// The address the thread's list writes to: the first To or Cc the
    /// account may send as, else the account's own address. A request
    /// from another address may not match anyone on the list.
    fn unsubscribe_from(&self, account_id: AccountId) -> String {
        let account = self
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .map(|a| a.email.clone())
            .unwrap_or_default();
        let settings = self.bridge.settings();
        let mine: Vec<String> = settings
            .senders(&account)
            .into_iter()
            .map(|a| a.email)
            .collect();
        let to_and_cc: Vec<String> = self
            .bodies
            .iter()
            .flat_map(|b| b.to.iter().chain(b.cc.iter()).cloned())
            .collect();
        crate::ui::unsubscribe::sent_to(&to_and_cc, &mine, &account)
    }

    /// Leaves the list the question is asking about. One click goes at
    /// once; a request mail is queued from the address the list writes
    /// to; a page opens in the browser, the way the GTK run ends each of
    /// the three ways.
    fn leave_list(&mut self, cx: &mut Context<Self>) {
        let Some((index, way)) = self.pending_unsubscribe.take() else {
            return;
        };
        let Some((account_id, _)) = self.open.clone() else {
            return;
        };
        let Some(body) = self.bodies.get(index).cloned() else {
            return;
        };
        let sender = match body.from.trim().is_empty() {
            true => gettext("this list"),
            false => body.from.clone(),
        };
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let left = bridge.unsubscribe(account_id, way.clone()).await;
            let _ = this.update(cx, |this, cx| {
                let outcome = match left {
                    Ok(mailrs_sync::Leave::Done) => {
                        let how = match &way {
                            mailrs_sync::Unsubscribe::OneClick(_) => {
                                mailrs_store::unsubscribes::How::OneClick
                            }
                            mailrs_sync::Unsubscribe::Email { .. } => {
                                mailrs_store::unsubscribes::How::Email
                            }
                            mailrs_sync::Unsubscribe::Page(_)
                            | mailrs_sync::Unsubscribe::BodyLink(_) => {
                                mailrs_store::unsubscribes::How::Page
                            }
                        };
                        let bridge = Arc::clone(&this.bridge);
                        let left_sender = sender.clone();
                        cx.spawn(async move |_, _| {
                            let _ = bridge.left_list(account_id, &left_sender, how).await;
                        })
                        .detach();
                        // The banner goes with the list.
                        if let Some(body) = this.bodies.get_mut(index) {
                            body.unsubscribe = None;
                        }
                        fill(
                            &gettext("Unsubscribed from {sender}"),
                            &[("sender", &sender)],
                        )
                    }
                    Ok(mailrs_sync::Leave::Send { to, subject, body }) => {
                        // The request goes from the address the list writes
                        // to, which only this account's addresses answer.
                        let from = this.unsubscribe_from(account_id);
                        let bridge = Arc::clone(&this.bridge);
                        let sender = sender.clone();
                        cx.spawn(async move |this, cx| {
                            let sent = bridge
                                .send_unsubscribe(account_id, &from, &to, subject, body)
                                .await;
                            let _ = this.update(cx, |this, cx| {
                                match sent {
                                    Ok(None) => {
                                        if let Some(body) = this.bodies.get_mut(index) {
                                            body.unsubscribe = None;
                                        }
                                        this.toast = Some(fill(
                                            &gettext("Unsubscribed from {sender}"),
                                            &[("sender", &sender)],
                                        ));
                                    }
                                    Ok(Some(_)) => {
                                        this.toast = Some(fill(
                                            &gettext(
                                                "The request to leave {sender} waits in the Outbox. It goes out as soon as it can.",
                                            ),
                                            &[("sender", &sender)],
                                        ));
                                    }
                                    Err(err) => {
                                        this.toast = Some(fill(
                                            &gettext(
                                                "Could not unsubscribe from {sender}: {reason}",
                                            ),
                                            &[("sender", &sender), ("reason", &err.to_string())],
                                        ));
                                    }
                                }
                                cx.notify();
                            });
                        })
                        .detach();
                        String::new()
                    }
                    Ok(mailrs_sync::Leave::Open(url)) => {
                        this.bridge.open_url(&url);
                        gettext("The page needs you to finish it")
                    }
                    Err(err) => fill(
                        &gettext("Could not unsubscribe from {sender}: {reason}"),
                        &[("sender", &sender), ("reason", &err.to_string())],
                    ),
                };
                this.toast = Some(outcome);
                cx.notify();
            });
        })
        .detach();
    }

    /// Sends the answer to the invitation's organizer and toasts where it
    /// went, in GTK's words. An invitation that names no event has
    /// nothing to answer.
    fn answer_invitation(
        &mut self,
        index: usize,
        answer: mailrs_domain::invitation::Answer,
        cx: &mut Context<Self>,
    ) {
        let Some((account_id, _)) = self.open.clone() else {
            return;
        };
        let Some(body) = self.bodies.get(index).cloned() else {
            return;
        };
        let Some(opened) = body.invitation.clone() else {
            return;
        };
        if opened.invitation.uid.trim().is_empty() {
            self.toast = Some(gettext(
                "This invitation names no event, so there is nothing to answer",
            ));
            cx.notify();
            return;
        }
        let account = self
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .map(|a| a.email.clone())
            .unwrap_or_default();
        let me = opened
            .invitation
            .me(&[account])
            .map(|guest| guest.who.clone())
            .unwrap_or(mailrs_domain::Address {
                name: None,
                email: self
                    .accounts
                    .iter()
                    .find(|a| a.id == account_id)
                    .map(|a| a.email.clone())
                    .unwrap_or_default(),
            });
        let invitation = opened.invitation.clone();
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let sent = bridge
                .answer_invitation(account_id, &invitation, &me, answer)
                .await;
            let _ = this.update(cx, |this, cx| {
                match sent {
                    Ok(said) => {
                        if let Some(body) = this.bodies.get_mut(index)
                            && let Some(opened) = body.invitation.as_mut()
                        {
                            opened.answer = Some(answer);
                        }
                        this.toast = Some(said);
                        // The answer went out as mail either way; the
                        // permission is what puts the event on the
                        // person's own calendar, so it comes as an
                        // offer, the way the window asks after answering.
                        if crate::permission::card_offers_calendar_access(
                            this.bridge.offers(account_id),
                            this.withheld(account_id),
                        ) {
                            this.ask_permission(
                                account_id,
                                crate::permission::Permission::Calendar,
                                crate::permission::Occasion::Offer,
                                cx,
                            );
                        }
                    }
                    Err(err) => {
                        this.toast = Some(fill(
                            &gettext("Could not send your reply: {reason}"),
                            &[("reason", &err.to_string())],
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the reply dialog for the ⋯ menu's `target`. The draft
    /// arrives on a background task; the fields build on first render.
    /// `title` is Reply, Reply All or Forward in GTK's words.
    fn open_compose(
        &mut self,
        target: mailrs_domain::Target,
        kind: crate::compose::ReplyKind,
        title: String,
        cx: &mut Context<Self>,
    ) {
        let Some(message_id) = target.message_id.clone() else {
            return;
        };
        let bridge = Arc::clone(&self.bridge);
        let (account_id, thread_id) = (target.account_id, target.thread_id.clone());
        cx.spawn(async move |this, cx| {
            let draft = bridge
                .reply_draft(account_id, &thread_id, &message_id, kind)
                .await;
            let _ = this.update(cx, |this, cx| match draft {
                Ok(draft) => {
                    this.open_draft(draft, title, cx);
                    cx.notify();
                }
                Err(err) => {
                    this.error = Some(err.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Opens the draft the open thread ends with in the composer, the
    /// way GTK's Edit Draft does: the stored draft is called back when
    /// Send Later holds it, then its words read into the composer.
    fn edit_open_draft(&mut self, cx: &mut Context<Self>) {
        let Some((account_id, _)) = self.open.clone() else {
            return;
        };
        let Some(message_id) = self
            .bodies
            .iter()
            .rev()
            .find(|body| body.draft)
            .map(|body| body.id.clone())
        else {
            return;
        };
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let draft = bridge.draft_for_edit(account_id, &message_id).await;
            let _ = this.update(cx, |this, cx| match draft {
                Ok(Some(draft)) => {
                    this.open_draft(draft, gettext("Edit Draft"), cx);
                }
                // A message with no stored draft opens nothing, as GTK's
                // Edit Draft does.
                Ok(None) => {}
                // GTK's words when the server already sent it, another
                // app canceled it, or it would not open.
                Err(err) => {
                    this.toast = Some(err.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Opens a blank message from the account the settings prefer,
    /// signed, as GTK's New Message does.
    fn new_message(&mut self, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let draft = bridge.new_draft().await;
            let _ = this.update(cx, |this, cx| match draft {
                Ok(Some(draft)) => {
                    this.open_draft(draft, gettext("New Message"), cx);
                }
                Ok(None) => {
                    this.error = Some(gettext("Add an account to write from"));
                    cx.notify();
                }
                Err(err) => {
                    this.error = Some(err.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Opens the composer addressed to someone, as GTK's contact card
    /// does for its New Message button.
    fn write_to_address(&mut self, to: String, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let draft = bridge.new_draft().await;
            let _ = this.update(cx, |this, cx| match draft {
                Ok(Some(mut draft)) => {
                    draft.to = vec![mailrs_domain::Address {
                        name: None,
                        email: to,
                    }];
                    this.open_draft(draft, gettext("New Message"), cx);
                }
                Ok(None) => {
                    this.error = Some(gettext("Add an account to write from"));
                    cx.notify();
                }
                Err(err) => {
                    this.error = Some(err.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Adds an address to the VIPs or takes it out again, and toasts
    /// which, in GTK's words.
    fn toggle_vip(&mut self, name: String, email: String, cx: &mut Context<Self>) {
        match self.bridge.toggle_vip(email.clone(), name.clone()) {
            Ok(added) => {
                let message = match added {
                    true => {
                        fill(
                            &gettext("已将 {person} 标为重要联系人"),
                            &[("person", &name)],
                        )
                    }
                    false => {
                        fill(
                            &gettext("已取消 {person} 的重要联系人"),
                            &[("person", &name)],
                        )
                    }
                };
                self.toast = Some(message);
                // The rows' stars follow the list of VIPs.
                self.refresh_list(cx);
                cx.notify();
            }
            Err(err) => {
                self.error = Some(err.to_string());
                cx.notify();
            }
        }
    }

    /// Opens the composer on a draft made elsewhere, such as a reply to a
    /// message read from an `.eml` file.
    pub fn open_draft(&mut self, draft: crate::compose::Draft, title: String, cx: &mut Context<Self>) {
        // The Templates menu reads the saved replies for this dialog.
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let found = bridge.templates().await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if let Some(compose) = this.compose.as_mut() {
                    compose.templates = found;
                    cx.notify();
                }
            });
        })
        .detach();
        let settings = self.bridge.settings();
        let has_engine = self.bridge.has_gpg() || self.bridge.has_gpgsm();
        self.compose = Some(Compose::opening(draft, title, has_engine, &settings));
        // The engines' answer lands as soon as they give it, and the
        // Encrypt item follows from then on.
        self.check_compose_keys(cx);
        self.check_compose_signer(cx);
        cx.notify();
    }

    /// Sends the reply dialog: validates from the fields in GTK's words,
    /// closes at once, and says what happened in a toast. A failure
    /// reopens the dialog with the draft intact, the way GTK's composer
    /// reopens. `true` closes the dialog.
    /// Asks the address book for the people the recipient being typed
    /// could mean, the way GTK's completion does: the token after the
    /// last comma, leaving out the addresses already written.
    fn query_to_suggestions(&mut self, text: &str, cx: &mut Context<Self>) {
        let (_, token) = crate::contacts::current_token(text);
        let query = token.trim().to_string();
        if query.is_empty() {
            if let Some(compose) = self.compose.as_mut() {
                compose.to_suggestions.clear();
            }
            cx.notify();
            return;
        }
        let entered: Vec<String> = text
            .split([',', ';'])
            .map(|part| part.trim().to_string())
            .filter(|part| part.contains('@'))
            .collect();
        let from = self.compose.as_ref().map(|compose| compose.draft.account_id);
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let found = bridge
                .contact_suggestions(&query, entered, from, 5)
                .await
                .unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if let Some(compose) = this.compose.as_mut() {
                    compose.to_suggestions = found;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Applies a Markdown prefix or wrapper to the body where the cursor
    /// is, the way GTK's style buttons change the text under it.
    fn format_body(&mut self, format: BodyFormat, window: &mut Window, cx: &mut Context<Self>) {
        let Some(compose) = self.compose.as_ref() else {
            return;
        };
        let Some(body) = compose.body.clone() else {
            return;
        };
        body.update(cx, |state, cx| {
            let text = state.value().to_string();
            let range = state.selected_range();
            let next = match format {
                BodyFormat::Bold => wrap_selection(&text, range, "**", "**"),
                BodyFormat::Italic => wrap_selection(&text, range, "*", "*"),
                BodyFormat::Monospace => wrap_selection(&text, range, "`", "`"),
                BodyFormat::Bullet => prefix_lines(&text, range, crate::compose::LinePrefix::Bullet),
                BodyFormat::Numbered => {
                    prefix_lines(&text, range, crate::compose::LinePrefix::Numbered)
                }
                BodyFormat::Quote => prefix_lines(&text, range, crate::compose::LinePrefix::Quote),
            };
            state.replace_all(next, window, cx);
        });
        cx.notify();
    }

    /// Opens the calendar page on the month today sits in, or closes it
    /// and goes back to mail.
    fn toggle_calendar(&mut self, cx: &mut Context<Self>) {
        // The reader's pages are drawn by the system's web views, which
        // sit above everything the shell paints; leaving them up would
        // float a conversation over the calendar.
        #[cfg(target_os = "macos")]
        self.views.clear();
        if self.calendar_open {
            self.calendar_open = false;
        } else {
            self.calendar_open = true;
            if self.calendar.is_none() {
                self.calendar = Some(CalendarPage {
                    kind: CalendarKind::Month,
                    range: crate::ui::calendar::range::Range::around(
                        crate::ui::calendar::range::ViewKind::Month,
                        chrono::Local::now().date_naive(),
                    ),
                    occurrences: Vec::new(),
                    focus: None,
                });
            }
            self.load_calendar(cx);
        }
        cx.notify();
    }

    /// Shows one day of the calendar, which the month's crowded cells
    /// open.
    fn open_calendar_day(&mut self, day: chrono::NaiveDate, cx: &mut Context<Self>) {
        let Some(page) = self.calendar.as_mut() else {
            return;
        };
        page.kind = CalendarKind::Day;
        page.range = crate::ui::calendar::range::Range::around(
            crate::ui::calendar::range::ViewKind::Day,
            day,
        );
        self.load_calendar(cx);
        cx.notify();
    }

    /// Switches the page between the month grid and the agenda, reading
    /// the days it now shows.
    fn set_calendar_kind(&mut self, kind: CalendarKind, cx: &mut Context<Self>) {
        let Some(page) = self.calendar.as_mut() else {
            return;
        };
        page.kind = kind;
        let around = match kind {
            CalendarKind::Month | CalendarKind::Agenda => {
                crate::ui::calendar::range::ViewKind::Month
            }
            CalendarKind::Week => crate::ui::calendar::range::ViewKind::Week,
            CalendarKind::Day => crate::ui::calendar::range::ViewKind::Day,
        };
        page.range = crate::ui::calendar::range::Range::around(
            around,
            chrono::Local::now().date_naive(),
        );
        self.load_calendar(cx);
        cx.notify();
    }

    /// Steps the calendar a month either way, or back to today, and reads
    /// the range it lands on.
    fn step_calendar(&mut self, step: CalendarStep, cx: &mut Context<Self>) {
        let Some(page) = self.calendar.as_mut() else {
            return;
        };
        page.range = match step {
            CalendarStep::Next => page.range.next(),
            CalendarStep::Previous => page.range.previous(),
            CalendarStep::Today => {
                let around = match page.kind {
                    CalendarKind::Month | CalendarKind::Agenda => {
                        crate::ui::calendar::range::ViewKind::Month
                    }
                    CalendarKind::Week => crate::ui::calendar::range::ViewKind::Week,
                    CalendarKind::Day => crate::ui::calendar::range::ViewKind::Day,
                };
                crate::ui::calendar::range::Range::around(
                    around,
                    chrono::Local::now().date_naive(),
                )
            }
        };
        self.load_calendar(cx);
        cx.notify();
    }

    /// Opens the editor's four fields: on today, nine to ten for a new
    /// event, or on the occurrence `editing` names.
    fn open_new_event(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_event_form(None, None, window, cx);
    }

    fn open_event_form(
        &mut self,
        editing: Option<usize>,
        on_day: Option<chrono::NaiveDate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let today = on_day.unwrap_or_else(|| chrono::Local::now().date_naive());
        let mut day = today.format("%Y-%m-%d").to_string();
        let mut start_words = "09:00".to_string();
        let mut end_words = "10:00".to_string();
        let mut title = String::new();
        let mut guests_words = String::new();
        let mut remind_words = String::new();
        if let Some(index) = editing {
            let Some(page) = self.calendar.as_ref() else {
                return;
            };
            let Some(occurrence) = page.occurrences.get(index) else {
                return;
            };
            let zone = chrono::Local;
            let Some(from) = zone.timestamp_millis_opt(occurrence.start).single() else {
                return;
            };
            let Some(to) = zone.timestamp_millis_opt(occurrence.end).single() else {
                return;
            };
            day = from.format("%Y-%m-%d").to_string();
            start_words = from.format("%H:%M").to_string();
            end_words = to.format("%H:%M").to_string();
            title = occurrence.event.title.clone();
            guests_words = occurrence
                .event
                .guests
                .iter()
                .filter(|guest| !guest.me)
                .map(|guest| guest.email.clone())
                .collect::<Vec<_>>()
                .join(", ");
            remind_words = occurrence
                .event
                .reminders
                .as_ref()
                .and_then(|list| list.first())
                .map(|reminder| reminder.minutes.to_string())
                .unwrap_or_default();
            if occurrence.event.all_day {
                // The store keeps an all-day span as midnights, its end
                // exclusive, so the last day is the day before it.
                let last = to.date_naive() - chrono::Days::new(1);
                end_words = last.format("%Y-%m-%d").to_string();
            }
        }
        let repeat = editing
            .and_then(|index| {
                self.calendar.as_ref().and_then(|page| {
                    page.occurrences.get(index).map(|occurrence| {
                        let zone = zone_name(&occurrence.event.zone);
                        let day = chrono::NaiveDate::parse_from_str(&day, "%Y-%m-%d")
                            .unwrap_or_else(|_| chrono::Local::now().date_naive());
                        mailrs_domain::calendar::repeat::Repeat::read(
                            &occurrence.event.rules,
                            day,
                            zone,
                        )
                    })
                })
            })
            .unwrap_or(mailrs_domain::calendar::repeat::Repeat::Never);
        let mut field = |value: &str, placeholder: &str, cx: &mut Context<Self>| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(value.to_string())
                    .placeholder(placeholder.to_string())
            })
        };
        let heading = gettext("Title");
        let title_input = field(&title, &heading, cx);
        let day_input = field(&day, "YYYY-MM-DD", cx);
        let start_input = field(&start_words, "HH:MM", cx);
        let end_input = field(&end_words, "HH:MM", cx);
        let guests_input = field(&guests_words, "name@example.com, …", cx);
        let remind_input = field(&remind_words, "10", cx);
        let all_day = editing.is_some_and(|index| {
            self.calendar
                .as_ref()
                .and_then(|page| page.occurrences.get(index))
                .is_some_and(|occurrence| occurrence.event.all_day)
        });
        self.open_event = None;
        self.event_form = Some(EventForm {
            title: title_input,
            day: day_input,
            start: start_input,
            end: end_input,
            guests: guests_input,
            remind: remind_input,
            repeat,
            editing,
            all_day,
        });
        cx.notify();
    }

    /// Writes what the dialog holds: a new event, or an edit to the one it
    /// was opened on, through the calendar copy. The grids are read again
    /// afterwards.
    fn save_new_event(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.event_form.take() else {
            return;
        };
        let title = form.title.read(cx).value().trim().to_string();
        let day = form.day.read(cx).value().trim().to_string();
        let start = form.start.read(cx).value().trim().to_string();
        let end = form.end.read(cx).value().trim().to_string();
        let guests_words = form.guests.read(cx).value().to_string();
        let remind_words = form.remind.read(cx).value().trim().to_string();
        let guests: Vec<mailrs_domain::calendar::Guest> =
            crate::gpui::month::guest_emails(&guests_words)
                .into_iter()
                .map(|email| mailrs_domain::calendar::Guest {
                    email,
                name: None,
                answer: None,
                organizer: false,
                me: false,
            })
            .collect();
        let reminders: Vec<mailrs_domain::calendar::Reminder> = remind_words
            .parse::<u32>()
            .ok()
            .map(|minutes| {
                vec![mailrs_domain::calendar::Reminder {
                    minutes,
                    method: mailrs_domain::calendar::ReminderMethod::Notification,
                }]
            })
            .unwrap_or_default();
        let all_day = form.all_day;
        let parsed = (|| {
            let day = chrono::NaiveDate::parse_from_str(&day, "%Y-%m-%d").ok()?;
            if all_day {
                let last =
                    chrono::NaiveDate::parse_from_str(&end, "%Y-%m-%d").unwrap_or(day);
                let last = last.max(day);
                let from = crate::ui::calendar::range::local_midnight(day, &chrono::Local);
                let to = crate::ui::calendar::range::local_midnight(
                    last.checked_add_days(chrono::Days::new(1)).unwrap_or(last),
                    &chrono::Local,
                );
                return Some((from, to));
            }
            let start = chrono::NaiveTime::parse_from_str(&start, "%H:%M").ok()?;
            let end = chrono::NaiveTime::parse_from_str(&end, "%H:%M").ok()?;
            let from = chrono::TimeZone::from_local_datetime(&chrono::Local, &day.and_time(start))
                .earliest()?;
            let to = chrono::TimeZone::from_local_datetime(&chrono::Local, &day.and_time(end))
                .earliest()?;
            Some((from.timestamp_millis(), to.timestamp_millis()))
        })();
        let Some((from, to)) = parsed else {
            self.error = Some(gettext("The date or time does not read as one."));
            cx.notify();
            return;
        };
        if to <= from {
            self.error = Some(gettext("The event would end before it starts."));
            cx.notify();
            return;
        }
        let zone = iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_string());
        let tz: chrono_tz::Tz = zone.parse().unwrap_or(chrono_tz::Tz::UTC);
        let span_day =
            chrono::NaiveDate::parse_from_str(&day, "%Y-%m-%d").unwrap_or_else(|_| {
                chrono::Local
                    .timestamp_millis_opt(from)
                    .single()
                    .map_or_else(|| chrono::Local::now().date_naive(), |at| at.date_naive())
            });
        let opened_rules: Vec<String> = match form.editing {
            Some(index) => self
                .calendar
                .as_ref()
                .and_then(|page| page.occurrences.get(index))
                .map(|occurrence| occurrence.event.rules.clone())
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let (rules, rule_changed) =
            crate::gpui::month::rules_for_repeat(&form.repeat, &opened_rules, span_day, tz, all_day);
        match form.editing {
            Some(index) => {
                let Some(page) = self.calendar.as_ref() else {
                    return;
                };
                let Some(occurrence) = page.occurrences.get(index).cloned() else {
                    return;
                };
                let mut edited = (*occurrence.event).clone();
                edited.title = title;
                edited.start = from;
                edited.end = to;
                edited.all_day = all_day;
                edited.guests = guests;
                edited.reminders = Some(reminders);
                edited.rules = rules.clone();
                edited.zone = match all_day {
                    true => "UTC".to_string(),
                    false => zone,
                };
                let how = mailrs_sync::calendar_copy::event_change::Edit {
                    moves: edited.start != occurrence.event.start
                        || edited.end != occurrence.event.end,
                    seen: edited.title != occurrence.event.title
                        || edited.start != occurrence.event.start
                        || edited.end != occurrence.event.end
                        || edited.guests != occurrence.event.guests,
                    rule_changed,
                    ..Default::default()
                };
                if !occurrence.event.rules.is_empty() || rule_changed {
                    // A series' occurrence: which occurrences the edit
                    // covers is the person's answer, not ours.
                    self.scope_question = Some(ScopeAsk::Edit {
                        occurrence,
                        edited: Box::new(edited),
                        how,
                    });
                    cx.notify();
                    return;
                }
                self.start_write(
                    PendingWrite::Edit {
                        account_id: occurrence.account_id,
                        occurrence,
                        edited,
                        how,
                        scope: None,
                    },
                    cx,
                );
            }
            None => {
                let Some(target) = self
                    .calendar_list
                    .iter()
                    .find(|(_, calendar)| calendar.access.can_write())
                    .map(|(account, calendar)| (*account, calendar.id.clone()))
                else {
                    self.error = Some(gettext("There is no calendar here you may write to."));
                    cx.notify();
                    return;
                };
                let event = mailrs_domain::calendar::Event {
                    id: mailrs_sync::calendar_copy::new_event_id(),
                    calendar: target.1.clone(),
                    start: from,
                    end: to,
                    zone: match all_day {
                        true => "UTC".to_string(),
                        false => zone,
                    },
                    all_day,
                    title,
                    guests,
                    reminders: Some(reminders),
                    rules: rules.clone(),
                    busy: true,
                    ..mailrs_domain::calendar::Event::default()
                };
                self.start_write(
                    PendingWrite::New {
                        account_id: target.0,
                        event,
                    },
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// Sends a calendar write on its way: straight through when nobody
    /// but the account hears of it, through a question when guests do.
    fn start_write(&mut self, write: PendingWrite, cx: &mut Context<Self>) {
        if write.guests() {
            self.pending_write = Some(write);
            cx.notify();
            return;
        }
        self.write_pending(write, mailrs_domain::calendar::Notify::Nobody, cx);
    }

    /// Deletes an occurrence: a series asks which occurrences first,
    /// a meeting whether the guests hear of it, through the same
    /// questions an edit goes through.
    fn start_delete(
        &mut self,
        occurrence: mailrs_domain::calendar::Occurrence,
        cx: &mut Context<Self>,
    ) {
        if !occurrence.event.rules.is_empty() {
            self.scope_question = Some(ScopeAsk::Delete { occurrence });
            cx.notify();
            return;
        }
        self.start_write(
            PendingWrite::Delete {
                account_id: occurrence.account_id,
                occurrence,
                scope: None,
            },
            cx,
        );
    }

    /// Writes `write` with the notify the person chose.
    fn write_pending(
        &mut self,
        write: PendingWrite,
        notify: mailrs_domain::calendar::Notify,
        cx: &mut Context<Self>,
    ) {
        let bridge = Arc::clone(&self.bridge);
        let account_id = match &write {
            PendingWrite::New { account_id, .. }
            | PendingWrite::Edit { account_id, .. }
            | PendingWrite::Delete { account_id, .. } => *account_id,
        };
        cx.spawn(async move |this, cx| {
            let written = match write {
                PendingWrite::New { account_id, event } => {
                    bridge.create_event(account_id, event, notify).await
                }
                PendingWrite::Edit {
                    account_id,
                    occurrence,
                    edited,
                    how,
                    scope,
                } => {
                    bridge
                        .edit_event(account_id, occurrence, edited, how, scope, notify)
                        .await
                }
                PendingWrite::Delete {
                    account_id,
                    occurrence,
                    scope,
                } => bridge.remove_event(account_id, occurrence, scope, notify).await,
            };
            let _ = this.update(cx, |this, cx| {
                match written {
                    Ok(()) => {
                        this.toast = Some(gettext("The event was saved."));
                        this.load_calendar(cx);
                    }
                    Err(err) => {
                        if !ask_for_denied(this, account_id, &err, cx) {
                            this.error = Some(err.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Writes the series edit the question was about, covering the
    /// occurrences the person chose.
    fn save_edited_scope(
        &mut self,
        scope: mailrs_domain::calendar::series::RepeatScope,
        cx: &mut Context<Self>,
    ) {
        let Some(asked) = self.scope_question.take() else {
            return;
        };
        match asked {
            ScopeAsk::Edit {
                occurrence,
                edited,
                how,
            } => self.start_write(
                PendingWrite::Edit {
                    account_id: occurrence.account_id,
                    occurrence,
                    edited: *edited,
                    how,
                    scope: Some(scope),
                },
                cx,
            ),
            ScopeAsk::Delete { occurrence } => self.start_write(
                PendingWrite::Delete {
                    account_id: occurrence.account_id,
                    occurrence,
                    scope: Some(scope),
                },
                cx,
            ),
        }
    }

    /// Opens one occurrence's details, named with its calendar, the way
    /// GTK's card shows them.
    fn open_calendar_event(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(page) = self.calendar.as_ref() else {
            return;
        };
        let Some(occurrence) = page.occurrences.get(index) else {
            return;
        };
        let zone = chrono::Local;
        let when = crate::ui::calendar::words::when_words(occurrence, &zone);
        let calendar = self
            .calendar_list
            .iter()
            .find(|(account, entry)| {
                *account == occurrence.account_id && entry.id == occurrence.event.calendar
            })
            .map(|(_, entry)| entry.name.clone())
            .unwrap_or_else(|| occurrence.event.calendar.clone());
        self.open_event = Some(OpenedEvent {
            index,
            title: occurrence.event.title.clone(),
            when,
            place: occurrence.event.place.clone(),
            description: mailrs_mime::notes::text(&occurrence.event.description),
            calendar,
        });
        cx.notify();
    }

    /// Opens the automatic reply editor on the account the reader is
    /// showing; the server's answer fills its fields on the next frame.
    fn open_vacation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let account_id = self
            .showing()
            .and_then(|mailbox| mailbox.account())
            .or_else(|| self.accounts.first().map(|account| account.id));
        let Some(account_id) = account_id else {
            return;
        };
        self.open_vacation_for(account_id, window, cx);
    }

    /// Opens the automatic reply editor on `account_id`, as the account's
    /// own row's menu does.
    fn open_vacation_for(
        &mut self,
        account_id: AccountId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut field = |placeholder: &str, cx: &mut Context<Self>| {
            cx.new(|cx| {
                InputState::new(window, cx).placeholder(placeholder.to_string())
            })
        };
        let subject_input = field(&gettext("Away"), cx);
        let body_input = field(&gettext("I am away until…"), cx);
        let first_input = field("YYYY-MM-DD", cx);
        let last_input = field("YYYY-MM-DD", cx);
        self.vacation = Some(VacationForm {
            account_id,
            enabled: false,
            contacts_only: false,
            domain_only: false,
            subject: subject_input,
            body: body_input,
            first: first_input,
            last: last_input,
        });
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let reply = bridge.automatic_reply(account_id).await;
            let _ = this.update(cx, |this, cx| {
                match reply {
                    Ok(reply) => {
                        this.pending_vacation = Some(reply);
                    }
                    // The window's Grant Access page for the settings
                    // stands in for the form here: the same question,
                    // in the same words, through the kit dialog.
                    Err(err) => {
                        if !ask_for_denied(this, account_id, &err, cx) {
                            this.pending_vacation = None;
                        } else {
                            this.vacation = None;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Stores the automatic reply the dialog holds.
    fn save_vacation(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.vacation.take() else {
            return;
        };
        let midnight = |words: &str| {
            chrono::NaiveDate::parse_from_str(words.trim(), "%Y-%m-%d")
                .ok()
                .and_then(|day| {
                    chrono::TimeZone::from_local_datetime(
                        &chrono::Local,
                        &day.and_hms_opt(0, 0, 0)?,
                    )
                    .earliest()
                })
                .map(|at| at.timestamp_millis())
        };
        let reply = mailrs_sync::AutomaticReply {
            enabled: form.enabled,
            subject: form.subject.read(cx).value().to_string(),
            body: form.body.read(cx).value().to_string(),
            contacts_only: form.contacts_only,
            domain_only: form.domain_only,
            first_day: midnight(&form.first.read(cx).value()),
            last_day: midnight(&form.last.read(cx).value()),
        };
        let bridge = Arc::clone(&self.bridge);
        let account_id = form.account_id;
        cx.spawn(async move |this, cx| {
            let written = bridge.set_automatic_reply(account_id, reply).await;
            let _ = this.update(cx, |this, cx| {
                match written {
                    Ok(()) => this.toast = Some(gettext("The automatic reply was saved.")),
                    Err(err) => {
                        if !ask_for_denied(this, account_id, &err, cx) {
                            this.error = Some(err.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Offers to save a sent draft's new recipients, like GTK's sent
    /// toast does; nothing is written until the person presses Save.
    fn offer_to_save(
        &mut self,
        account_id: mailrs_domain::AccountId,
        recipients: Vec<mailrs_domain::Address>,
        cx: &mut Context<Self>,
    ) {
        if recipients.is_empty() {
            return;
        }
        let reads = self
            .accounts
            .iter()
            .find(|account| account.id == account_id)
            .is_some_and(|account| self.bridge.settings().reads_contacts(&account.email));
        if !reads {
            return;
        }
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let found = bridge.new_recipients(account_id, recipients).await;
            let _ = this.update(cx, |this, cx| {
                match found {
                    Ok(people) if !people.is_empty() => {
                        this.save_offer = Some((account_id, people));
                    }
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Saves the offered recipients to the account's address book.
    fn save_offered(&mut self, cx: &mut Context<Self>) {
        let Some((account_id, people)) = self.save_offer.take() else {
            return;
        };
        let label = self
            .accounts
            .iter()
            .find(|account| account.id == account_id)
            .map(|account| account.email.clone())
            .unwrap_or_default();
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let saved = bridge.save_recipients(account_id, people.clone()).await;
            let _ = this.update(cx, |this, cx| {
                match saved {
                    Ok(done) if done.failed.is_empty() => {
                        this.toast = Some(crate::contacts::saved_title(&people, &label));
                    }
                    Ok(done) => {
                        this.toast =
                            Some(crate::contacts::failed_title(&done.failed, &label));
                    }
                    Err(err) => {
                        if !ask_for_denied(this, account_id, &err, cx) {
                            this.error = Some(err.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Turns the offer down, so those people are not offered again.
    fn decline_offered(&mut self, cx: &mut Context<Self>) {
        let Some((account_id, people)) = self.save_offer.take() else {
            return;
        };
        let emails: Vec<String> = people.iter().map(|person| person.email.clone()).collect();
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |_, _| {
            let _ = bridge.decline_recipients(account_id, emails).await;
        })
        .detach();
        cx.notify();
    }

    /// Writes the block the question was about: mail from the sender goes
    /// to the Trash from now on, the open thread moves there too, and the
    /// reader says so.
    fn block_sender_now(&mut self, cx: &mut Context<Self>) {
        let Some((account_id, email, _)) = self.block_question.take() else {
            return;
        };
        let open = self.open.clone();
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let blocked = bridge.block_sender(account_id, email.clone()).await;
            let trashed = match (&blocked, open) {
                (Ok(()), Some((open_account, thread))) if open_account == account_id => {
                    bridge
                        .act(
                            &[mailrs_domain::Target::thread(open_account, thread)],
                            MailAction::Triage(TriageAction::Trash),
                            History::Record,
                        )
                        .await
                        .map(|_| ())
                }
                _ => Ok(()),
            };
            let _ = this.update(cx, |this, cx| {
                match (blocked, trashed) {
                    (Ok(()), Ok(())) => {
                        this.bodies.clear();
                        #[cfg(target_os = "macos")]
                        this.views.clear();
                        this.toast = Some(fill(
                            &gettext("Blocked {sender}"),
                            &[("sender", &email)],
                        ));
                        this.request_listing(cx);
                    }
                    // Blocking is the settings the window asks for; the
                    // Trash half keeps its own error.
                    (Err(err), _) => {
                        if !ask_for_denied(this, account_id, &err, cx) {
                            this.error = Some(err.to_string());
                        }
                    }
                    (_, Err(err)) => this.error = Some(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Sorts the open thread's sender into a category, moving their stored
    /// mail and their future mail there, the way GTK's Categorize Sender
    /// does.
    fn categorize_sender(
        &mut self,
        account_id: mailrs_domain::AccountId,
        email: String,
        category: mailrs_domain::Category,
        cx: &mut Context<Self>,
    ) {
        let bridge = Arc::clone(&self.bridge);
        let also = self.open.clone().and_then(|(open_account, thread)| {
            (open_account == account_id).then_some(thread)
        });
        let who = email.clone();
        cx.spawn(async move |this, cx| {
            let done = bridge
                .categorize_sender(account_id, email.clone(), also, category)
                .await;
            let _ = this.update(cx, |this, cx| {
                match done {
                    Ok(done) => {
                        if let Some(error) = done.moved.first_error() {
                            this.error = Some(error.to_string());
                        }
                        let name = category.name();
                        let values =
                            [("sender", who.as_str()), ("category", name.as_str())];
                        match done.sorted {
                            Ok(mailrs_sync::Permitted::Done(())) => {
                                this.toast = Some(fill(
                                    &gettext("Mail from {sender} now goes to {category}"),
                                    &values,
                                ));
                            }
                            Ok(mailrs_sync::Permitted::NeedsPermission) => {
                                // The stored mail moved; only sorting
                                // what comes next needs the settings.
                                this.toast = Some(fill(
                                    &gettext("Moved mail from {sender} to {category}"),
                                    &values,
                                ));
                                this.ask_permission(
                                    account_id,
                                    crate::permission::Permission::Settings,
                                    crate::permission::Occasion::Needed,
                                    cx,
                                );
                            }
                            Err(err) => {
                                this.toast = Some(mailrs_domain::translate::with_reason(
                                    &gettext(
                                        "Moved mail from {sender} to {category}, but could not sort new mail: {reason}",
                                    ),
                                    &err,
                                    &values,
                                ));
                            }
                        }
                        this.request_listing(cx);
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the contacts page with every address book, or closes it.
    fn toggle_contacts(&mut self, window: &mut Window, cx: &mut Context<Self>) {

        // The reader's pages are the system's web views, above everything
        // the shell paints; they would float over the people.
        #[cfg(target_os = "macos")]
        self.views.clear();
        if self.contacts_view.take().is_some() {
            cx.notify();
            return;
        }
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(gettext("Search People")));
        self.contacts_view = Some(ContactsPage {
            search,
            list: Vec::new(),
        });
        self.load_contacts(cx);
        cx.notify();
    }

    /// Reads every address book into the contacts page.
    fn load_contacts(&mut self, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let found = bridge.address_book().await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if let Some(page) = this.contacts_view.as_mut() {
                    page.list = found;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Turns an account's contacts on or off, then reads the page again.
    fn set_account_contacts(&mut self, email: String, on: bool, cx: &mut Context<Self>) {
        let account_id = self
            .accounts
            .iter()
            .find(|account| account.email.eq_ignore_ascii_case(&email))
            .map(|account| account.id);
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let switched = bridge.set_account_contacts(email, on).await;
            let _ = this.update(cx, |this, cx| match switched {
                Ok(_) => this.load_contacts(cx),
                Err(err) => {
                    // Reading the address book back is what needs the
                    // contacts; turning them off never does.
                    let asked = account_id
                        .is_some_and(|id| ask_for_denied(this, id, &err, cx));
                    if !asked {
                        this.error = Some(err.to_string());
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The people whose name or address holds what the search field says,
    /// as the list shows them.
    fn contacts_shown(&self, cx: &Context<Self>) -> Vec<mailrs_store::address_book::Contact> {
        let Some(page) = self.contacts_view.as_ref() else {
            return Vec::new();
        };
        let query = page.search.read(cx).value().to_string();
        page.list
            .iter()
            .filter(|contact| {
                crate::gpui::contacts::matches(contact.display(), &contact.emails, &query)
            })
            .cloned()
            .collect()
    }

    /// The contacts page: a search field and the people, each opening a
    /// card.
    fn contacts_pane(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        use gpui_kit::component::scroll::ScrollableElement as _;
        let Some(page) = self.contacts_view.as_ref() else {
            return div().into_any_element();
        };
        let mut list = div().v_flex().gap_1().w_full().min_w_0();
        let people = self.contacts_shown(cx);
        if people.is_empty() {
            list = list.child(UiLabel::new(gettext("No contacts here yet")).id("contacts-empty"));
        }
        for (at, contact) in people.iter().enumerate() {
            let shown = contact.clone();
            let mut line = div()
                .v_flex()
                .min_w_0()
                .px_2()
                .py_1()
                .gap_0p5()
                .rounded(gpui_kit::px(6.))
                .cursor_pointer()
                .hover(|style| style.bg(cx.theme().colors.accent))
                .id(format!("contact-row-{at}"))
                .child(
                    UiLabel::new(contact.display().to_string())
                        .id(format!("contact-name-{at}")),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.contact_open = Some(shown.clone());
                    cx.notify();
                }));
            if let Some(email) = contact.email() {
                line = line.child(
                    UiLabel::new(email.to_string())
                        .id(format!("contact-email-{at}"))
                        .text_size(rems(0.85))
                        .text_color(cx.theme().colors.muted_foreground),
                );
            }
            list = list.child(line);
        }
        // The heading keeps its own height and the list takes the rest;
        // the accounts sit on one wrapping row under it.
        let mut heading = div()
            .v_flex()
            .min_w_0()
            .gap_2()
            .child(UiLabel::new(gettext("People")).id("contacts-heading"));
        if let Some(error) = self.error.clone() {
            heading = heading.child(UiLabel::new(error).id("contacts-error"));
        }
        let mut accounts_row = div().h_flex().flex_wrap().gap_1();
        for account in self.accounts.clone() {
            if !self.bridge.offers(account.id).contacts {
                continue;
            }
            let email = account.email.clone();
            let on = self.bridge.settings().reads_contacts(&email);
            // A plain button, not a Checkbox: the box answers every
            // synthetic click the driver sends, the Checkbox answers none.
            let mut toggle = Button::new(format!("contacts-account-{email}"))
                .ghost()
                .compact()
                .label(match on {
                    true => format!("✓ {email}"),
                    false => format!("☐ {email}"),
                });
            if on {
                toggle = toggle.primary();
            }
            accounts_row = accounts_row.child(toggle.on_click(cx.listener(
                move |this, _, _, cx| {
                    this.set_account_contacts(email.clone(), !on, cx);
                },
            )));
        }
        div()
            .v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .p_2()
            .gap_2()
            .child(heading)
            .child(accounts_row)
            .child(Input::new(&page.search).cleanable(true).id("contacts-search"))
            .child(
                div()
                    .v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .min_w_0()
                    .overflow_y_scrollbar()
                    .child(list),
            )
            .into_any_element()
    }

    /// Opens the hidden addresses kept for the account the reader shows.
    fn open_hidden(&mut self, cx: &mut Context<Self>) {
        let Some(account_id) = self
            .showing()
            .and_then(|mailbox| mailbox.account())
            .or_else(|| self.accounts.first().map(|account| account.id))
        else {
            return;
        };
        self.open_hidden_for(account_id, cx);
    }

    /// Opens the hidden addresses kept for `account_id`, as the account's
    /// own row's menu does.
    fn open_hidden_for(&mut self, account_id: AccountId, cx: &mut Context<Self>) {
        let Some(account) = self
            .accounts
            .iter()
            .find(|account| account.id == account_id)
            .map(|account| account.email.clone())
        else {
            return;
        };
        self.hidden_page = Some(HiddenPage {
            account,
            kept: Vec::new(),
            note: None,
        });
        self.reload_hidden(cx);
        cx.notify();
    }

    /// Reads the kept hidden addresses into the dialog.
    fn reload_hidden(&mut self, cx: &mut Context<Self>) {
        let kept = self.bridge.hidden_addresses();
        if let Some(page) = self.hidden_page.as_mut() {
            page.kept = kept
                .into_iter()
                .filter(|hidden| hidden.account.eq_ignore_ascii_case(&page.account))
                .collect();
        }
        cx.notify();
    }

    /// Makes a new hidden address for the dialog's account.
    fn new_hidden(&mut self, cx: &mut Context<Self>) {
        let Some(account) = self.hidden_page.as_ref().map(|page| page.account.clone()) else {
            return;
        };
        let note = self
            .hidden_page
            .as_ref()
            .and_then(|page| page.note.as_ref())
            .map(|note| note.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let bridge = Arc::clone(&self.bridge);
        let account_id = self
            .accounts
            .iter()
            .find(|known| known.email.eq_ignore_ascii_case(&account))
            .map(|known| known.id);
        cx.spawn(async move |this, cx| {
            let made = bridge.create_hidden_address(account, note).await;
            let _ = this.update(cx, |this, cx| {
                match made {
                    Ok(_) => this.reload_hidden(cx),
                    Err(err) => {
                        let asked = account_id
                            .is_some_and(|id| ask_for_denied(this, id, &err, cx));
                        if !asked {
                            this.error = Some(err.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Turns one hidden address on or off.
    fn set_hidden(&mut self, address: String, active: bool, cx: &mut Context<Self>) {
        let Some(page) = self.hidden_page.as_ref() else {
            return;
        };
        let Some(hidden) = page
            .kept
            .iter()
            .find(|hidden| hidden.address.eq_ignore_ascii_case(&address))
            .cloned()
        else {
            return;
        };
        let account = page.account.clone();
        let account_id = self
            .accounts
            .iter()
            .find(|known| known.email.eq_ignore_ascii_case(&account))
            .map(|known| known.id);
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let changed = bridge.set_hidden_active(account, hidden, active).await;
            let _ = this.update(cx, |this, cx| {
                match changed {
                    Ok(()) => this.reload_hidden(cx),
                    Err(err) => {
                        let asked = account_id
                            .is_some_and(|id| ask_for_denied(this, id, &err, cx));
                        if !asked {
                            this.error = Some(err.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Drops one hidden address and its filters.
    fn delete_hidden(&mut self, address: String, cx: &mut Context<Self>) {
        let Some(page) = self.hidden_page.as_ref() else {
            return;
        };
        let Some(hidden) = page
            .kept
            .iter()
            .find(|hidden| hidden.address.eq_ignore_ascii_case(&address))
            .cloned()
        else {
            return;
        };
        let account = page.account.clone();
        let account_id = self
            .accounts
            .iter()
            .find(|known| known.email.eq_ignore_ascii_case(&account))
            .map(|known| known.id);
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let dropped = bridge.delete_hidden_address(account, hidden).await;
            let _ = this.update(cx, |this, cx| {
                match dropped {
                    Ok(()) => this.reload_hidden(cx),
                    Err(err) => {
                        let asked = account_id
                            .is_some_and(|id| ask_for_denied(this, id, &err, cx));
                        if !asked {
                            this.error = Some(err.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the account's rules, read from where they run.
    fn open_rules(&mut self, cx: &mut Context<Self>) {
        let Some(account_id) = self
            .showing()
            .and_then(|mailbox| mailbox.account())
            .or_else(|| self.accounts.first().map(|account| account.id))
        else {
            return;
        };
        self.open_rules_for(account_id, cx);
    }

    /// Opens `account_id`'s rules, as the account's own row's menu does.
    fn open_rules_for(&mut self, account_id: AccountId, cx: &mut Context<Self>) {
        // The reader's pages are the system's web views, above everything
        // the shell paints; they would float over the dialog and eat its
        // clicks.
        #[cfg(target_os = "macos")]
        self.views.clear();
        self.rules_page = Some(RulesPage {
            account_id,
            list: None,
        });
        self.load_rules(account_id, cx);
        cx.notify();
    }

    /// Reads the account's rules into the dialog.
    fn load_rules(&mut self, account_id: mailrs_domain::AccountId, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let read = bridge.rule_list(account_id).await;
            let _ = this.update(cx, |this, cx| {
                match read {
                    Ok(list) => {
                        if let Some(page) = this.rules_page.as_mut() {
                            page.list = Some(list);
                        }
                    }
                    Err(err) => {
                        if !ask_for_denied(this, account_id, &err, cx) {
                            this.error = Some(err.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the rule form: blank for New Rule, filled in for an edit,
    /// with what it cannot show set aside to put back on save.
    fn open_rule_form(
        &mut self,
        editing: Option<mailrs_domain::Filter>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(account_id) = self.rules_page.as_ref().map(|page| page.account_id) else {
            return;
        };
        let mut text = |placeholder: &str| {
            cx.new(|cx| {
                InputState::new(window, cx).placeholder(placeholder.to_string())
            })
        };
        self.rule_form = Some(RuleFormState {
            account_id,
            from: text(&gettext("From")),
            to: text(&gettext("To")),
            subject: text(&gettext("Subject")),
            has_words: text(&gettext("Has the Words")),
            not_words: text(&gettext("Doesn't Have")),
            has_attachment: false,
            skip_inbox: false,
            mark_read: false,
            star: false,
            never_spam: false,
            trash: false,
            label: None,
            editing: editing.clone(),
            unshown: crate::rules::Unshown::default(),
            labels: Vec::new(),
            fill: editing,
        });
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let labels = bridge
                .account_labels(account_id)
                .await
                .map(|(labels, _)| labels)
                .unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if let Some(form) = this.rule_form.as_mut() {
                    form.labels = labels
                        .into_iter()
                        .filter(|label| label.kind == mailrs_domain::LabelKind::User)
                        .collect();
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Fills an edit into the form once its labels arrive, keeping what
    /// the form cannot show to put back on save.
    fn fill_rule_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rule = self
            .rule_form
            .as_ref()
            .and_then(|form| form.fill.clone());
        let (Some(form), Some(rule)) = (self.rule_form.as_mut(), rule) else {
            return;
        };
        let offered = |id: &str| form.labels.iter().any(|label| label.id == id);
        let (filled, unshown) = crate::rules::RuleForm::read(&rule, offered);
        let mut set = |entity: &Entity<InputState>, value: String| {
            entity.update(cx, |state, cx| state.set_value(value, window, cx));
        };
        set(&form.from, filled.from.clone());
        set(&form.to, filled.to.clone());
        set(&form.subject, filled.subject.clone());
        set(&form.has_words, filled.has_words.clone());
        set(&form.not_words, filled.not_words.clone());
        form.has_attachment = filled.has_attachment;
        form.skip_inbox = filled.skip_inbox;
        form.mark_read = filled.mark_read;
        form.star = filled.star;
        form.never_spam = filled.never_spam;
        form.trash = filled.trash;
        form.label = filled.label;
        form.unshown = unshown;
        if let Some(form) = self.rule_form.as_mut() {
            form.fill = None;
        }
        cx.notify();
    }

    /// Saves the rule form: the server makes a new rule, or makes the new
    /// one and drops the old for an edit.
    fn save_rule_form(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.rule_form.take() else {
            return;
        };
        let built = crate::rules::RuleForm {
            from: form.from.read(cx).value().to_string(),
            to: form.to.read(cx).value().to_string(),
            subject: form.subject.read(cx).value().to_string(),
            has_words: form.has_words.read(cx).value().to_string(),
            not_words: form.not_words.read(cx).value().to_string(),
            has_attachment: form.has_attachment,
            skip_inbox: form.skip_inbox,
            mark_read: form.mark_read,
            star: form.star,
            label: form.label.clone(),
            never_spam: form.never_spam,
            trash: form.trash,
        };
        let filter = match built.filter_keeping(&form.unshown) {
            Ok(filter) => filter,
            // The form answers in English; sync's Sieve code puts both
            // lines in the catalogue.
            Err(reason) => {
                self.error = Some(gettext(reason));
                self.rule_form = Some(form);
                cx.notify();
                return;
            }
        };
        let (account_id, old) = (form.account_id, form.editing.clone());
        self.write_rule(account_id, old, filter, Some(form), cx);
    }

    /// Writes a new or edited rule: toasts what landed, asks about a
    /// foreign script the server refused on, and otherwise fails out
    /// loud. A refused write keeps its form; a retry carries none, the
    /// form already being back in place.
    fn write_rule(
        &mut self,
        account_id: mailrs_domain::AccountId,
        old: Option<mailrs_domain::Filter>,
        filter: mailrs_domain::Filter,
        form: Option<RuleFormState>,
        cx: &mut Context<Self>,
    ) {
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let written = match old.clone() {
                Some(old) => bridge
                    .rule_replace(account_id, old, filter.clone())
                    .await
                    .map(|replaced| (filter.clone(), Some(replaced))),
                None => bridge
                    .rule_add(account_id, filter.clone())
                    .await
                    .map(|()| (filter.clone(), None)),
            };
            let _ = this.update(cx, |this, cx| {
                match written {
                    Ok((_, Some(mailrs_sync::Replaced::Swapped(_)))) | Ok((_, None)) => {
                        // `rule_add` reports `Ok` even when the account
                        // left the settings out, so a withheld account's
                        // new rule only looks saved: ask instead.
                        let denied = old.is_none()
                            && crate::permission::withheld_permissions(this.withheld(account_id))
                                .contains(&crate::permission::Permission::Settings);
                        if denied {
                            if let Some(form) = form {
                                this.rule_form = Some(form);
                            }
                            this.ask_permission(
                                account_id,
                                crate::permission::Permission::Settings,
                                crate::permission::Occasion::Needed,
                                cx,
                            );
                        } else {
                            let said = match old.is_some() {
                                true => gettext("Rule saved"),
                                false => gettext("Rule added"),
                            };
                            this.rule_form = None;
                            this.toast = Some(said);
                            this.load_rules(account_id, cx);
                        }
                    }
                    Ok((_, Some(mailrs_sync::Replaced::BothRun { error, .. }))) => {
                        this.rule_form = None;
                        this.error = Some(
                            mailrs_domain::translate::with_reason(
                                &gettext(
                                    "Saved, but Gmail kept the old rule too, so both run now: {reason}",
                                ),
                                &error,
                                &[],
                            ),
                        );
                        this.load_rules(account_id, cx);
                    }
                    Err(err) => {
                        if let Some(form) = form {
                            this.rule_form = Some(form);
                        }
                        // A missing permission asks in GTK's words; only
                        // any other failure can be the foreign script.
                        // The form stays, for the retry after Grant Access.
                        if !ask_for_denied(this, account_id, &err, cx) {
                            match would_replace_rule(&err) {
                                Some(script) => {
                                    this.rule_takeover = Some((old, filter, script));
                                }
                                None => {
                                    this.error = Some(
                                        mailrs_domain::translate::with_reason(
                                            &gettext("Could not save the rule: {reason}"),
                                            &err,
                                            &[],
                                        ),
                                    );
                                }
                            }
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Takes the place of the script a refused save would replace, then
    /// writes it again.
    fn take_over_rules(&mut self, cx: &mut Context<Self>) {
        let Some((old, filter, _)) = self.rule_takeover.take() else {
            return;
        };
        let Some(account_id) = self.rules_page.as_ref().map(|page| page.account_id) else {
            return;
        };
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let taken = bridge.take_over_rules(account_id).await;
            let _ = this.update(cx, |this, cx| {
                match taken {
                    Ok(()) => this.write_rule(account_id, old, filter, None, cx),
                    Err(err) => {
                        this.error = Some(
                            mailrs_domain::translate::with_reason(
                                &gettext("Could not save the rule: {reason}"),
                                &err,
                                &[],
                            ),
                        );
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }


    /// Deletes one rule, then reads the list again.
    fn delete_rule(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(account_id) = self.rules_page.as_ref().map(|page| page.account_id) else {
            return;
        };
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let deleted = bridge.delete_rule(account_id, id).await;
            let _ = this.update(cx, |this, cx| {
                match deleted {
                    Ok(()) => this.load_rules(account_id, cx),
                    Err(err) => {
                        if !ask_for_denied(this, account_id, &err, cx) {
                            this.error = Some(err.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens Manage Folders on the account the reader shows, or the first
    /// account whose server keeps folders, as GTK opens it from that
    /// account's own menu.
    fn open_folders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use mailrs_domain::Provider;
        let showing = self.showing().and_then(|mailbox| mailbox.account());
        let picked = self
            .accounts
            .iter()
            .find(|account| Some(account.id) == showing && account.provider == Provider::Imap)
            .or_else(|| {
                self.accounts
                    .iter()
                    .find(|account| account.provider == Provider::Imap)
            });
        let Some(account) = picked else {
            return;
        };
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(gettext("Search folders"))
        });
        self.folders = Some(FoldersPage {
            account_id: account.id,
            folders: Vec::new(),
            expanded: std::collections::HashSet::new(),
            search,
            sends: crate::ui::manage_folders::Sends::default(),
            problem: None,
            loading: true,
        });
        self.load_folders(account.id, cx);
        cx.notify();
    }

    /// Shows another account's folders, keeping the search words.
    fn pick_folder_account(
        &mut self,
        account_id: mailrs_domain::AccountId,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = self.folders.as_mut() else {
            return;
        };
        if page.account_id == account_id {
            return;
        }
        page.account_id = account_id;
        page.folders.clear();
        page.expanded.clear();
        page.sends = crate::ui::manage_folders::Sends::default();
        page.problem = None;
        page.loading = true;
        self.load_folders(account_id, cx);
        cx.notify();
    }

    /// Reads the account's folder subscriptions into the dialog.
    fn load_folders(&mut self, account_id: mailrs_domain::AccountId, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let read = bridge.folder_subscriptions(account_id).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(page) = this.folders.as_mut() {
                    page.loading = false;
                    match read {
                        Ok(folders) => {
                            page.expanded =
                                crate::ui::manage_folders::opened_for(&folders);
                            page.folders = folders;
                            page.problem = None;
                        }
                        Err(err) => page.problem = Some(err.to_string()),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens or closes the folder at `path` in the tree.
    fn flip_folder(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(page) = self.folders.as_mut() else {
            return;
        };
        if !page.expanded.remove(&path) {
            page.expanded.insert(path);
        }
        cx.notify();
    }

    /// Ticks or unticks one folder, showing the change at once and sending
    /// one change per folder at a time, the way GTK's dialog does.
    fn set_folder_subscribed(&mut self, id: String, on: bool, cx: &mut Context<Self>) {
        let Some(page) = self.folders.as_mut() else {
            return;
        };
        crate::ui::manage_folders::set(&mut page.folders, &id, on);
        let now = page.sends.want(&id, on);
        cx.notify();
        if let Some(on) = now {
            self.send_subscription(id, on, cx);
        }
    }

    /// Sends one folder's change, then the change made while it was out,
    /// settling the box on what the server has.
    fn send_subscription(&mut self, id: String, on: bool, cx: &mut Context<Self>) {
        let Some(account_id) = self.folders.as_ref().map(|page| page.account_id) else {
            return;
        };
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let written = bridge
                .set_folder_subscribed(account_id, id.clone(), on)
                .await;
            let _ = this.update(cx, |this, cx| {
                let mut next = None;
                let mut trouble = None;
                if let Some(page) = this.folders.as_mut() {
                    let server = match written {
                        Ok(()) => on,
                        Err(err) => {
                            trouble = Some(fill(
                                &gettext("Could not change the subscription: {reason}"),
                                &[("reason", &err.to_string())],
                            ));
                            !on
                        }
                    };
                    next = page.sends.done(&id, server);
                    if next.is_none() {
                        crate::ui::manage_folders::set(&mut page.folders, &id, server);
                    }
                }
                if let Some(said) = trouble {
                    this.toast = Some(said);
                }
                if let Some(next) = next {
                    this.send_subscription(id.clone(), next, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads the writable calendars for the preview's picker, each
    /// account's own first.
    fn load_ics_targets(&mut self, cx: &mut Context<Self>) {
        let held: Vec<(mailrs_domain::AccountId, String)> = self
            .accounts
            .iter()
            .map(|account| (account.id, account.email.clone()))
            .collect();
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let mut targets = Vec::new();
            let several = held.len() > 1;
            for (account_id, email) in held {
                let listed = bridge.calendars(vec![account_id]).await.unwrap_or_default();
                targets.extend(crate::open_thread::targets_of(
                    account_id,
                    listed.into_iter().map(|(_, calendar)| calendar).collect(),
                    several.then_some(email.as_str()),
                ));
            }
            let _ = this.update(cx, |this, cx| {
                this.ics_targets = targets;
                this.ics_target = 0;
                cx.notify();
            });
        })
        .detach();
    }

    /// Adds the preview's events to the picked calendar, the way GTK's
    /// invitation card does, then reads the grids again.
    fn import_calendar_file(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.ics_targets.get(self.ics_target).cloned() else {
            self.error = Some(gettext("No account here has a calendar to add to"));
            return;
        };
        let events = std::mem::take(&mut self.ics_invitations);
        let bridge = Arc::clone(&self.bridge);
        let account_id = target.account_id;
        cx.spawn(async move |this, cx| {
            let added = bridge
                .import_invitations(target.account_id, target.calendar.clone(), events)
                .await;
            let _ = this.update(cx, |this, cx| {
                match added {
                    Ok(added) if added.spots.is_empty() => {
                        this.error = Some(gettext(
                            "Nothing in this file can be added, since its events have no id or start time",
                        ));
                    }
                    Ok(added) => {
                        let count = added.spots.len();
                        this.toast = Some(fill_plural(
                            "Added {count} event to {calendar}",
                            "Added {count} events to {calendar}",
                            count,
                            &[
                                ("count", &count.to_string()),
                                ("calendar", &added.calendar),
                            ],
                        ));
                        if added.skipped > 0 {
                            this.error = Some(gettext(
                                "Some events were left out, since they have no id or start time",
                            ));
                        }
                        this.ics_preview = None;
                        this.ics_file = None;
                        this.ics_invitations = Vec::new();
                        if this.calendar.is_some() {
                            this.load_calendar(cx);
                        }
                    }
                    Err(err) => {
                        if !ask_for_denied(this, account_id, &err, cx) {
                            this.error = Some(err.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Hands the chosen file to the desktop's calendar app, the way GTK's
    /// Add to Calendar does, keeping a copy where the invitation would be
    /// saved.
    fn add_calendar_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.ics_file.take() else {
            return;
        };
        self.ics_preview = None;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "invitation.ics".to_string());
        let dir = dirs::cache_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("penguin-mail")
            .join("invitations");
        let copied = std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::copy(&path, dir.join(&name)));
        match copied {
            Ok(_) => open_external(&dir.join(&name).to_string_lossy()),
            Err(err) => self.error = Some(fill(
                &gettext("Could not keep the calendar file: {reason}"),
                &[("reason", &err.to_string())],
            )),
        }
        cx.notify();
    }

    /// Reads an `.ics` file and shows the events it names. Nothing is
    /// written yet: adding them to a calendar follows.
    fn open_calendar_file(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let picked = rfd::AsyncFileDialog::new()
                .add_filter("iCalendar", &["ics", "ical", "ifb"])
                .pick_file()
                .await;
            let Some(file) = picked else {
                return;
            };
            let path = file.path().to_path_buf();
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let invitations = mailrs_domain::invitation::read_all(&text);
            let found = ics_rows(&invitations);
            let _ = this.update(cx, |this, cx| {
                this.ics_preview = Some(found);
                this.ics_invitations = invitations;
                this.ics_file = Some(path);
                this.ics_targets = Vec::new();
                this.ics_target = 0;
                this.load_ics_targets(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The sidebar in contacts mode: back to mail, nothing else yet.
    fn contacts_sidebar(&mut self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        div()
            .v_flex()
            .h_full()
            .w(px(self.sidebar_width))
            .p_2()
            .gap_1()
            .child(UiLabel::new(gettext("People")).id("contacts-sidebar-heading"))
            .child(
                Button::new("contacts-back-to-mail")
                    .ghost()
                    .compact()
                    .label(gettext("Mailboxes"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.contacts_view = None;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// The sidebar in calendar mode: each account's calendars, a colour
    /// dot each, and a tick that shows or hides one.
    fn calendar_sidebar(&mut self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        use gpui_kit::component::scroll::ScrollableElement as _;
        let mut pane = div()
            .v_flex()
            .h_full()
            .w(px(self.sidebar_width))
            .p_2()
            .gap_1()
            .overflow_y_scrollbar()
            .child(UiLabel::new(gettext("Calendars")).id("calendars-heading"));
        let mut heading: Option<mailrs_domain::AccountId> = None;
        for (position, (account_id, calendar)) in self.calendar_list.iter().enumerate() {
            if heading != Some(*account_id) {
                heading = Some(*account_id);
                let email = self
                    .accounts
                    .iter()
                    .find(|account| account.id == *account_id)
                    .map(|account| account.email.clone())
                    .unwrap_or_default();
                pane = pane.child(
                    div().mt_2().px_2().child(
                        UiLabel::new(email)
                            .id(format!("calendar-account-{position}"))
                            .text_size(rems(0.75))
                            .text_color(cx.theme().colors.muted_foreground),
                    ),
                );
            }
            let color = parse_hex_color(&calendar.color);
            let dot = div()
                .size(px(10.))
                .rounded_full()
                .bg(gpui_kit::rgb(color));
            let mut row = div().h_flex().items_center().gap_2().child(dot);
            let account = *account_id;
            let id = calendar.id.clone();
            let shown = calendar.shown;
            // A plain row like the mail sidebar's: the dot carries the
            // colour, and a hidden calendar's name goes quiet.
            let mut button = Button::new(format!("calendar-row-{position}"))
                .ghost()
                .compact()
                .label(match shown {
                    true => calendar.name.clone(),
                    false => format!("{} ({})", calendar.name, gettext("hidden")),
                });
            if !shown {
                button = button.text_color(cx.theme().colors.muted_foreground);
            }
            row = row.child(button.on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_calendar_shown(account, id.clone(), !shown, cx);
            })));
            pane = pane.child(row);
        }
        pane = pane.child(
            Button::new("calendar-file")
                .ghost()
                .compact()
                .label(gettext("Open Calendar File…"))
                .on_click(cx.listener(|this, _, _, cx| this.open_calendar_file(cx))),
        );
        pane.child(
            Button::new("calendar-back-to-mail")
                .ghost()
                .compact()
                .label(gettext("Mailboxes"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_calendar(cx);
                })),
        )
        .into_any_element()
    }

    /// Shows or hides one calendar: the store's flag first, then the
    /// grids read again over what it now says.
    fn toggle_calendar_shown(
        &mut self,
        account_id: mailrs_domain::AccountId,
        calendar: String,
        shown: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some((_, entry)) = self
            .calendar_list
            .iter_mut()
            .find(|(id, entry)| *id == account_id && entry.id == calendar)
        {
            entry.shown = shown;
        }
        let bridge = Arc::clone(&self.bridge);
        let name = calendar;
        cx.spawn(async move |this, cx| {
            let _ = bridge.set_calendar_shown(account_id, name, shown).await;
            let _ = this.update(cx, |this, cx| {
                this.load_calendar(cx);
            });
        })
        .detach();
        self.load_calendar(cx);
        cx.notify();
    }

    /// The page's month as a grid of six weeks, each day naming what it
    /// holds and, past three events, how many more.
    fn calendar_view(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let Some(page) = self.calendar.as_ref() else {
            return div().into_any_element();
        };
        // The calendar's colour, as GTK shows it beside each entry.
        let colour_of = |index: usize| -> u32 {
            page.occurrences
                .get(index)
                .and_then(|occurrence| {
                    self.calendar_list
                        .iter()
                        .find(|(account, entry)| {
                            *account == occurrence.account_id
                                && entry.id == occurrence.event.calendar
                        })
                        .map(|(_, entry)| parse_hex_color(&entry.color))
                })
                .unwrap_or(0x808080)
        };
        use chrono::Datelike as _;
        use gpui_kit::component::scroll::ScrollableElement as _;
        let (bold, dim, _) = page.range.title();
        let heading = format!("{bold} {dim}");
        let failure = self.error.clone();
        let mut header = div()
            .v_flex()
            .gap_1()
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .justify_between()
                    .child(UiLabel::new(heading).id("calendar-title"))
            .child(
                div()
                    .h_flex()
                    .gap_1()
                    .child(
                        Button::new("calendar-new-event")
                            .compact()
                            .label(gettext("New Event"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_new_event(window, cx);
                            })),
                    )
                    .child(
                        Button::new("calendar-month")
                            .ghost()
                            .compact()
                            .label(gettext("Month"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_calendar_kind(CalendarKind::Month, cx);
                            })),
                    )
                    .child(
                        Button::new("calendar-week")
                            .ghost()
                            .compact()
                            .label(gettext("Week"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_calendar_kind(CalendarKind::Week, cx);
                            })),
                    )
                    .child(
                        Button::new("calendar-day")
                            .ghost()
                            .compact()
                            .label(gettext("Day"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_calendar_kind(CalendarKind::Day, cx);
                            })),
                    )
                    .child(
                        Button::new("calendar-agenda")
                            .ghost()
                            .compact()
                            .label(gettext("Agenda"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_calendar_kind(CalendarKind::Agenda, cx);
                            })),
                    )
                    .child(
                        Button::new("calendar-previous")
                            .ghost()
                            .compact()
                            .label("‹")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.step_calendar(CalendarStep::Previous, cx);
                            })),
                    )
                    .child(
                        Button::new("calendar-today")
                            .ghost()
                            .compact()
                            .label(gettext("Today"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.step_calendar(CalendarStep::Today, cx);
                            })),
                    )
                    .child(
                        Button::new("calendar-next")
                            .ghost()
                            .compact()
                            .label("›")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.step_calendar(CalendarStep::Next, cx);
                            })),
                    ),
            ),
            );
        if let Some(message) = failure {
            header = header.child(UiLabel::new(message).id("calendar-error"));
        }
        let this_zone = chrono::Local;
        let today = chrono::Local::now().date_naive();
        // Each day's events, in the order the store sorted them.
        if matches!(page.kind, CalendarKind::Week | CalendarKind::Day) {
            use crate::ui::calendar::layout;
            use mailrs_domain::EpochMillis;
            const HOUR: f32 = 44.0;
            let days = page.range.days as usize;
            let midnight = |date: chrono::NaiveDate| {
                crate::ui::calendar::range::local_midnight(date, &this_zone)
            };
            let day_spans: Vec<(EpochMillis, EpochMillis)> = (0..days)
                .map(|at| {
                    let date = page.range.first + chrono::Days::new(at as u64);
                    let next = date.checked_add_days(chrono::Days::new(1)).unwrap_or(date);
                    (midnight(date), midnight(next))
                })
                .collect();
            let mut headings = div().h_flex().w_full().min_w_0();
            headings = headings.child(div().w(px(52.)));
            let today = chrono::Local::now().date_naive();
            for day in 0..days {
                let date = page.range.first + chrono::Days::new(day as u64);
                // Today's column is marked, as GTK's grids mark it.
                let mark = match date == today {
                    true => "● ",
                    false => "",
                };
                let heading = UiLabel::new(format!(
                    "{mark}{} {}",
                    date.format_localized("%a", mailrs_domain::translate::date_locale()),
                    date.day()
                ))
                .id(format!("time-day-{day}"));
                headings = headings.child(div().flex_1().min_w_0().child(heading));
            }
            // All-day entries ride above the hours, as GTK draws them.
            let mut all_day = div().h_flex().w_full().min_w_0();
            all_day = all_day.child(div().w(px(52.)));
            for (day, &(day_start, day_end)) in day_spans.iter().enumerate() {
                let mut column = div().v_flex().flex_1().min_w_0().gap_0p5();
                for (at, occurrence) in page.occurrences.iter().enumerate() {
                    if !occurrence.event.all_day {
                        continue;
                    }
                    if occurrence.start < day_end && occurrence.end > day_start {
                        column = column.child(
                            div()
                                .min_w_0()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .p_0p5()
                                .rounded(gpui_kit::px(3.))
                                .border_1()
                                .child(
                                    div().min_w_0().truncate().child(
                                        UiLabel::new(occurrence.event.title.clone())
                                            .id(format!("time-allday-{day}-{at}")),
                                    ),
                                ),
                        );
                    }
                }
                all_day = all_day.child(column);
            }
            let mut columns = div().h_flex().w_full().min_w_0().h(px(24.0 * HOUR));
            let mut gutter = div().v_flex().w(px(52.));
            for hour in 0..24 {
                gutter = gutter.child(
                    div()
                        .h(px(HOUR))
                        .child(UiLabel::new(format!("{hour:02}:00")).id(format!("time-hour-{hour}"))),
                );
            }
            columns = columns.child(gutter);
            for (day, span) in day_spans.iter().enumerate() {
                let date = page.range.first + chrono::Days::new(day as u64);
                let midnight_naive = date
                    .and_hms_opt(0, 0, 0)
                    .expect("midnight exists");
                let mut pieces = Vec::new();
                for (at, occurrence) in page.occurrences.iter().enumerate() {
                    if occurrence.event.all_day {
                        continue;
                    }
                    let clipped = layout::clip_to_days(
                        occurrence.start,
                        occurrence.end,
                        std::slice::from_ref(span),
                    );
                    if let Some((_, start, end)) = clipped.first() {
                        pieces.push((at, *start, *end));
                    }
                }
                let spans: Vec<(EpochMillis, EpochMillis)> =
                    pieces.iter().map(|(_, start, end)| (*start, *end)).collect();
                let (placed, _folded) = layout::lanes(&spans);
                let lanes = placed.iter().map(|p| p.lanes).max().unwrap_or(1).max(1);
                let mut lane_columns: Vec<gpui_kit::Div> = (0..lanes)
                    .map(|_| div().relative().flex_1().min_w_0().h(px(24.0 * HOUR)))
                    .collect();
                for position in &placed {
                    let Some(&(at, start, end)) = pieces.get(position.index) else {
                        continue;
                    };
                    let top = layout::wall_offset(start, midnight_naive, &this_zone) as f32 * HOUR;
                    let bottom = layout::wall_offset(end, midnight_naive, &this_zone) as f32 * HOUR;
                    let height = (bottom - top).max(18.0);
                    let Some(occurrence) = page.occurrences.get(at) else {
                        continue;
                    };
                    let card = div()
                        .absolute()
                        .left(px(1.))
                        .top(px(top))
                        .id(format!("time-hit-{day}-{at}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_calendar_event(at, cx);
                        }))
                        .w_full()
                        .h(px(height))
                        .min_w_0()
                        .overflow_hidden()
                        .p_0p5()
                        .rounded(gpui_kit::px(3.))
                        .border_1()
                        .child(
                            div()
                                .h_flex()
                                .items_center()
                                .gap_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .size(px(5.))
                                        .rounded_full()
                                        .bg(gpui_kit::rgb(colour_of(at))),
                                )
                                .child(
                                    div().flex_1().min_w_0().truncate().child(
                                        UiLabel::new(occurrence.event.title.clone())
                                            .id(format!("time-event-{day}-{at}")),
                                    ),
                                ),
                        );
                    if let Some(column) = lane_columns.get_mut(position.lane) {
                        *column = std::mem::replace(column, div()).child(card);
                    }
                }
                let mut day_column = div().h_flex().flex_1().min_w_0();
                for column in lane_columns {
                    day_column = day_column.child(column);
                }
                columns = columns.child(day_column);
            }
            return div()
                .v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .gap_2()
                .child(header)
                .child(headings)
                .child(all_day)
                .child(
                    div()
                        .v_flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .min_w_0()
                        .overflow_y_scrollbar()
                        .child(columns),
                )
                .into_any_element();
        }
        if page.kind == CalendarKind::Agenda {
            let mut list = div().v_flex().gap_1().w_full().min_w_0();
            let mut day: Option<chrono::NaiveDate> = None;
            for (at, occurrence) in page.occurrences.iter().enumerate() {
                let Some(start) = this_zone
                    .timestamp_millis_opt(occurrence.start)
                    .single()
                    .map(|at| at.date_naive())
                else {
                    continue;
                };
                if day != Some(start) {
                    day = Some(start);
                    list = list.child(
                        UiLabel::new(
                            start.format_localized("%A %-d %B", mailrs_domain::translate::date_locale())
                                .to_string(),
                        )
                        .id(format!("agenda-day-{at}")),
                    );
                }
                let span = crate::ui::calendar::words::agenda_span_words(occurrence, &this_zone);
                let mut row = div()
                    .v_flex()
                    .min_w_0()
                    .p_1()
                    .border_1()
                    .rounded(gpui_kit::px(4.))
                    .id(format!("agenda-hit-{at}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_calendar_event(at, cx);
                    }))
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_1()
                            .min_w_0()
                            .child(
                                div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(gpui_kit::rgb(colour_of(at))),
                            )
                            .child(
                                UiLabel::new(occurrence.event.title.clone())
                                    .id(format!("agenda-title-{at}")),
                            ),
                    )
                    .child(UiLabel::new(span).id(format!("agenda-span-{at}")));
                if !occurrence.event.place.is_empty() {
                    row = row.child(
                        UiLabel::new(occurrence.event.place.clone())
                            .id(format!("agenda-place-{at}")),
                    );
                }
                list = list.child(row);
            }
            if page.occurrences.is_empty() {
                list = list.child(UiLabel::new(gettext("Nothing on the calendar")).id("agenda-empty"));
            }
            return div()
                .v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .gap_2()
                .child(header)
                .child(
                    div()
                        .v_flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .min_w_0()
                        .overflow_y_scrollbar()
                        .child(list),
                )
                .into_any_element();
        }
        // Only the month draws this grid; a page that switched to another
        // view in the same frame waits for the next.
        if page.kind != CalendarKind::Month {
            return div().into_any_element();
        }
        let colors = cx.theme().colors;
        // Which days each occurrence shows on, the exclusive midnight end
        // counted the way the grid draws it.
        let rows = crate::gpui::month::days_of(
            page.range.first,
            page.range.days,
            &page.occurrences,
            &this_zone,
        );
        let label = |index: usize| {
            let Some(occurrence) = page.occurrences.get(index) else {
                return String::new();
            };
            match occurrence.event.all_day {
                true => occurrence.event.title.clone(),
                false => this_zone
                    .timestamp_millis_opt(occurrence.start)
                    .single()
                    .map(|at| {
                        format!(
                            "{} {}",
                            at.format("%H:%M"),
                            occurrence.event.title
                        )
                    })
                    .unwrap_or_else(|| occurrence.event.title.clone()),
            }
        };
        let mut weekdays = div().h_flex().gap_1().w_full().min_w_0().id("calendar-weekdays");
        for at in 0..7 {
            let day = page.range.first + chrono::Days::new(at);
            weekdays = weekdays.child(div().flex_1().child(
                UiLabel::new(
                    day.format_localized("%a", mailrs_domain::translate::date_locale())
                        .to_string(),
                )
                .id(format!("calendar-weekday-{at}")),
            ));
        }
        let mut grid = div()
            .grid()
            .grid_cols(7)
            .gap_1()
            .flex_1()
            .w_full()
            .min_w_0()
            .id("calendar-grid");
        let weeks = rows.len().div_ceil(7);
        for week in 0..weeks {
            for weekday in 0..7 {
                let at = week * 7 + weekday;
                if at >= rows.len() {
                    continue;
                }
                let date = page.range.first + chrono::Days::new(at as u64);
                let inside = date.month() == crate::gpui::month::grid_month(page.range.first);
                let mut cell = div()
                    .v_flex()
                    .min_w_0()
                    .h(px(108.))
                    .overflow_hidden()
                    .p_1()
                    .gap_0p5()
                    .border_1()
                    .border_color(cx.theme().colors.border)
                    .rounded(gpui_kit::px(4.));
                if date == today {
                    cell = cell.border_2();
                }
                let number = date.day().to_string();
                // A click on the day's number starts an event there, the
                // way GTK's day double-click does. Today wears the accent
                // in a circle, as libadwaita's calendar does, and days
                // outside the month go quiet.
                let mut number_label = UiLabel::new(number).id(format!("cal-number-label-{at}"));
                if date == today {
                    number_label = number_label.text_color(colors.accent_foreground);
                } else if !inside {
                    number_label = number_label.text_color(colors.muted_foreground);
                }
                let mut number_cell = div()
                    .id(format!("cal-number-{at}"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded_full()
                    .child(number_label);
                if date == today {
                    number_cell = number_cell.bg(colors.accent);
                }
                let mut column = div()
                    .v_flex()
                    .gap_0p5()
                    .child(number_cell.on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.open_event_form(None, Some(date), window, cx);
                        },
                    )));
                for (slot, index) in rows[at].iter().take(3).enumerate() {
                    let opened = *index;
                    // The calendar's colour, as GTK's month shows it.
                    let colour = colour_of(*index);
                    column = column.child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_1()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .id(format!("cal-hit-{at}-{slot}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_calendar_event(opened, cx);
                            }))
                            .child(
                                div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(gpui_kit::rgb(colour)),
                            )
                            .child(
                                div().flex_1().min_w_0().truncate().child(
                                    UiLabel::new(label(*index))
                                        .id(format!("cal-day-{at}-{slot}")),
                                ),
                            ),
                    );
                }
                if rows[at].len() > 3 {
                    column = column.child(
                        div()
                            .id(format!("cal-more-{at}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_calendar_day(date, cx);
                            }))
                            .child(UiLabel::new(format!("+{}", rows[at].len() - 3))),
                    );
                }
                grid = grid.child(cell.child(column));
            }
        }
        div()
            .v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .gap_2()
            .child(header)
            .child(weekdays)
            .child(
                div()
                    .v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .min_w_0()
                    .overflow_y_scrollbar()
                    .child(grid),
            )
            .into_any_element()
    }

    /// Reads the occurrences the shown calendars hold for the page's
    /// range, and puts them on screen when the answer still fits the range
    /// the person is looking at.
    fn load_calendar(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.calendar.as_ref() else {
            return;
        };
        let (from, to) = match page.kind {
            CalendarKind::Month | CalendarKind::Week | CalendarKind::Day => {
                page.range.span(&chrono::Local)
            }
            CalendarKind::Agenda => {
                let (first, last) =
                    crate::ui::calendar::range::agenda_window(chrono::Local::now().date_naive());
                (
                    crate::ui::calendar::range::local_midnight(first, &chrono::Local),
                    crate::ui::calendar::range::local_midnight(
                        last + chrono::Days::new(1),
                        &chrono::Local,
                    ),
                )
            }
        };
        let wanted = page.range;
        let accounts: Vec<mailrs_domain::AccountId> =
            self.accounts.iter().map(|account| account.id).collect();
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let listed = bridge.calendars(accounts.clone()).await;
            let found = bridge.calendar_occurrences(accounts, from, to).await;
            let _ = this.update(cx, |this, cx| {
                let Some(page) = this.calendar.as_mut() else {
                    return;
                };
                if page.range != wanted {
                    return;
                }
                page.occurrences = found.unwrap_or_default();
                if let Ok(listed) = listed {
                    this.calendar_list = listed;
                }
                let focus = page.focus.take();
                if let Some(key) = focus {
                    let index = page.occurrences.iter().position(|occurrence| {
                        occurrence.account_id == key.account_id
                            && occurrence.event.calendar == key.calendar
                            && occurrence.event.id == key.event
                            && occurrence.start == key.start
                    });
                    if let Some(index) = index {
                        this.open_calendar_event(index, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks for pictures and puts each in the body as a Markdown image
    /// over a `cid:`, with its bytes in the draft: what GTK's inline
    /// pictures go out as.
    fn insert_pictures(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let picked = rfd::AsyncFileDialog::new()
                .add_filter(gettext("Pictures"), &["png", "jpg", "jpeg", "gif", "webp"])
                .pick_files()
                .await;
            let Some(files) = picked else {
                return;
            };
            let mut found = Vec::new();
            for (at, handle) in files.into_iter().enumerate() {
                let path = handle.path().to_path_buf();
                let Ok(data) = std::fs::read(&path) else {
                    continue;
                };
                let filename = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| gettext("picture"));
                let cid = format!("pic-{}-{at}@penguin", mailrs_sync::now_millis());
                let alt = crate::ui::composer::pictures::alt_from_file_name(&filename);
                found.push((filename, data, mime_for(&path), cid, alt));
            }
            let _ = this.update(cx, |this, cx| {
                if let Some(compose) = this.compose.as_mut() {
                    let mut words = String::new();
                    for (filename, data, mime_type, cid, alt) in found {
                        compose.draft.attachments.push(crate::compose::OutgoingAttachment {
                            filename,
                            mime_type,
                            data: data.into(),
                            content_id: Some(cid.clone()),
                        });
                        words.push_str(&format!("![{alt}](cid:{cid})\n"));
                    }
                    compose.pending_insert = Some(words);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Drops a saved reply into the composer, its placeholders filled the
    /// way GTK fills them, and takes the template's subject when the
    /// message has none.
    fn fill_template(
        &mut self,
        template: mailrs_store::templates::Template,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(compose) = self.compose.as_ref() else {
            return;
        };
        let (Some(subject), Some(body)) = (compose.subject.clone(), compose.body.clone()) else {
            return;
        };
        let recipient = compose.to.clone().and_then(|field| {
            field
                .read(cx)
                .value()
                .split([',', ';'])
                .map(str::trim)
                .find(|email| email.contains('@'))
                .map(|email| mailrs_domain::Address {
                    name: None,
                    email: email.to_string(),
                })
        });
        let current = subject.read(cx).value().trim().to_string();
        let filling = crate::templates::Filling {
            recipient,
            subject: template.subject.clone(),
            date: crate::templates::today(chrono::Local::now()),
        };
        let text = crate::templates::expand(&template.markdown, &filling);
        let next_subject = match current.is_empty() && !template.subject.trim().is_empty() {
            true => template.subject.clone(),
            false => current,
        };
        subject.update(cx, |state, cx| {
            state.set_value(next_subject.clone(), window, cx);
        });
        body.update(cx, |state, cx| {
            state.set_value(text.clone(), window, cx);
        });
        if let Some(compose) = self.compose.as_mut() {
            compose.draft.markdown = text;
            compose.draft.subject = next_subject;
        }
        cx.notify();
    }

    /// Asks for files and adds them to the draft being written, as GTK's
    /// Attach button does. Their bytes ride in the draft through Send,
    /// Save Draft and the outbox.
    fn attach_files(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let picked = rfd::AsyncFileDialog::new().pick_files().await;
            let Some(files) = picked else {
                return;
            };
            let paths: Vec<std::path::PathBuf> = files
                .iter()
                .map(|handle| handle.path().to_path_buf())
                .collect();
            let read = read_picked_files(&paths);
            let _ = this.update(cx, |this, cx| {
                if let Some(compose) = this.compose.as_mut() {
                    add_attachments(&mut compose.draft, read);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Answers the missing-file question with Add Attachment, as GTK's
    /// composer does: the question closes, the picker opens, and the
    /// editor stays as it was to take the files.
    fn attach_after_missing_file(&mut self, cx: &mut Context<Self>) {
        self.pending_missing_file = None;
        self.attach_files(cx);
        cx.notify();
    }

    /// The draft the composer's fields hold, or nothing with the fields
    /// missing or the draft failing GTK's checks, which it says in the
    /// dialog.
    fn composed_draft(&mut self, cx: &mut Context<Self>) -> Option<crate::compose::Draft> {
        let compose = self.compose.as_ref()?;
        let (Some(to), Some(subject), Some(body)) =
            (compose.to.clone(), compose.subject.clone(), compose.body.clone())
        else {
            return None;
        };
        let mut draft = compose.draft.clone();
        draft.to = to
            .read(cx)
            .value()
            .split([',', ';'])
            .map(str::trim)
            .filter(|email| !email.is_empty())
            .map(|email| mailrs_domain::Address {
                name: None,
                email: email.to_string(),
            })
            .collect();
        if let Some(cc) = compose.cc.clone() {
            draft.cc = cc
                .read(cx)
                .value()
                .split([',', ';'])
                .map(str::trim)
                .filter(|email| !email.is_empty())
                .map(|email| mailrs_domain::Address {
                    name: None,
                    email: email.to_string(),
                })
                .collect();
        }
        if let Some(bcc) = compose.bcc.clone() {
            draft.bcc = bcc
                .read(cx)
                .value()
                .split([',', ';'])
                .map(str::trim)
                .filter(|email| !email.is_empty())
                .map(|email| mailrs_domain::Address {
                    name: None,
                    email: email.to_string(),
                })
                .collect();
        }
        draft.subject = subject.read(cx).value().trim().to_string();
        // The quote went into the body text, where the writer may have
        // changed it; it sends as written rather than folded.
        draft.markdown = body.read(cx).value().to_string();
        draft.quoted = None;
        // GTK's `collect`: what the menu says is what the message
        // carries, with Encrypt only while a standard can take it.
        compose.protection.write(&mut draft);
        if let Some(problem) = draft.problem() {
            if let Some(compose) = self.compose.as_mut() {
                compose.error = Some(problem);
            }
            cx.notify();
            return None;
        }
        Some(draft)
    }

    /// Saves the composer's draft to its account's Drafts folder and
    /// closes the dialog, the way GTK's Save Draft does.
    fn save_compose(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.composed_draft(cx) else {
            return;
        };
        let bridge = Arc::clone(&self.bridge);
        self.compose = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let saved = bridge.save_draft(draft).await;
            let _ = this.update(cx, |this, cx| match saved {
                Ok(_) => {
                    this.toast = Some(gettext("Draft saved"));
                    cx.notify();
                }
                Err(err) => {
                    this.error = Some(err.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn send_compose(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(draft) = self.composed_draft(cx) else {
            return self.compose.is_none();
        };
        if !self
            .compose
            .as_ref()
            .is_some_and(|compose| compose.secret)
        {
            return self.gate_compose(draft, None, cx);
        }
        // The writer means this message to go out encrypted, and GTK's
        // composer keeps Encrypt in step with what the engines hold: a
        // wish none of them can carry turns the switch off, so the gate
        // asks rather than letting the message go readable unheard. The
        // menu's answer may be a moment behind a key that just arrived,
        // so it is taken once more as the message goes.
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let encrypting = encrypting_for(&bridge, &draft).await;
            let note = match &encrypting {
                Ok(standard) => crate::protection::encrypting_with(*standard),
                Err(problem) => problem.clone(),
            };
            let _ = this.update(cx, move |this, cx| {
                // A composer closed while the engines answered leaves
                // nothing to send and nobody to ask.
                if this.compose.is_none() {
                    return;
                }
                let mut draft = draft;
                // GTK's Encrypt switch follows the engines: off when
                // they cannot carry the message, on when they can. It
                // stays off if the person says Cancel.
                let standard = encrypting.as_ref().ok().copied();
                draft.encrypt = standard.is_some();
                if let Some(standard) = standard {
                    draft.standard = standard;
                }
                if let Some(compose) = this.compose.as_mut() {
                    compose.draft.encrypt = draft.encrypt;
                    compose.protection.encrypt = draft.encrypt;
                    if let Some(standard) = standard {
                        compose.protection.encrypting_with = standard;
                    }
                }
                this.gate_compose(draft, Some(note), cx);
            });
        })
        .detach();
        false
    }

    /// Asks both engines what they hold for the composer's recipients and
    /// lets Encrypt follow, as GTK's composer does as they change. It
    /// waits for the typing to settle and skips a list already asked
    /// about, since the keyring is read once per change rather than once
    /// per letter.
    fn check_compose_keys(&mut self, cx: &mut Context<Self>) {
        if !self.bridge.has_gpg() && !self.bridge.has_gpgsm() {
            return;
        }
        let Some(asked) = self.compose.as_ref().map(|compose| compose.asked(cx)) else {
            return;
        };
        let Some(compose) = self.compose.as_mut() else {
            return;
        };
        if compose.asked_keys.as_ref() == Some(&asked) {
            return;
        }
        compose.key_check = compose.key_check.wrapping_add(1);
        let generation = compose.key_check;
        compose.asked_keys = Some(asked.clone());
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(KEY_PAUSE).await;
            // The recipients may have moved on while the typing settled.
            let waiting = this
                .update(cx, |this, _| {
                    this.compose
                        .as_ref()
                        .is_some_and(|compose| compose.key_check == generation)
                })
                .unwrap_or(false);
            if !waiting {
                return;
            }
            let held = crate::protection::held(bridge.core(), &asked.addresses).await;
            let _ = this.update(cx, |this, cx| {
                let Some(compose) = this.compose.as_mut() else {
                    return;
                };
                // The recipients moved on while the engines answered, or a
                // newer composer took this one's place.
                if compose.key_check != generation
                    || compose.asked_keys.as_ref() != Some(&asked)
                {
                    return;
                }
                compose.protection.show_keys(&held, asked.blind);
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks the engines which standard signs a message from the
    /// composer's sender, as GTK's `check_own` does. The sender decides
    /// it, so this is asked when the composer opens.
    fn check_compose_signer(&mut self, cx: &mut Context<Self>) {
        if !self.bridge.has_gpg() && !self.bridge.has_gpgsm() {
            return;
        }
        let Some(from) = self
            .compose
            .as_ref()
            .map(|compose| compose.draft.from.email.clone())
        else {
            return;
        };
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let standard = crate::protection::signing_for(bridge.core(), &from).await;
            let _ = this.update(cx, |this, _| {
                if let Some(compose) = this.compose.as_mut()
                    && compose.draft.from.email == from
                {
                    compose.protection.signing_with = standard;
                }
            });
        })
        .detach();
    }

    /// Walks `draft` through GTK's gate, asking what it wants asked, with
    /// `note` the sentence the engines gave for a message that cannot go
    /// out encrypted. The draft that comes back from a question is the
    /// one that goes.
    fn gate_compose(
        &mut self,
        draft: crate::compose::Draft,
        note: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let secret = self
            .compose
            .as_ref()
            .is_some_and(|compose| compose.secret);
        let now = mailrs_sync::now_millis();
        match after_gate(
            crate::compose::gate(
                &draft,
                crate::compose::SendWhen::Now,
                now,
                crate::compose::Asking {
                    secret,
                    attachments: true,
                },
            ),
            draft,
        ) {
            AfterGate::Send(draft) => {
                self.deliver_compose(draft, cx);
                true
            }
            AfterGate::AskReadable(draft) => {
                // A message the writer meant to encrypt that cannot be:
                // ask, as GTK does, and keep the composer open behind the
                // answer.
                self.pending_readable = Some((draft, note.unwrap_or_default()));
                cx.notify();
                false
            }
            AfterGate::Refused(problem) => {
                if let Some(compose) = self.compose.as_mut() {
                    compose.error = Some(problem);
                }
                cx.notify();
                false
            }
            AfterGate::AskNoFile(draft, sentence) => {
                self.pending_missing_file = Some((draft, sentence));
                cx.notify();
                false
            }
        }
    }

    /// Answers the Send Readable question with Send Readable: the wish to
    /// encrypt is gone, as GTK clears Encrypt, and the draft is gated
    /// again so a file question can still follow.
    fn send_readable(&mut self, draft: crate::compose::Draft, cx: &mut Context<Self>) {
        self.pending_readable = None;
        if let Some(compose) = self.compose.as_mut() {
            compose.secret = false;
            compose.draft.encrypt = false;
            compose.protection.encrypt = false;
        }
        self.gate_compose(draft, None, cx);
    }

    /// Sends the draft that passed the gate, or holds it for the Undo
    /// Send delay first, the way GTK does: nothing reaches the outbox
    /// until the delay runs out, and Undo opens the composer again with
    /// the draft as written.
    fn deliver_compose(&mut self, draft: crate::compose::Draft, cx: &mut Context<Self>) {
        let title = self.compose.take().map(|compose| compose.title).unwrap_or_default();
        let delay = self.bridge.settings().undo_send.seconds() as u64;
        if delay == 0 {
            self.send_now(draft, title, cx);
            return;
        }
        self.send_serial += 1;
        let serial = self.send_serial;
        let at = mailrs_sync::now_millis() + (delay as i64) * 1_000;
        self.pending_send = Some((draft, title, at));
        cx.notify();
        self.tick_pending_send(serial, cx);
    }

    /// Redraws the countdown once a second until the delay is up, then
    /// sends; a newer send or an undo ends the loop.
    fn tick_pending_send(&self, serial: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(1))
                .await;
            let keep = this
                .update(cx, |this, cx| {
                    if this.send_serial != serial {
                        return false;
                    }
                    let Some((draft, title, at)) = this.pending_send.take() else {
                        return false;
                    };
                    if at <= mailrs_sync::now_millis() {
                        this.send_now(draft, title, cx);
                        return false;
                    }
                    this.pending_send = Some((draft, title, at));
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !keep {
                break;
            }
        })
        .detach();
    }

    /// Calls a waiting send back: the composer opens again with the draft
    /// as written, as GTK's Undo Send does.
    fn undo_send(&mut self, cx: &mut Context<Self>) {
        self.send_serial += 1;
        if let Some((draft, title, _)) = self.pending_send.take() {
            self.open_draft(draft, title, cx);
        }
        cx.notify();
    }

    /// Sends the draft now, with GTK's words for each outcome.
    fn send_now(
        &mut self,
        draft: crate::compose::Draft,
        title: String,
        cx: &mut Context<Self>,
    ) {
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let kept = draft.clone();
            let outcome = bridge.send_draft(draft).await;
            // A waiting message usually goes out on the next try; the
            // dialog only says it waits once it still does.
            let outcome = match outcome {
                Ok(SendOutcome::Waiting(row)) => {
                    match bridge
                        .wait_for_sent(row, 5, std::time::Duration::from_secs(1))
                        .await
                    {
                        Ok(true) => Ok(SendOutcome::Sent),
                        Ok(false) => Ok(SendOutcome::Waiting(row)),
                        Err(err) => Err(err),
                    }
                }
                outcome => outcome,
            };
            let asked: Vec<mailrs_domain::Address> = kept
                .to
                .iter()
                .chain(kept.cc.iter())
                .chain(kept.bcc.iter())
                .cloned()
                .collect();
            let account_id = kept.account_id;
            let _ = this.update(cx, |this, cx| match outcome {
                Ok(SendOutcome::Sent) => {
                    this.toast = Some(gettext("Message sent"));
                    this.offer_to_save(account_id, asked, cx);
                    cx.notify();
                }
                Ok(SendOutcome::Waiting(_)) => {
                    this.toast = Some(gettext(
                        "Waiting in the Outbox. It goes out as soon as it can.",
                    ));
                    cx.notify();
                }
                Err(err) => {
                    let settings = this.bridge.settings();
                    let has_engine = this.bridge.has_gpg() || this.bridge.has_gpgsm();
                    this.compose = Some(Compose::opening(kept, title, has_engine, &settings));
                    if let Some(compose) = this.compose.as_mut() {
                        compose.error = Some(err.to_string());
                    }
                    this.check_compose_keys(cx);
                    this.check_compose_signer(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Puts up GTK's Grant Access question for a permission the account
    /// left out, the way the window asks before touching the provider
    /// again. Offers count once a run, the way GTK's run-long rule does;
    /// a question the person said Not Now to stays answered this run.
    fn ask_permission(
        &mut self,
        account_id: AccountId,
        permission: crate::permission::Permission,
        occasion: crate::permission::Occasion,
        cx: &mut Context<Self>,
    ) {
        use crate::permission::Occasion;
        if occasion == Occasion::Offer
            && !self.asked_permissions.insert((account_id, permission))
        {
            return;
        }
        let Some(account) = self.accounts.iter().find(|a| a.id == account_id) else {
            return;
        };
        self.permission_ask = Some(PermissionAsk {
            email: account.email.clone(),
            provider: account.provider,
            permission,
            occasion,
        });
        cx.notify();
    }

    /// What `account_id`'s own consent left out: the same grants the
    /// window reads for its banner and its Grant Access rows. A
    /// `Permitted::NeedsPermission` answer names one of these, so the
    /// shell can tell a missing permission from any other failure
    /// without the bridge changing shape.
    fn withheld(&self, account_id: AccountId) -> mailrs_sync::Withheld {
        self.bridge
            .core()
            .account(account_id)
            .map(|sync| crate::offered::withheld_for(Some(sync.services())))
            .unwrap_or(mailrs_sync::Withheld::NONE)
    }

    /// Runs the provider's consent in the browser again for the account
    /// the Grant Access question names, the way the window's answer does:
    /// the consent page opens in the browser and the wait takes its
    /// answer. An IMAP, POP3 or JMAP account has no consent to run, so
    /// its question only ever says Not Now.
    fn grant_access(&mut self, cx: &mut Context<Self>) {
        use mailrs_sync::sign_in::Browser;
        let Some(ask) = self.permission_ask.take() else {
            return;
        };
        cx.notify();
        let Some(browser) = Browser::of(ask.provider) else {
            return;
        };
        let wanted = mailrs_sync::sign_in::Wanted::Only(ask.email);
        let (cancel, canceled) = async_channel::bounded::<()>(1);
        self.permission_grant_cancel = Some(cancel);
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let signed = bridge.sign_in_browser(browser, wanted, canceled).await;
            let _ = this.update(cx, |this, cx| {
                this.permission_grant_cancel = None;
                match signed {
                    Ok(_) => this.reload_all(cx),
                    Err(err) => this.error = Some(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the delete question for `target`: one message, erased for
    /// good once the person says so. Nothing reverses this, so the dialog
    /// carries GTK's question and the toast offers no Undo.
    fn ask_erase(&mut self, target: mailrs_domain::Target, cx: &mut Context<Self>) {
        self.pending_erase = Some(target);
        cx.notify();
    }

    /// Erases the message the delete question is asking about.
    fn erase_pending(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.pending_erase.take() else {
            return;
        };
        let account_id = target.account_id;
        let threading = self.bridge.settings().threading;
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |this, cx| {
            let outcome = bridge.erase(&[target]).await;
            let _ = this.update(cx, |this, cx| {
                match outcome {
                    Ok(Some(outcome)) => {
                        if let Some(error) = outcome.first_error() {
                            this.toast = Some(error.to_string());
                        } else {
                            this.toast = Some(crate::ui::window::deleted_forever_message(
                                outcome.done.len(),
                                threading,
                            ));
                            this.request_listing(cx);
                        }
                        cx.notify();
                    }
                    Ok(None) => {
                        // Gmail wants the delete permission first: GTK
                        // asks for it, so the shell asks here instead of
                        // toasting. Not Now puts the question away.
                        this.ask_permission(
                            account_id,
                            crate::permission::Permission::Delete,
                            crate::permission::Occasion::Needed,
                            cx,
                        );
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Saves a column's dragged or keyed width, in the background: the
    /// settings file is read and written off the drawing thread.
    fn save_column_width(
        &self,
        column: crate::settings::MailColumn,
        width: f32,
        cx: &mut Context<Self>,
    ) {
        let bridge = Arc::clone(&self.bridge);
        cx.spawn(async move |_, _| {
            let _ = bridge.set_column_width(column, width);
        })
        .detach();
    }

    /// The ⋯ menu for the message at `index`: GTK's groups and heading,
    /// filtered to what the shell carries out. `None` for queued mail and
    /// once the thread has moved on, where GTK shows no menu either.
    fn message_menu(&self, index: usize) -> Option<(String, MessageEntries)> {
        let body = self.bodies.get(index)?;
        let (account_id, thread_id) = self.open.clone()?;
        let mailbox = self.showing()?.clone();
        if matches!(mailbox, Mailbox::Outbox | Mailbox::Scheduled) {
            return None;
        }
        let message = message_menu::Message {
            id: body.id.clone(),
            unread: body.unread,
            flagged: body.flagged,
            answerable: !body.draft,
            sender: body.sender.clone(),
            from: Some(body.from.clone()).filter(|shown| !shown.trim().is_empty()),
            alone: self.bodies.len() == 1,
            loose: false,
        };
        let offers = self.bridge.offers(account_id);
        let target = mailrs_domain::Target {
            account_id,
            thread_id,
            message_id: Some(body.id.clone()),
        };
        let entries: MessageEntries = message_menu::groups(&message, &mailbox, offers)
            .into_iter()
            .map(|group| {
                group
                    .into_iter()
                    .filter(|item| supported(*item))
                    .filter_map(|item| {
                        if item == Item::DeleteForever {
                            return Some((item, MessageOp::Erase {
                                target: target.clone(),
                            }));
                        }
                        if item == Item::FlagColor {
                            return Some((item, MessageOp::FlagColor {
                                target: target.clone(),
                            }));
                        }
                        if item == Item::Export {
                            return Some((item, MessageOp::Export {
                                target: target.clone(),
                                name: mailrs_sync::export::file_name(&body.subject, body.at, "eml"),
                            }));
                        }
                        if matches!(item, Item::Label | Item::MoveToFolder | Item::Tags) {
                            let (rows, applied) = match item {
                                Item::Tags => (self.tag_rows.clone(), self.applied_tags.clone()),
                                _ => (self.label_rows.clone(), self.applied_labels.clone()),
                            };
                            return Some((item, MessageOp::File {
                                target: target.clone(),
                                rows,
                                applied,
                            }));
                        }
                        if matches!(item, Item::Reply | Item::ReplyAll | Item::Forward) {
                            let kind = match item {
                                Item::Reply => crate::compose::ReplyKind::Reply,
                                Item::ReplyAll => crate::compose::ReplyKind::ReplyAll,
                                _ => crate::compose::ReplyKind::Forward,
                            };
                            return Some((item, MessageOp::Compose {
                                target: target.clone(),
                                kind,
                            }));
                        }
                        let action = match item {
                            Item::Archive => MailAction::Triage(TriageAction::Archive),
                            Item::Trash => MailAction::Triage(TriageAction::Trash),
                            Item::MarkRead => MailAction::Triage(TriageAction::MarkRead),
                            Item::MarkUnread => MailAction::Triage(TriageAction::MarkUnread),
                            Item::Flag => MailAction::Triage(TriageAction::Star),
                            Item::Unflag => MailAction::Triage(TriageAction::Unstar),
                            Item::CopyAddress => {
                                let address = body.sender.clone()?;
                                return Some((item, MessageOp::Copy {
                                    toast: fill(
                                        &gettext("Copied {address}"),
                                        &[("address", &address)],
                                    ),
                                    text: address,
                                }));
                            }
                            Item::CopyMailId => {
                                let id = MailId::new(account_id, &body.id).to_string();
                                return Some((item, MessageOp::Copy {
                                    toast: fill(&gettext("Copied {id}"), &[("id", &id)]),
                                    text: id,
                                }));
                            }
                            _ => return None,
                        };
                        Some((item, MessageOp::Act {
                            target: target.clone(),
                            action,
                        }))
                    })
                    .collect()
            })
            .filter(|group: &Vec<_>| !group.is_empty())
            .collect();
        Some((message_menu::heading(&message), entries))
    }

    /// Hands the rows, the selection and the more flag to the virtual
    /// list. Called after every change that moves rows, so the list and
    /// the shell never disagree. Before the first window frame there is
    /// no list yet; `render` builds it from what it finds.
    fn refresh_list(&mut self, cx: &mut Context<Self>) {
        let Some(list) = self.list.clone() else {
            return;
        };
        let rows = Arc::new(self.rows.clone());
        let selected = Arc::new(self.selected.clone());
        let more = self.more;
        let vips = self.vip_addresses();
        list.update(cx, |state, cx| {
            let delegate = state.delegate_mut();
            delegate.rows = rows;
            delegate.selected = selected;
            delegate.more = more;
            delegate.vips = vips;
            cx.notify();
        });
    }

    /// The addresses marked VIP, lowercase, as GTK's rows match them.
    fn vip_addresses(&self) -> Arc<std::collections::BTreeSet<String>> {
        Arc::new(self.bridge.settings().vips.keys().cloned().collect())
    }

    /// Whether the unread filter or another row filter is on, the state
    /// the filter chips show.
    fn filters(&self) -> ListFilter {
        self.filter
    }

    /// The categories the bar can show for the mailbox on screen: Gmail's
    /// four, or Focused and Other over a Microsoft inbox. Empty when no
    /// bar shows, so the bar stays hidden.
    fn category_choices(&self) -> Vec<Category> {
        let Some(mailbox) = self.showing() else {
            return Vec::new();
        };
        let ids: Vec<AccountId> = self.accounts.iter().map(|a| a.id).collect();
        let on = self.bridge.settings().inbox_categories;
        match crate::offered::inbox_bar(on, mailbox, &ids, |id| self.bridge.offers(id)) {
            Some(crate::offered::InboxBar::Categories) => Category::ALL
                .into_iter()
                .filter(|c| *c != Category::All)
                .collect(),
            Some(crate::offered::InboxBar::Focus) => Category::FOCUS.to_vec(),
            None => Vec::new(),
        }
    }

    /// Picks the inbox slice on screen and lists it from the first page.
    fn choose_category(&mut self, category: Category, cx: &mut Context<Self>) {
        if self.category == category {
            return;
        }
        self.category = category;
        self.request_listing(cx);
    }

    /// Flips one row filter chip and lists from the first page.
    fn toggle_unread(&mut self, on: bool, cx: &mut Context<Self>) {
        self.filter.unread = on;
        self.request_listing(cx);
    }

    /// Flips one row filter chip and lists from the first page.
    fn toggle_flagged(&mut self, on: bool, cx: &mut Context<Self>) {
        self.filter.flagged = on;
        self.request_listing(cx);
    }

    /// Flips one row filter chip and lists from the first page.
    fn toggle_attachments(&mut self, on: bool, cx: &mut Context<Self>) {
        self.filter.attachments = on;
        self.request_listing(cx);
    }
}

#[cfg(not(target_os = "macos"))]
/// The link preview bubble for the reader spike.
struct LinkTip(SharedString);

/// Where the last frame painted the selected row: its index and bounds,
/// shared between the list delegate and the shell's row menu.
type PaintedRow = Rc<RefCell<Option<(usize, Bounds<Pixels>)>>>;

/// The rows the virtual list draws, and the two things it reports back to
/// the shell: a click selects, and scrolling to the end asks for the next
/// page. The shell owns the rows and the selection; this only shows them.
struct ThreadRows {
    rows: Arc<Vec<ThreadSummary>>,
    selected: Arc<std::collections::BTreeSet<(AccountId, String)>>,
    more: bool,
    /// Whether rows carry their account's colour: GTK does that in a
    /// mailbox that spans accounts, and nowhere else.
    show_accounts: bool,
    /// The addresses marked VIP, lowercase, as GTK matches its row stars.
    vips: Arc<std::collections::BTreeSet<String>>,
    /// Where the last frame painted the selected row: its index and its
    /// bounds, for the keyboard's row menu to point at the row it acts
    /// on.
    selected_row: PaintedRow,
    shell: WeakEntity<MailShell>,
}

impl ListDelegate for ThreadRows {
    type Item = ListItem;

    fn items_count(&self, _section: usize, _cx: &App) -> usize {
        self.rows.len()
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<Self::Item> {
        let row = self.rows.get(ix.row)?.clone();
        let selected = self.selected.contains(&(row.account_id, row.id.clone()));
        let colors = cx.theme().colors;
        // GTK's row marks before the sender, each with the words GTK puts
        // in the mark's tooltip: the unread dot, the VIP star, the files
        // a message carries, the mute and the flag.
        let mut marks = div().h_flex().items_center().gap_1();
        if row.unread {
            marks = marks.child(row_mark(format!("thread-unread-{}", ix.row), "●", None, None));
        }
        if self
            .vips
            .contains(&crate::ui::thread_row::person(&row).1.to_lowercase())
        {
            marks = marks.child(row_mark(
                format!("thread-vip-{}", ix.row),
                "★",
                Some(0xe5a50a),
                Some(gettext("VIP")),
            ));
        }
        if row.has_attachments {
            marks = marks.child(row_mark(format!("thread-clip-{}", ix.row), "📎", None, None));
        }
        if row.muted {
            marks = marks.child(row_mark(
                format!("thread-muted-{}", ix.row),
                "🔇",
                None,
                Some(gettext("Muted")),
            ));
        }
        if row.starred {
            marks = marks.child(row_mark(
                format!("thread-flag-{}", ix.row),
                "★",
                Some(flag_rgb(row.flag_color.unwrap_or(FlagColor::Red))),
                None,
            ));
        }
        let time = crate::format::relative_date(row.last_message_at, chrono::Local::now());
        let mut subject = UiLabel::new(row.subject.clone())
            .id(format!("thread-subject-{}", ix.row))
            .truncate();
        // GTK bolds the sender and the subject of mail not yet read, and
        // leaves both plain once it is.
        let mut sender_label = UiLabel::new(row.from.clone())
            .id(format!("thread-from-{}", ix.row))
            .min_w_0();
        if row.unread {
            subject = subject.font_weight(gpui::FontWeight::SEMIBOLD);
            sender_label = sender_label.font_weight(gpui::FontWeight::SEMIBOLD);
        }
        // A Send Later row's own line gives the hour, so the date steps
        // aside; a row the server holds says so in the date's place.
        let mut when = div().h_flex().items_center().gap_1();
        if !row.scheduled {
            when = when.child(
                UiLabel::new(time)
                    .id(format!("thread-time-{}", ix.row))
                    .text_size(rems(0.8))
                    .text_color(colors.muted_foreground),
            );
        }
        if row.held {
            when = when.child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_full()
                    .bg(colors.accent)
                    .child(
                        UiLabel::new(gettext("On the server"))
                            .id(format!("thread-held-{}", ix.row))
                            .text_size(rems(0.72))
                            .text_color(colors.accent_foreground),
                    ),
            );
        }
        // The invitation mark and the count sit at the subject's end, as
        // GTK puts them.
        let mut subject_line = div()
            .h_flex()
            .items_center()
            .w_full()
            .gap_1()
            .child(div().flex_1().min_w_0().child(subject));
        if row.invitation {
            subject_line = subject_line.child(row_mark(
                format!("thread-invite-{}", ix.row),
                "📅",
                None,
                Some(gettext("Invitation")),
            ));
        }
        if row.message_count > 1 {
            subject_line = subject_line.child(
                div()
                    .px_1()
                    .rounded_full()
                    .bg(colors.muted)
                    .child(
                        UiLabel::new(row.message_count.to_string())
                            .id(format!("thread-count-{}", ix.row))
                            .text_size(rems(0.7))
                            .text_color(colors.muted_foreground),
                    ),
            );
        }
        let snippet = UiLabel::new(row.snippet.clone())
            .id(format!("thread-snippet-{}", ix.row))
            .truncate()
            .text_color(colors.muted_foreground);
        // What the row says out loud, in GTK's own words: the invitation
        // and the server's hold included.
        let spoken_snippet = match row.held {
            true => {
                let lines = crate::ui::thread_row::one_line(&row.snippet);
                fill(&gettext("On the server, {lines}"), &[("lines", &lines)])
            }
            false => row.snippet.clone(),
        };
        let label = crate::ui::thread_row::spoken(
            row.unread,
            row.invitation,
            &row.from,
            &row.subject,
            &spoken_snippet,
        );
        let body = div()
            .v_flex()
            .flex_1()
            .min_w_0()
            .gap_0p5()
            .child(
                div()
                    .h_flex()
                    .w_full()
                    .gap_2()
                    .justify_between()
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_1()
                            .flex_1()
                            .min_w_0()
                            .child(marks)
                            .child(sender_label),
                    )
                    .child(when),
            )
            .child(subject_line)
            .child(snippet);
        let mut line = div()
            .id(format!("thread-row-{}", ix.row))
            .h_flex()
            .items_stretch()
            .gap_2()
            .w_full()
            .px_2()
            .py_1p5();
        if self.show_accounts {
            // GTK paints a thin bar in the account's colour when the
            // mailbox spans accounts.
            let index = crate::format::account_color_index(row.account_id);
            let color = crate::format::PALETTE[index.min(crate::format::PALETTE.len() - 1)];
            line = line.child(
                div()
                    .w(px(3.))
                    .rounded_full()
                    .bg(gpui_kit::rgb(parse_hex_color(color))),
            );
        }
        line = line.child(body);
        if selected {
            line = line.bg(colors.list_active);
        }
        let line = line;
        let index = ix.row;
        let shell = self.shell.clone();
        // A double click opens the row in a window of its own, as GTK's
        // row does; the click that comes with it still selects.
        let opening = self.shell.clone();
        let line = line.on_mouse_down(
            gpui_kit::MouseButton::Left,
            move |event: &gpui_kit::MouseDownEvent, _, cx| {
                if event.click_count < 2 {
                    return;
                }
                let _ = opening.update(cx, |shell, cx| {
                    shell.select_thread(index, true, cx);
                    shell.open_detached_window(cx);
                });
            },
        );
        let line = line.on_click(move |event: &ClickEvent, _, cx: &mut App| {
            let modifiers = event.modifiers();
            let replace = !modifiers.secondary(cx) && !modifiers.shift;
            let _ = shell.update(cx, |shell, cx| {
                shell.narrow_reader = true;
                shell.select_thread(index, replace, cx);
            });
        });
        // Dragging takes the picked rows, as GTK's DragSource carries the
        // selection: the row under the pointer alone when it is not one of
        // them. GPUI starts the drag only after the pointer moves past its
        // threshold, so a click still selects.
        let targets: Vec<mailrs_domain::Target> = if selected {
            self.rows
                .iter()
                .filter(|row| self.selected.contains(&(row.account_id, row.id.clone())))
                .map(mailrs_domain::Target::from_row)
                .collect()
        } else {
            vec![mailrs_domain::Target::from_row(&row)]
        };
        let line = line.on_drag(DragMail { targets }, |mail: &DragMail, _, _, cx| {
            cx.new(|_| DragBadge { count: mail.count() })
        });
        // The row's painted bounds, for the keys' row menu to point at
        // the row it acts on. Only the selected row pays for it.
        let line = if selected {
            let bounds = self.selected_row.clone();
            div()
                .on_children_prepainted(move |children, _, _| {
                    if let Some(child) = children.first() {
                        *bounds.borrow_mut() = Some((index, *child));
                    }
                })
                .child(line)
        } else {
            div().child(line)
        };
        Some(
            ListItem::new(format!("thread-row-{}", ix.row))
                .accessibility_label(label)
                .child(line),
        )
    }

    /// The shell owns the selection, so the list's own index stays unset.
    fn set_selected_index(
        &mut self,
        _ix: Option<IndexPath>,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) {
    }

    fn has_more(&self, _cx: &App) -> bool {
        self.more
    }

    /// Runs after the list finishes its own update, so the page load can
    /// refresh the very list it was asked from.
    fn load_more(&mut self, window: &mut Window, cx: &mut Context<ListState<Self>>) {
        let shell = self.shell.clone();
        cx.defer_in(window, move |_state, _window, cx| {
            let _ = shell.update(cx, |shell, cx| shell.load_next_page(cx));
        });
    }
}

/// One of GTK's row marks: a glyph drawn small beside the sender, in the
/// colour GTK paints it, with the words GTK gives its tooltip.
fn row_mark(
    id: String,
    glyph: &'static str,
    color: Option<u32>,
    tip: Option<String>,
) -> impl IntoElement {
    let mut mark = div().id(id).child(UiLabel::new(glyph).text_size(rems(0.75)));
    if let Some(color) = color {
        mark = mark.text_color(gpui_kit::rgb(color));
    }
    if let Some(tip) = tip {
        mark = mark.tooltip(move |_, cx| {
            cx.new(|_| gpui_kit::component::tooltip::Tooltip::new(tip.clone()))
                .into()
        });
    }
    mark
}

/// A deliberate overscroll at the top of the list runs Check for Mail,
/// the way the GTK pull does: 140 logical pixels over at least 350
/// milliseconds, all of it at the top, in one downward gesture. Reversing
/// or leaving the top resets both.
#[derive(Default)]
struct Pull {
    distance: f64,
    since: Option<std::time::Instant>,
    fired: bool,
}

impl Pull {
    /// Folds one wheel event into the gesture. `at_top` says the list
    /// sits at its first row; `(dx, dy)` is the event's delta in pixels,
    /// positive down the way AppKit reports. True once, when the pull is
    /// long and slow enough to check for mail.
    fn scroll(&mut self, at_top: bool, dx: f64, dy: f64, now: std::time::Instant) -> bool {
        if self.fired {
            return false;
        }
        // Only a downward overscroll at the top extends the gesture; a
        // sideways flick, a reversal, or leaving the top starts over.
        if !at_top || !dx.is_finite() || !dy.is_finite() || dy <= 0.0 || dx.abs() > dy.abs() {
            *self = Pull::default();
            return false;
        }
        let since = *self.since.get_or_insert(now);
        self.distance = (self.distance + dy).min(140.0);
        self.fired =
            self.distance >= 140.0 && now.duration_since(since) >= Duration::from_millis(350);
        self.fired
    }

    /// How much of the pull is done, for the progress line under the
    /// header. Nothing shows at rest.
    fn fraction(&self) -> f32 {
        (self.distance / 140.0).clamp(0.0, 1.0) as f32
    }

    fn reset(&mut self) {
        *self = Pull::default();
    }
}
/// The question before erasing `targets`, in GTK's words: one message or
/// many, through one provider or several, naming the accounts whose
/// servers cannot erase and stay in the Trash.
struct EraseQuestion {
    heading: String,
    body: String,
    verb: String,
}

fn erase_question(
    targets: &[mailrs_domain::Target],
    threaded: bool,
    accounts: &[Account],
    offers: impl Fn(AccountId) -> Offers,
) -> EraseQuestion {
    let count = targets.len();
    let number = count.to_string();
    let values = [("count", number.as_str())];
    let heading = match (threaded, count) {
        (true, 1) => gettext("Delete This Conversation Forever?"),
        (true, _) => fill_plural(
            "Delete {count} Conversation Forever?",
            "Delete {count} Conversations Forever?",
            count,
            &values,
        ),
        (false, 1) => gettext("Delete This Message Forever?"),
        (false, _) => fill_plural(
            "Delete {count} Message Forever?",
            "Delete {count} Messages Forever?",
            count,
            &values,
        ),
    };
    let mut erasers: Vec<&str> = Vec::new();
    let mut kept: Vec<&str> = Vec::new();
    for target in targets {
        let Some(account) = accounts.iter().find(|a| a.id == target.account_id) else {
            continue;
        };
        if offers(account.id).delete_forever {
            let provider = account.provider_name();
            if !provider.is_empty() && !erasers.contains(&provider) {
                erasers.push(provider);
            }
        } else if !kept.contains(&account.email.as_str()) {
            kept.push(account.email.as_str());
        }
    }
    let body = match (erasers.as_slice(), count) {
        ([provider], 1) => fill(
            &gettext("{provider} deletes it from every device and cannot bring it back."),
            &[("provider", provider)],
        ),
        ([provider], _) => fill(
            &gettext("{provider} deletes them from every device and cannot bring them back."),
            &[("provider", provider)],
        ),
        (_, 1) => gettext("The server deletes it from every device and cannot bring it back."),
        _ => gettext(
            "Each account's server deletes them from every device and cannot bring them back.",
        ),
    };
    let body = match kept.as_slice() {
        [] => body,
        kept => {
            let joined = crate::protection::joined(kept);
            let stays = fill_plural(
                "Mail in {accounts} stays in the Trash, since its server cannot delete mail for good.",
                "Mail in {accounts} stays in the Trash, since their servers cannot delete mail for good.",
                kept.len(),
                &[("accounts", &joined)],
            );
            format!("{body} {stays}")
        }
    };
    EraseQuestion {
        heading,
        body,
        verb: gettext("Delete Forever"),
    }
}


/// Drops the rows an action already took out of the list, so a refresh
/// landing mid-action does not show them again.
fn without_inflight(
    rows: Vec<ThreadSummary>,
    inflight: &std::collections::BTreeSet<(AccountId, String)>,
) -> Vec<ThreadSummary> {
    rows.into_iter()
        .filter(|row| !inflight.contains(&(row.account_id, row.id.clone())))
        .collect()
}

/// Drops the named rows and inserts the fresh ones in sort order, the way
/// the GTK list does.
fn splice_into(rows: &mut Vec<ThreadSummary>, named: &[Named], fresh: Vec<ThreadSummary>) {
    rows.retain(|row| !named.contains(&(row.account_id, row.id.clone())));
    for row in fresh {
        let at = rows.partition_point(|held| {
            crate::ui::list_feed::order(held) > crate::ui::list_feed::order(&row)
        });
        rows.insert(at, row);
    }
}

/// What the read and flag buttons offer for the selection: GTK's
/// many-selection page reads "Mark as Read" while any row is unread, and
/// "Flag" unless every row is starred already.
struct SelectionState {
    any_unread: bool,
    all_starred: bool,
}

/// The header's details table: who it came from and went to, what the
/// transport headers add, and when, the way GTK's `<details>` table reads
/// it. Rows with nothing to say are left out.
fn details_rows(body: &ReaderBody) -> Vec<(String, String)> {
    let (mut name, mut value) = (Vec::new(), Vec::new());
    let mut row = |key: String, text: String| {
        if !text.trim().is_empty() {
            name.push(key);
            value.push(text);
        }
    };
    let from = match body.sender.as_deref() {
        Some(sender) if !body.from.trim().is_empty() => format!("{} <{sender}>", body.from),
        _ => body.from.clone(),
    };
    row(gettext("from"), from);
    row(gettext("to"), body.to.join(", "));
    let delivered: Vec<&str> = body
        .provenance
        .delivery_addresses()
        .iter()
        .map(String::as_str)
        .filter(|email| {
            !body
                .to
                .iter()
                .chain(&body.cc)
                .any(|address| address.eq_ignore_ascii_case(email))
        })
        .collect();
    row(gettext("delivered-to"), delivered.join(", "));
    row(gettext("cc"), body.cc.join(", "));
    row(gettext("date"), body.date.clone());
    row(gettext("subject"), body.subject.clone());
    if let Some(mailed_by) = &body.provenance.mailed_by {
        row(gettext("mailed-by"), mailed_by.clone());
    }
    if let Some(signed_by) = &body.provenance.signed_by {
        row(gettext("signed-by"), signed_by.clone());
    }
    if let Some(encrypted) = body.provenance.encrypted {
        row(
            gettext("security"),
            match encrypted {
                true => gettext("Standard encryption (TLS)"),
                false => gettext("Not encrypted in transit"),
            },
        );
    }
    name.into_iter().zip(value).collect()
}

/// A link waiting for the person to agree: where it says it goes, the
/// whole address, and what the check made of it.
#[derive(Clone)]
struct PendingLink {
    url: String,
    site: String,
    address: String,
    reason: String,
}

/// What the check says about a link with no words beside it: where it
/// goes and, when the address is suspicious, the reason in GTK's words.
#[cfg(any(target_os = "macos", test))]
fn link_warning(url: &str) -> Option<PendingLink> {
    let link = crate::link_safety::inspect(url, "")?;
    let concern = link.concern?;
    let reason = match concern {
        crate::link_safety::Concern::DifferentSite => {
            gettext("The displayed address points to a different site.")
        }
        crate::link_safety::Concern::Credentials => {
            gettext("This address contains a username that can disguise the destination.")
        }
        crate::link_safety::Concern::HiddenCharacters => {
            gettext("This link contains hidden or direction-changing characters.")
        }
    };
    Some(PendingLink {
        url: url.to_string(),
        site: link.site,
        address: link.address,
        reason,
    })
}

/// The page's own column: GTK's reading font and colours, the page at
/// most 980 points wide with 36 at each side, pictures inside it, and a
/// blockquote that reads as a quote.
#[cfg(target_os = "macos")]
const READER_CSS: &str = "html{background:#fff}\
body{margin:0 auto;padding:8px 36px;max-width:980px;box-sizing:border-box;\
font:14px/1.5 -apple-system,BlinkMacSystemFont,\"Helvetica Neue\",Arial,sans-serif;\
color:#1d1d20;overflow-wrap:break-word}\
img{max-width:100%!important;height:auto!important}\
table{max-width:100%}a{color:#1c71d8}\
blockquote{margin:0 0 0 8px;padding-left:10px;border-left:2px solid #dadce0;color:#3d3d40}\
pre{white-space:pre-wrap;font-family:ui-monospace,Menlo,monospace;font-size:13px}\
.signature{color:#5f6368}\
@media (prefers-color-scheme:dark){\
html{background:transparent}body{color:#e6e6e9}\
a{color:#78aeed}blockquote{border-left-color:#3d3d40;color:#c5c5c9}\
.signature{color:#9a9aa0}}";

/// Tells the window how tall one page is, in CSS pixels, as it loads and
/// whenever its content resizes. The reader gives the web view that
/// height, so every message stands open in one scrolling column instead
/// of a fixed box.
#[cfg(target_os = "macos")]
const MEASURE_PAGE: &str = "(function(){\
  function report(){\
    var bottom = 0, scroll = window.scrollY || 0;\
    var nodes = document.body ? document.body.querySelectorAll('*') : [];\
    for (var i = 0; i < nodes.length; i++) {\
      var r = nodes[i].getBoundingClientRect();\
      if (r.width || r.height) bottom = Math.max(bottom, r.bottom + scroll);\
    }\
    var pad = document.body ? (parseFloat(getComputedStyle(document.body).paddingBottom) || 0) : 0;\
    try { window.ipc.postMessage(String(Math.ceil(bottom + pad))); } catch (e) {}\
  }\
  document.addEventListener('DOMContentLoaded', function(){ setTimeout(report, 0); });\
  window.addEventListener('load', function(){ report(); setTimeout(report, 400); });\
  if (document.readyState === 'complete') report();\
})();";

/// Folds a reply's quoted history behind GTK's "•••" button, the way the
/// page GTK builds folds it server-side. The last quote that names who
/// wrote is the history under the reply.
#[cfg(target_os = "macos")]
const FOLD_SCRIPT: &str = r#"
(function(){
  var name = %NAME%;
  function fold(el){
    if (!el || el.closest('details.pm-trimmed')) return;
    var style = document.createElement('style');
    style.textContent = 'details.pm-trimmed>summary{display:inline-block;padding:0 7px;border-radius:6px;cursor:pointer;color:#5e5e5e;background:#e8e8e8;font-size:12px;list-style:none}details.pm-trimmed>summary::-webkit-details-marker{display:none}details.pm-trimmed[open]>summary{margin-bottom:6px}';
    (document.head || document.documentElement).appendChild(style);
    var details = document.createElement('details');
    details.className = 'pm-trimmed';
    var summary = document.createElement('summary');
    summary.textContent = '•••';
    summary.title = name;
    summary.setAttribute('aria-label', name);
    el.parentNode.insertBefore(details, el);
    details.appendChild(summary);
    details.appendChild(el);
  }
  document.addEventListener('DOMContentLoaded', function(){
    var named = document.querySelector('.gmail_quote');
    if (named) { fold(named); return; }
    var quotes = document.querySelectorAll('blockquote');
    for (var i = quotes.length - 1; i >= 0; i--) {
      if (quotes[i].textContent.slice(0, 300).indexOf('wrote:') !== -1) {
        fold(quotes[i]);
        return;
      }
    }
  });
})();
"#;

/// What one reader page runs as it opens: its height report, and the fold
/// over its quoted history, with the words GTK gives that button.
#[cfg(target_os = "macos")]
fn page_scripts() -> String {
    let name = serde_json::to_string(&gettext("Show trimmed content"))
        .unwrap_or_else(|_| "\"\"".to_string());
    format!("{MEASURE_PAGE}{}", FOLD_SCRIPT.replace("%NAME%", &name))
}

/// The address a link leaves for, when the desktop is the one that
/// answers it. A `mailrs:` link is an action inside the reader, and an
/// unknown scheme has no one to take it.
fn external_target(url: &str) -> Option<&str> {
    ["https://", "http://", "mailto:"]
        .iter()
        .find(|scheme| url.starts_with(*scheme))
        .map(|_| url)
}

/// Hands `url` to the desktop: the reader never draws another page.
fn open_external(url: &str) {
    let opener = match cfg!(target_os = "macos") {
        true => "open",
        false => "xdg-open",
    };
    if let Err(err) = std::process::Command::new(opener).arg(url).spawn() {
        tracing::warn!(error = %err, "could not hand a link to the desktop");
    }
}

/// What the protection card's tone stands for, in words: a colour or
/// an icon alone says nothing out loud.
fn tone_name(tone: crate::protection::Tone) -> String {
    match tone {
        crate::protection::Tone::Good => gettext("Checked"),
        crate::protection::Tone::Bad => gettext("Warning"),
        crate::protection::Tone::Unchecked => gettext("Not checked"),
    }
}

/// A label name as the rows and toasts show it: slashes become wide
/// chevrons, so nesting reads without looking like a path.
fn shown_label_name(name: &str) -> String {
    name.replace('/', " \u{203a} ")
}

/// Reads the state of the selected rows. With nothing selected the answer
/// reads as all read and all starred; the buttons stay disabled then, so
/// the words never show.
fn selection_state(
    rows: &[ThreadSummary],
    selected: &std::collections::BTreeSet<(AccountId, String)>,
) -> SelectionState {
    let mut state = SelectionState {
        any_unread: false,
        all_starred: true,
    };
    for row in rows {
        if selected.contains(&(row.account_id, row.id.clone())) {
            state.any_unread |= row.unread;
            state.all_starred &= row.starred;
        }
    }
    state
}

/// The ⋯ menu's entries: GTK's groups of item and what each entry does.
type MessageEntries = Vec<Vec<(Item, MessageOp)>>;

/// What one ⋯ menu entry does: a mail action on its message, an erase
/// behind the delete question, a reply in the compose dialog, or a
/// string for the clipboard with the toast's words.
#[derive(Clone)]
enum MessageOp {
    Act {
        target: mailrs_domain::Target,
        action: MailAction,
    },
    Erase {
        target: mailrs_domain::Target,
    },
    /// Opens the seven flag colours plus Clear Flag, as a submenu of the
    /// one message's menu.
    FlagColor {
        target: mailrs_domain::Target,
    },
    /// Opens the account's labels or tags, ticked where the thread
    /// carries them, as a submenu that files this one message.
    File {
        target: mailrs_domain::Target,
        rows: Vec<Label>,
        applied: std::collections::HashSet<String>,
    },
    Compose {
        target: mailrs_domain::Target,
        kind: crate::compose::ReplyKind,
    },
    Copy {
        text: String,
        toast: String,
    },
    /// Writes this message as the `.eml` file other mail programs read,
    /// through the desktop's save dialog.
    Export {
        target: mailrs_domain::Target,
        name: String,
    },
}

/// Whether the shell's ⋯ menu offers `item`: replies, filing, marks,
/// colours, labels, erasing and copies. Tags wait for their picker, and
/// export for its writer.
fn supported(item: Item) -> bool {
    matches!(
        item,
        Item::Reply
            | Item::ReplyAll
            | Item::Forward
            | Item::Archive
            | Item::Trash
            | Item::DeleteForever
            | Item::MarkRead
            | Item::MarkUnread
            | Item::Flag
            | Item::Unflag
            | Item::FlagColor
            | Item::Label
            | Item::MoveToFolder
            | Item::Tags
            | Item::CopyAddress
            | Item::CopyMailId
            | Item::Export
    )
}

#[cfg(not(target_os = "macos"))]
impl Render for LinkTip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        UiLabel::new(self.0.clone())
    }
}

#[cfg(not(target_os = "macos"))]
/// Blocks every picture a text body names, so nothing loads from the
/// network before the person allows it.
/// nowhere while the resolver shape is proven.
fn block_remote_images(uri: &SharedUri) -> ImageSource {
    let uri = uri.to_string();
    ImageSource::Custom(Arc::new(move |_, _| {
        Some(Err(ImageCacheError::Other(Arc::new(anyhow::anyhow!(
            "blocked in spike: {uri}"
        )))))
    }))
}
#[cfg(target_os = "macos")]
/// Rewrites a page's remote pictures to `about:blank`, so nothing loads
/// before the person allows it.
/// nothing loads off the computer. The read cleaner takes this over.
fn gate_remote_images(html: &str) -> String {
    let mut gated = html.to_string();
    for quote in ['"', '\''] {
        let needle = format!("src={quote}http");
        let mut start = 0;
        while let Some(found) = gated[start..].find(&needle) {
            let url = start + found + 5;
            let end = gated[url..].find(quote).map_or(gated.len(), |i| url + i);
            gated.replace_range(url..end, "about:blank");
            start = url + "about:blank".len();
        }
    }
    gated
}

impl Drop for MailShell {
    /// Takes the count off the app icon before the process ends, the way
    /// the GTK shutdown does: a Linux dock keeps the last count it heard.
    fn drop(&mut self) {
        self.dock_badge.hide_now();
        // The icon belongs to this window: closing it takes the tray
        // down, since its menu acts on a window that is no longer there.
        #[cfg(target_os = "linux")]
        if let Some(tray) = self.tray.take() {
            tray.shutdown();
        }
    }
}

impl Render for MailShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The first frame is the first place with both the window and
        // the app context at hand, which is what the tray's window
        // commands need.
        #[cfg(target_os = "linux")]
        self.note_window(window, cx);
        // macOS builds each message's web view once, here, where both the
        // window and the app context are at hand. A view built while the
        // find bar is open highlights at once; later keystrokes go
        // through find_typed instead, so steady frames never re-mark.
        #[cfg(target_os = "macos")]
        let mut find_built = false;
        #[cfg(target_os = "macos")]
        let open_account = self.open.as_ref().map(|(account_id, _)| *account_id);
        #[cfg(target_os = "macos")]
        for (index, body) in self.bodies.iter().enumerate() {
            if self.views.contains_key(&index) {
                continue;
            }
            // The page is cleaned here, the pass the GTK reader runs, and
            // its `cid:` pictures point at the scheme served below. A body
            // with no HTML part goes through the text renderer GTK uses:
            // quoted lines become a blockquote and addresses become links.
            let gated = self.message_page(body, open_account);
            let inline = Arc::clone(&self.inline);
            let links = self.links.clone();
            let heights = self.heights.clone();
            // The page paints its own background; a transparent view
            // keeps the reader's column one surface instead of a card.
            let builder = wry::WebViewBuilder::new()
                .with_transparent(true)
                .with_background_color((0, 0, 0, 0))
                .with_html(gated)
                .with_initialization_script(page_scripts())
                .with_ipc_handler(move |request: wry::http::Request<String>| {
                    if let Ok(height) = request.body().trim().parse::<f32>() {
                        let _ = heights.try_send((index, height));
                    }
                })
                .with_asynchronous_custom_protocol(
                    crate::open_thread::inline::SCHEME.to_string(),
                    move |_, request, responder| {
                        responder.respond(inline.serve(&request.uri().to_string()));
                    },
                )
                .with_navigation_handler({
                    let links = links.clone();
                    move |url: String| {
                        // A link leaves the reader: the page itself never
                        // navigates. `mailrs:` links wait for their actions.
                        if url.starts_with("about:") {
                            return true;
                        }
                        if external_target(&url).is_some() {
                            let _ = links.try_send(url.clone());
                        }
                        false
                    }
                });
            let view = cx.new(|cx| {
                gpui_webview::WebView::build(builder, window, cx)
                    .expect("the reader web view builds")
            });
            // A view built here starts at the person's text size, the way
            // one built before a zoom change was scaled then.
            let zoom = self.text_size.zoom();
            view.read_with(cx, |view, _| {
                let _ = view.set_zoom(zoom);
            });
            self.views.insert(index, view);
            find_built = true;
        }
        #[cfg(target_os = "macos")]
        if find_built && self.find.is_some() {
            self.find_rehighlight(cx);
        }
        // A toast is a note, not a label: it goes away after a few
        // seconds, and a newer one keeps its own time.
        if self.toast != self.seen_toast {
            self.seen_toast = self.toast.clone();
            if self.toast.is_some() {
                let serial = self.toast_serial + 1;
                self.toast_serial = serial;
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_secs(4))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        if this.toast_serial == serial && this.toast.is_some() {
                            this.toast = None;
                            this.seen_toast = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
        use gpui_kit::component::scroll::ScrollableElement as _;
        // One `.eml` file opens as a message of its own; GTK takes them
        // from Files and the command line, and the shell has no menus.
        let open_file = Button::new("open-mail-file")
            .ghost()
            .compact()
            .label(gettext("Open Mail File…"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_mail_file(cx);
            }));
        let mut mailbox_pane = div()
            .v_flex()
            .h_full()
            .w(px(self.sidebar_width))
            .p_2()
            .gap_1()
            .overflow_y_scrollbar()
            .child(UiLabel::new(gettext("Mailboxes")).id("mailboxes-heading"))
            .child(open_file);

        // A drag that ended without a drop leaves no row tinted.
        if !cx.has_active_drag() {
            self.drag_over = None;
            self.label_over = None;
        }
        // The label rows are measured anew each frame, so a drop reads
        // where they stand now rather than where a move last saw them.
        self.label_bounds.borrow_mut().clear();
        // The same goes for the rows that carry a menu: their ⋯ button
        // and the keys anchor the menu where the row stood last frame.
        self.sidebar_bounds.borrow_mut().clear();
        let drag_over = self.drag_over.clone();
        let label_over = self.label_over.clone();
        for (position, entry) in self.sidebar_snapshot().into_iter().enumerate() {
            match entry {
                SidebarRow::Heading(name) => {
                    // GTK's section headings are small and quiet; the
                    // rows under them carry the weight.
                    mailbox_pane = mailbox_pane.child(
                        div()
                            .mt_3()
                            .px_2()
                            .child(
                                UiLabel::new(name.clone())
                                    .id(format!("sidebar-heading-{position}"))
                                    .text_size(rems(0.75))
                                    .text_color(cx.theme().colors.muted_foreground),
                            ),
                    );
                }
                SidebarRow::Row {
                    mailbox,
                    name,
                    depth,
                    count,
                } => {
                    // An account's Inbox row is its door and its fold
                    // handle; its folders fold under it.
                    let account = mailbox.account();
                    let door = depth == 0
                        && matches!(
                            mailbox,
                            Mailbox::Standard {
                                which: Standard::Inbox,
                                ..
                            }
                        );
                    let folded = account.is_some_and(|id| self.folded.contains(&id));
                    if folded && !door {
                        continue;
                    }
                    let selected = self.showing() == Some(&mailbox);
                    // A closed account's row stands in for GTK's heading:
                    // resting a drag on it opens the account after a beat,
                    // and a drop there takes nothing. Every other row that
                    // takes mail is a drop target.
                    let heading = door && folded;
                    let droppable = !heading && takes_dropped_mail(&mailbox);
                    let label = label_of(&mailbox)
                        .map(|(account_id, label_id)| (account_id, label_id.to_owned()));
                    // GTK gives a label row and the account's own row a
                    // menu, from a button at the row's end and from the
                    // keys while the row has the focus.
                    let menu_row = label.is_some() || door;
                    let handle = match menu_row {
                        true => {
                            let handle = match self.sidebar_handles.get(&position) {
                                Some(handle) => handle.clone(),
                                None => {
                                    let handle = cx.focus_handle();
                                    self.sidebar_handles.insert(position, handle.clone());
                                    handle
                                }
                            };
                            let focused = handle.is_focused(window);
                            Some((handle, focused))
                        }
                        false => None,
                    };
                    // Adwaita's sidebar row: flat, quiet, and filled
                    // with the accent's tint when it is the one shown.
                    let colors = cx.theme().colors;
                    let mut button = Button::new(format!("sidebar-row-{position}"))
                        .ghost()
                        .compact()
                        .label(name.clone());
                    // GTK puts the flag's own dot before its name.
                    if let Mailbox::Flag(color) = &mailbox {
                        button = button.child(
                            div()
                                .size(px(9.))
                                .rounded_full()
                                .bg(gpui_kit::rgb(flag_rgb(*color))),
                        );
                    }
                    if selected {
                        button = button.bg(colors.list_active);
                    }
                    if depth > 0 {
                        button = button.ml(px(depth as f32 * 12.));
                    }
                    if count > 0 {
                        button = button.child(
                            div()
                                .px_1()
                                .rounded_full()
                                .bg(colors.accent)
                                .child(
                                    UiLabel::new(count.to_string())
                                        .text_size(rems(0.7))
                                        .text_color(colors.accent_foreground),
                                ),
                        );
                    }
                    let picked = mailbox.clone();
                    // The release that ends a drag is not a click: the row
                    // under the pointer is the drop's target, not a
                    // mailbox to open. GPUI fires the inner button's click
                    // before the row hears the drop, so the marks the drag
                    // left decide.
                    let released = mailbox.clone();
                    button = button.on_click(cx.listener(move |this, _, _, cx| {
                        if cx.has_active_drag() || this.drop_lands_on(&released) {
                            return;
                        }
                        this.select_sidebar(picked.clone(), cx);
                        cx.notify();
                    }));
                    // The row that carries a menu takes the keyboard and
                    // fills the line, so its ⋯ button sits at the end.
                    if let Some((handle, _)) = &handle {
                        button = button.track_focus(handle).flex_1().justify_start();
                    }
                    // Each row is keyed apart, so a drag that starts on a
                    // label row carries that row's label. The same name
                    // lets the ⋯ button show while the pointer is on the
                    // row.
                    let mut row = div()
                        .group(format!("sidebar-row-{position}"))
                        .id(format!("sidebar-row-outer-{position}"))
                        .h_flex()
                        .items_center()
                        .gap_1();
                    // The row a drag is over tints, so the drop's target
                    // shows before the button comes up.
                    if drag_over.as_ref() == Some(&mailbox) {
                        row = row.bg(colors.list_active);
                    }
                    // Where a dragged label would land: a line along the
                    // row's edge for beside it, a tint for inside it, as
                    // GTK's `show_zone` marks the same thirds.
                    let mut zone_line = None;
                    if let Some(over) = label.as_ref().and_then(|(account_id, label_id)| {
                        label_over.as_ref().filter(|over| {
                            over.account_id == *account_id && over.label_id == *label_id
                        })
                    }) {
                        match over.zone {
                            tree::Zone::Before => zone_line = Some(true),
                            tree::Zone::Inside => row = row.bg(colors.accent.opacity(0.18)),
                            tree::Zone::After => zone_line = Some(false),
                        }
                    }
                    if door {
                        let arrow = match folded {
                            true => "▸",
                            false => "▾",
                        };
                        // The folders dialog names its arrows for the
                        // screen reader; this one says whose folders it folds.
                        let said = match folded {
                            true => fill(
                                &gettext("Show the folders in {folder}"),
                                &[("folder", &name)],
                            ),
                            false => fill(
                                &gettext("Hide the folders in {folder}"),
                                &[("folder", &name)],
                            ),
                        };
                        let mut fold = Button::new(format!("sidebar-fold-{position}"))
                            .ghost()
                            .compact()
                            .label(arrow)
                            .accessibility_label(said);
                        if let Some(account) = account {
                            let released = mailbox.clone();
                            fold = fold.on_click(cx.listener(move |this, _, _, cx| {
                                if this.drag_over.as_ref() == Some(&released) {
                                    return;
                                }
                                if !this.folded.remove(&account) {
                                    this.folded.insert(account);
                                }
                                cx.notify();
                            }));
                        }
                        row = row.child(fold);
                    }
                    if heading {
                        let id = account.expect("a door row belongs to an account");
                        row = row.on_drag_move(cx.listener(
                            move |this, event: &DragMoveEvent<DragMail>, _, cx| {
                                this.heading_dragged(id, event, cx);
                            },
                        ));
                        // Releasing on the heading leaves the drop to the
                        // rows the opening reveals, as GTK's heading does.
                        row = row.on_drop(cx.listener(move |this, _: &DragMail, _, cx| {
                            this.mail_holds.left_all();
                            cx.notify();
                        }));
                    } else if droppable {
                        let over = mailbox.clone();
                        row = row.on_drag_move(cx.listener(
                            move |this, event: &DragMoveEvent<DragMail>, _, cx| {
                                this.row_dragged(&over, event, cx);
                            },
                        ));
                        let dest = mailbox.clone();
                        row = row.on_drop(cx.listener(
                            move |this, mail: &DragMail, _, cx| {
                                this.drop_mail(mail.clone(), dest.clone(), cx);
                            },
                        ));
                    }

                    // A label row carries its label, and takes another of
                    // its account; its painted bounds are kept so a drop
                    // can read the third of the row it landed on.
                    if let Some((account_id, label_id)) = &label {
                        let leaf = name.clone();
                        row = row.on_drag(
                            DragLabel {
                                account_id: *account_id,
                                label_id: label_id.clone(),
                            },
                            move |_, _, _, cx| cx.new(|_| DragLabelChip { leaf: leaf.clone() }),
                        );
                        let over = mailbox.clone();
                        row = row.on_drag_move(cx.listener(
                            move |this, event: &DragMoveEvent<DragLabel>, _, cx| {
                                this.label_dragged(&over, event, cx);
                            },
                        ));
                        row = row.on_drop(
                            cx.listener(move |this, drag: &DragLabel, window, cx| {
                                this.drop_label(drag.clone(), window, cx);
                            }),
                        );
                        let painted = Rc::clone(&self.label_bounds);
                        let (place_account, place_label) = (*account_id, label_id.clone());
                        row = row.child(
                            canvas(
                                move |bounds, _, _| {
                                    painted.borrow_mut().push(PaintedLabel {
                                        account_id: place_account,
                                        label_id: place_label.clone(),
                                        bounds,
                                    });
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        );
                    }
                    if let Some(on_top) = zone_line {
                        let line = match on_top {
                            true => div().absolute().top_0(),
                            false => div().absolute().bottom_0(),
                        };
                        row = row.child(line.left_0().right_0().h(px(2.)).bg(colors.accent));
                    }
                    // The button at the row's end: quiet until the pointer
                    // or the keyboard reaches the row, as GTK's is.
                    if let Some((_, focused)) = &handle {
                        let spoken = match &label {
                            Some((account_id, label_id)) => self
                                .sidebar_labels
                                .get(account_id)
                                .and_then(|(labels, _)| {
                                    labels.iter().find(|l| l.id == *label_id)
                                })
                                .map(|label| label.name.replace('/', " \u{203a} "))
                                .map(|shown| {
                                    crate::offered::Filing::of([
                                        self.bridge.offers(*account_id),
                                    ])
                                    .options_name(&shown)
                                })
                                .unwrap_or_else(|| name.clone()),
                            None => fill(
                                &gettext("Options for {account}"),
                                &[("account", &name)],
                            ),
                        };
                        let tip = match &label {
                            Some((account_id, _)) => crate::offered::Filing::of([
                                self.bridge.offers(*account_id),
                            ])
                            .options_tooltip(),
                            None => gettext("Account options"),
                        };
                        let options = Button::new(format!("sidebar-options-{position}"))
                            .ghost()
                            .compact()
                            .icon(IconName::Ellipsis)
                            .accessibility_label(spoken)
                            .tooltip(tip)
                            // The row is the tab stop; this rides on it.
                            .tab_stop(false)
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    let at = this
                                        .sidebar_bounds
                                        .borrow()
                                        .get(&position)
                                        .copied();
                                    if let Some(at) = at {
                                        this.open_sidebar_row_menu(
                                            position, at, window, cx,
                                        );
                                    }
                                },
                            ));
                        let mut shown = div().opacity(match focused {
                            true => 1.,
                            false => 0.,
                        });
                        shown = shown.group_hover(
                            format!("sidebar-row-{position}"),
                            |style| style.opacity(1.),
                        );
                        // The row's own button comes first, so the ⋯
                        // button takes the row's end.
                        row = row.child(button).child(shown.child(options));
                    } else {
                        row = row.child(button);
                    }
                    // The row's painted bounds, for its menu to point at
                    // the row it acts on, wherever it is opened from.
                    if menu_row {
                        let painted = Rc::clone(&self.sidebar_bounds);
                        mailbox_pane = mailbox_pane.child(
                            div()
                                .on_children_prepainted(move |children, _, _| {
                                    if let Some(bounds) = children.first() {
                                        painted.borrow_mut().insert(position, *bounds);
                                    }
                                })
                                .child(row),
                        );
                    } else {
                        mailbox_pane = mailbox_pane.child(row);
                    }
                }
            }
        }

        let mailbox_pane = if self.calendar_open {
            self.calendar_sidebar(cx)
        } else if self.contacts_view.is_some() {
            self.contacts_sidebar(cx)
        } else {
            mailbox_pane.into_any_element()
        };
        let search = self.search_field(window, cx);
        // The mailbox's own title and unread line, the words the store
        // writes for the GTK header. The spike's static "Messages" stands
        // in until the first page lands.
        let heading = match self.title.is_empty() {
            true => gettext("Messages"),
            false => self.title.clone(),
        };
        let mut message_pane = div()
            .v_flex()
            .w(px(self.list_width))
            .h_full()
            .p_2()
            .gap_1()
            .child(
                div()
                    .h_flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(UiLabel::new(heading).id("messages-heading"))
                    .child(
                        div()
                            .h_flex()
                            .gap_1()
                            .child(
                                Button::new("new-message")
                                    .compact()
                                    .label(gettext("New Message"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.new_message(cx);
                                    })),
                            )
                            .child({
                                let mut calendar =
                                    Button::new("show-calendar").ghost().compact().label(gettext("Calendar"));
                                if self.calendar_open {
                                    calendar = calendar.primary();
                                }
                                calendar.on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_calendar(cx);
                                }))
                            })
                            .child({
                                let mut people =
                                    Button::new("show-contacts").ghost().compact().label(gettext("Contacts"));
                                if self.contacts_view.is_some() {
                                    people = people.primary();
                                }
                                people.on_click(cx.listener(move |this, _, window, cx| {
                                    this.toggle_contacts(window, cx);
                                }))
                            })
                            .child({
                                // The account's dialogs share one menu, so
                                // the header keeps room for the views.
                                let weak = cx.entity().downgrade();
                                // Only an IMAP server keeps folder
                                // subscriptions, as GTK's account menu
                                // knows.
                                let has_folders = self
                                    .accounts
                                    .iter()
                                    .any(|account| account.provider == mailrs_domain::Provider::Imap);
                                // The window's More menu carries GTK's update
                                // entry, worded by where the update stands,
                                // with the offer's notes beside a release on
                                // offer.
                                let update_state =
                                    self.updater.as_ref().map(|updater| updater.state());
                                Button::new("show-settings")
                                    .ghost()
                                    .compact()
                                    .label(gettext("More…"))
                                    .dropdown_menu(move |menu, _, _| {
                                        let settings_weak = weak.clone();
                                        let shortcuts_weak = weak.clone();
                                        let about_weak = weak.clone();
                                        let rules = weak.clone();
                                        let folders = weak.clone();
                                        let customize = weak.clone();
                                        let mailboxes_weak = weak.clone();
                                        let smart_weak = weak.clone();
                                        let vacation = weak.clone();
                                        let hidden = weak.clone();
                                        // The update section sits before the
                                        // window's dialogs, as GTK's main menu
                                        // puts it.
                                        let mut menu = menu;
                                        if let Some(state) = &update_state {
                                            let shown = update::shown(state);
                                            let run = weak.clone();
                                            menu = menu.item(
                                                PopupMenuItem::new(shown.menu.label)
                                                    .disabled(shown.menu.action.is_none())
                                                    .on_click(move |_, _, cx| {
                                                        let _ = run.update(cx, |this, cx| {
                                                            this.run_update_entry(cx);
                                                        });
                                                    }),
                                            );
                                            if let Some(version) = offered_version(state) {
                                                let notes = weak.clone();
                                                menu = menu.item(
                                                    PopupMenuItem::new(release_notes_label(
                                                        &version,
                                                    ))
                                                    .on_click(move |_, _, cx| {
                                                        let _ = notes.update(cx, |this, _| {
                                                            this.open_release_notes();
                                                        });
                                                    }),
                                                );
                                            }
                                            menu = menu.separator();
                                        }
                                        menu.item(
                                            PopupMenuItem::new(gettext("Rules…")).on_click(
                                                move |_, _, cx| {
                                                    let _ = rules.update(cx, |this, cx| {
                                                        this.open_rules(cx);
                                                    });
                                                },
                                            ),
                                        )
                                        .item(
                                            PopupMenuItem::new(gettext("Smart Mailboxes…"))
                                                .on_click(move |_, window, cx| {
                                                    let _ = smart_weak.update(cx, |this, cx| {
                                                        this.open_smart_editor(window, cx);
                                                    });
                                                }),
                                        )
                                        .item(
                                            PopupMenuItem::new(gettext("Customize Mailboxes…"))
                                                .on_click(move |_, window, cx| {
                                                    let _ = mailboxes_weak.update(cx, |this, cx| {
                                                        this.open_customize_mailboxes(window, cx);
                                                    });
                                                }),
                                        )
                                        .item(
                                            PopupMenuItem::new(gettext("Customize Toolbar…"))
                                                .on_click(move |_, _, cx| {
                                                    let _ = customize.update(cx, |this, cx| {
                                                        this.open_customize_toolbar(cx);
                                                    });
                                                }),
                                        )
                                        .item(
                                            PopupMenuItem::new(gettext("Manage Folders…"))
                                                .disabled(!has_folders)
                                                .on_click(move |_, window, cx| {
                                                    let _ = folders.update(cx, |this, cx| {
                                                        this.open_folders(window, cx);
                                                    });
                                                }),
                                        )
                                        .item(
                                            PopupMenuItem::new(gettext("Auto Reply…")).on_click(
                                                move |_, window, cx| {
                                                    let _ = vacation.update(cx, |this, cx| {
                                                        this.open_vacation(window, cx);
                                                    });
                                                },
                                            ),
                                        )
                                        .item(
                                            PopupMenuItem::new(gettext("About Penguin Mail"))
                                                .on_click(move |_, _, cx| {
                                                    let _ = about_weak.update(cx, |this, cx| {
                                                        this.about = true;
                                                        cx.notify();
                                                    });
                                                }),
                                        )
                                        .item(
                                            PopupMenuItem::new(gettext("Keyboard Shortcuts"))
                                                .on_click(move |_, _, cx| {
                                                    let _ = shortcuts_weak.update(
                                                        cx,
                                                        |this, cx| {
                                                            this.shortcuts = true;
                                                            cx.notify();
                                                        },
                                                    );
                                                }),
                                        )
                                        .item(
                                            PopupMenuItem::new(gettext("Preferences…")).on_click(
                                                move |_, _, cx| {
                                                    let _ = settings_weak.update(cx, |this, cx| {
                                                        this.open_preferences(cx);
                                                        cx.notify();
                                                    });
                                                },
                                            ),
                                        )
                                        .item(
                                            PopupMenuItem::new(gettext("Hide My Email…"))
                                                .on_click(move |_, _, cx| {
                                                    let _ = hidden.update(cx, |this, cx| {
                                                        this.open_hidden(cx);
                                                    });
                                                }),
                                        )
                                    })
                            }),
                    ),
            );
        if !self.subtitle.is_empty() {
            message_pane = message_pane
                .child(UiLabel::new(self.subtitle.as_str()).id("messages-subtitle"));
        }
        message_pane = message_pane
            .child(Input::new(&search).cleanable(true).id("thread-search"));
        // The pull's progress line, over the list while a pull is under
        // way. Nothing at rest.
        if self.pull.fraction() > 0.0 {
            message_pane = message_pane.child(
                Progress::new("thread-pull")
                    .value(self.pull.fraction())
                    .w_full(),
            );
        }
        // GTK hides the category bar while a search is on screen.
        let choices = self.category_choices();
        if !choices.is_empty() && self.search_query.is_none() {
            let mut bar = div().h_flex().gap_1().id("category-bar");
            for choice in choices {
                let picked = choice == self.category;
                let mut chip = Button::new(format!("category-{choice:?}")).label(choice.name());
                if picked {
                    chip = chip.primary();
                }
                chip = chip.on_click(cx.listener(move |this, _, _, cx| {
                    this.choose_category(choice, cx);
                    cx.notify();
                }));
                bar = bar.child(chip);
            }
            message_pane = message_pane.child(bar);
        }
        let filters = self.filters();
        let unread = Checkbox::new("filter-unread")
            .label(gettext("Unread Only"))
            .checked(filters.unread)
            .on_click(cx.listener(move |this, checked, _, cx| {
                this.toggle_unread(*checked, cx);
                cx.notify();
            }));
        let flagged = Checkbox::new("filter-flagged")
            .label(gettext("Flagged Only"))
            .checked(filters.flagged)
            .on_click(cx.listener(move |this, checked, _, cx| {
                this.toggle_flagged(*checked, cx);
                cx.notify();
            }));
        let attachments = Checkbox::new("filter-attachments")
            .label(gettext("With Attachments"))
            .checked(filters.attachments)
            .on_click(cx.listener(move |this, checked, _, cx| {
                this.toggle_attachments(*checked, cx);
                cx.notify();
            }));
        message_pane = message_pane.child(
            div()
                .h_flex()
                .gap_1()
                .id("filter-row")
                .child(unread)
                .child(flagged)
                .child(attachments),
        );
        if self.rows.is_empty() {
            message_pane = message_pane.child(
                UiLabel::new(self.empty_title.as_str()).id("messages-empty"),
            );
            if !self.empty_subtitle.is_empty() {
                message_pane = message_pane.child(
                    UiLabel::new(self.empty_subtitle.as_str()).id("messages-empty-detail"),
                );
            }
        } else {
            // Rows scroll inside the list, which draws only what the
            // viewport holds and asks for the next page as the end nears.
            let list = match self.list.clone() {
                Some(list) => list,
                None => {
                    let show_accounts = self.showing().is_none_or(|m| m.account().is_none())
                        && self
                            .accounts
                            .iter()
                            .filter(|account| account.email.contains('@'))
                            .count()
                            > 1;
                    let delegate = ThreadRows {
                        rows: Arc::new(self.rows.clone()),
                        selected: Arc::new(self.selected.clone()),
                        more: self.more,
                        show_accounts,
                        vips: self.vip_addresses(),
                        selected_row: Rc::new(RefCell::new(None)),
                        shell: cx.entity().downgrade(),
                    };
                    let list = cx.new(|cx| ListState::new(delegate, window, cx).selectable(false));
                    self.list = Some(list.clone());
                    list
                }
            };
            let wheel = div()
                .flex_1()
                .min_h(px(0.))
                .overflow_hidden()
                .child(List::new(&list).scrollbar_visible(true));
            let wheel = wheel.on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
                this.pulled(event, cx);
            }));
            message_pane = message_pane.child(wheel);
            // A mailbox shorter than its viewport never scrolls, so the
            // page after it stays one click away.
            if self.more {
                let older = Button::new("older").label(gettext("Show more"));
                let older = older.on_click(cx.listener(move |this, _, _, cx| {
                    this.load_next_page(cx);
                    cx.notify();
                }));
                message_pane = message_pane.child(older);
            }
        }
        // The reading text size, which scales message lines and plain
        // bodies here and HTML bodies through each web view's zoom.
        let reader_zoom = self.text_size.zoom() as f32;
        let mut reader_pane = div()
            .v_flex()
            .flex_1()
            .h_full()
            .p_2()
            .gap_1();
        let reader_narrow = f32::from(window.viewport_size().width) < 900.0;
        if reader_narrow {
            reader_pane = reader_pane.child(
                Button::new("reader-back")
                    .ghost()
                    .compact()
                    .label(format!("‹ {}", gettext("Back")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.leave_narrow_reader(cx);
                    })),
            );
        } else {
            reader_pane =
                reader_pane.child(UiLabel::new(gettext("Reader")).id("reader-heading"));
        }
        let state = selection_state(&self.rows, &self.selected);
        let empty = self.selected.is_empty();
        // The Labels and Tags buttons and the More menu read one
        // gathering of the mail on screen: the selection the buttons act
        // on, the conversation the message items act on, and the
        // account's labels and tags.
        let menu_weak = cx.entity().downgrade();
        let more = self.more_menu(menu_weak.clone());
        // The reply capsule GTK puts first answers the newest message of
        // the open thread; a narrow window keeps only Reply, and a draft
        // has nobody to answer, so GTK's header carries Edit Draft alone.
        let showing_draft = self.bodies.last().is_some_and(|body| body.draft);
        let mut replies: Vec<(crate::settings::ToolbarSlot, Button)> = Vec::new();
        if !showing_draft
            && let (Some((account_id, thread_id)), Some(body)) =
                (self.open.clone(), self.bodies.last())
        {
            let target = mailrs_domain::Target {
                account_id,
                thread_id,
                message_id: Some(body.id.clone()),
            };
            let wants = [
                (crate::compose::ReplyKind::Reply, gettext("Reply"), "toolbar-reply"),
                (
                    crate::compose::ReplyKind::ReplyAll,
                    gettext("Reply All"),
                    "toolbar-reply-all",
                ),
                (
                    crate::compose::ReplyKind::Forward,
                    gettext("Forward"),
                    "toolbar-forward",
                ),
            ];
            for (index, (kind, label, id)) in wants.into_iter().enumerate() {
                if index > 0 && reader_narrow {
                    continue;
                }
                let title = label.clone();
                let target = target.clone();
                // GTK's capsule: Reply filled, the other two flat.
                let mut reply = Button::new(id).label(label);
                reply = match index {
                    0 => reply.primary(),
                    _ => reply.ghost(),
                };
                let slot = match kind {
                    crate::compose::ReplyKind::Reply => crate::settings::ToolbarSlot::Reply,
                    crate::compose::ReplyKind::ReplyAll => crate::settings::ToolbarSlot::ReplyAll,
                    crate::compose::ReplyKind::Forward => crate::settings::ToolbarSlot::Forward,
                };
                replies.push((
                    slot,
                    reply.on_click(cx.listener(move |this, _, _, cx| {
                        this.open_compose(target.clone(), kind, title.clone(), cx);
                        cx.notify();
                    })),
                ));
            }
        }
        let archive = Button::new("toolbar-archive")
            .ghost()
            .compact()
            .label(gettext("Archive"))
            .disabled(empty)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.run_action(MailAction::Triage(TriageAction::Archive), cx);
                cx.notify();
            }));
        let trash_label = match self.showing() {
            Some(Mailbox::Reminders) => gettext("Cancel Reminder"),
            _ => gettext("Move to Trash"),
        };
        let trash = Button::new("toolbar-trash")
            .ghost()
            .compact()
            .label(trash_label)
            .disabled(empty)
            .on_click(cx.listener(move |this, _, _, cx| {
                let action = this.trash_action();
                this.run_action(action, cx);
                cx.notify();
            }));
        // In the Junk mailbox the same button brings mail back; anywhere
        // else it reports it, the way decide() reads the mailbox.
        let in_junk = more.in_junk;
        let junk_label = match in_junk {
            true => gettext("Not Junk"),
            false => gettext("Junk"),
        };
        let junk = Button::new("toolbar-junk")
            .ghost()
            .compact()
            .label(junk_label)
            .disabled(empty)
            .on_click(cx.listener(move |this, _, _, cx| {
                let triage = match this
                    .showing()
                    .is_some_and(|m| m.folder() == Some(Folder::Junk))
                {
                    true => TriageAction::NotJunk,
                    false => TriageAction::Junk,
                };
                this.run_action(MailAction::Triage(triage), cx);
                cx.notify();
            }));
        // GTK's Remind Me: an hour from now, then tonight, tomorrow
        // morning, and next Monday, from the same presets the GTK menu
        // reads.
        let remind = Button::new("toolbar-remind")
            .ghost()
            .compact()
            .label(gettext("Remind Me"))
            .disabled(empty)
            .dropdown_menu({
                let weak = cx.entity().downgrade();
                move |mut menu, _, _| {
                    for (label, at) in crate::format::remind_presets(chrono::Local::now()) {
                        let weak = weak.clone();
                        menu = menu.item(PopupMenuItem::new(label).on_click(
                            move |_, _, cx| {
                                let _ = weak.update(cx, move |this, cx| {
                                    this.remind_at(at, cx);
                                });
                            },
                        ));
                    }
                    // GTK's second section: a time of one's own.
                    let picker = weak.clone();
                    menu.separator().item(
                        PopupMenuItem::new(gettext("Choose a Time…")).on_click(
                            move |_, _, cx| {
                                let _ = picker.update(cx, |this, cx| {
                                    this.open_remind_form(cx);
                                });
                            },
                        ),
                    )
                }
            });
        let mark_read = state.any_unread;
        let read_label = if mark_read {
            gettext("Mark as Read")
        } else {
            gettext("Mark as Unread")
        };
        let read = Button::new("toolbar-read")
            .ghost()
            .compact()
            .label(read_label)
            .disabled(empty)
            .on_click(cx.listener(move |this, _, _, cx| {
                let triage = if mark_read {
                    TriageAction::MarkRead
                } else {
                    TriageAction::MarkUnread
                };
                this.run_action(MailAction::Triage(triage), cx);
                cx.notify();
            }));
        let unstar = state.all_starred;
        let flag_label = if unstar {
            gettext("Unflag")
        } else {
            gettext("Flag")
        };
        let flag = Button::new("toolbar-flag")
            .ghost()
            .compact()
            .label(flag_label)
            .disabled(empty)
            .on_click(cx.listener(move |this, _, _, cx| {
                let triage = if unstar {
                    TriageAction::Unstar
                } else {
                    TriageAction::Star
                };
                this.run_action(MailAction::Triage(triage), cx);
                cx.notify();
            }));
        // Labels files like the GTK split button: one menu with the
        // account's labels ticked where they apply, plus its New item.
        // The rows come from the last open, refreshed in the background
        // so the menu opens at once.
        let labels = Button::new("toolbar-labels")
            .label(more.filing.shortcut_line())
            .dropdown_menu(labels_menu_builder(
                menu_weak.clone(),
                more.filing,
                more.label_rows.clone(),
                more.applied_labels.clone(),
                more.label_account,
                more.single,
                more.empty,
            ));
        // Tags sit beside Labels, as GTK's header puts them: the one
        // account's tags, ticked where the mail carries them. Outlook
        // makes tags, so the menu offers no New item. Over a
        // multi-selection the ticks would speak for one thread's mail,
        // so none show, the way GTK drops them when it reaches many.
        let tags = Button::new("toolbar-tags")
            .ghost()
            .compact()
            .label(gettext("Tags"))
            .dropdown_menu(tags_menu_builder(
                menu_weak.clone(),
                more.tag_rows.clone(),
                more.tag_applied.clone(),
                more.single,
            ));
        let undo = Button::new("toolbar-undo")
            .ghost()
            .compact()
            .label(gettext("Undo"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.undo(cx);
                cx.notify();
            }));
        let find_button = Button::new("toolbar-find")
            .ghost()
            .compact()
            .label(gettext("Find"))
            .disabled(empty)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_find(window, cx);
            }));
        let source = Button::new("toolbar-source")
            .ghost()
            .compact()
            .label(gettext("Message Source"))
            .disabled(empty)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_source_window(cx);
            }));
        let print = Button::new("toolbar-print")
            .ghost()
            .compact()
            .label(gettext("Print…"))
            .disabled(empty)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.print_open(cx);
            }));
        // Text Size opens the four levels GTK's zoom shortcuts move
        // through, ticked on the one in force.
        let text_size = self.text_size;
        let text_size_button = Button::new("toolbar-text-size")
            .ghost()
            .compact()
            .label(gettext("Text Size"))
            .dropdown_menu({
                let weak = cx.entity().downgrade();
                move |mut menu, _, _| {
                    for size in crate::settings::TextSize::ALL.iter().copied() {
                        let weak = weak.clone();
                        menu = menu.item(
                            PopupMenuItem::new(size.label())
                                .checked(size == text_size)
                                .on_click(move |_, _, cx| {
                                    let _ = weak.update(cx, move |this, cx| {
                                        this.choose_text_size(size, cx);
                                    });
                                }),
                        );
                    }
                    menu
                }
            });

        // The open message's sender: Block Sender and Categorize Sender
        // act on it from the toolbar and from both doors of the More
        // menu.
        let blockable = more.blockable.clone();
        let categorize_from = more.categorize_from.clone();
        // A narrow window keeps the filing pair and drops the secondary
        // buttons, as GTK's phone-width header does. GTK puts them in More
        // Actions there, and this menu is that door: the same buttons,
        // the same words, the same actions, and the row menu its keys
        // open.
        let more_actions = (reader_narrow && self.open.is_some() && !showing_draft).then(|| {
            Button::new("toolbar-more-actions")
                .ghost()
                .compact()
                .icon(IconName::Ellipsis)
                .accessibility_label(gettext("More Actions"))
                .dropdown_menu(more.builder())
        });
        let mut toolbar = div().h_flex().flex_wrap().gap_1().id("toolbar");
        // Buttons GTK's slot list has no name for ride after the ordered
        // ones, as they did before customization could move them.
        let mut extra = div().h_flex().flex_wrap().gap_1();
        // GTK's Customize Toolbar decides which buttons show and in what
        // order; every slot now has a button to place.
        let mut placed: Vec<(crate::settings::ToolbarSlot, gpui_kit::AnyElement)> = replies
            .into_iter()
            .map(|(slot, button)| (slot, button.into_any_element()))
            .collect();
        // Edit Draft takes the replies' place over a draft: a draft has
        // nobody to answer, only itself to open.
        if self.open.is_some() && showing_draft {
            placed.push((
                crate::settings::ToolbarSlot::Edit,
                Button::new("toolbar-edit")
                    .primary()
                    .label(gettext("Edit Draft"))
                    .on_click(cx.listener(|this, _, _, cx| this.edit_open_draft(cx)))
                    .into_any_element(),
            ));
        }
        placed.push((crate::settings::ToolbarSlot::Archive, archive.into_any_element()));
        placed.push((crate::settings::ToolbarSlot::Trash, trash.into_any_element()));
        if !reader_narrow {
            placed.push((crate::settings::ToolbarSlot::Junk, junk.into_any_element()));
            if let Some((account_id, sender, shown)) = blockable.clone() {
                let block = Button::new("toolbar-block")
                    .label(gettext("Block Sender…"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.ask_block(account_id, sender.clone(), shown.clone(), cx);
                    }));
                extra = extra.child(block);
                if let Some((account_id, from, choices, true)) = categorize_from.clone() {
                    let weak = cx.entity().downgrade();
                    let categorize = Button::new("toolbar-categorize")
                        .label(gettext("Categorize Sender"))
                        .dropdown_menu(categorize_menu_builder(
                            weak, account_id, from, choices,
                        ));
                    extra = extra.child(categorize);
                }
            }
            // Labels work on the list's selection, which a window of its
            // own does not have.
            if !self.detached {
                placed.push((crate::settings::ToolbarSlot::Labels, labels.into_any_element()));
                if more.keeps_tags {
                    placed.push((crate::settings::ToolbarSlot::Tags, tags.into_any_element()));
                }
            }
            placed.push((crate::settings::ToolbarSlot::Read, read.into_any_element()));
            placed.push((crate::settings::ToolbarSlot::Flag, flag.into_any_element()));
            placed.push((crate::settings::ToolbarSlot::Source, source.into_any_element()));
            placed.push((crate::settings::ToolbarSlot::Print, print.into_any_element()));
        }
        // The saved order decides which of them show and where.
        for slot in self.toolbar_slots() {
            if let Some(at) = placed.iter().position(|(s, _)| *s == slot) {
                let (_, button) = placed.remove(at);
                toolbar = toolbar.child(button);
            }
        }
        let toolbar = toolbar
            .child(extra)
            .child(remind)
            .child(undo)
            .child(find_button)
            .child(text_size_button);
        let toolbar = match more_actions {
            Some(more) => toolbar.child(more),
            None => toolbar,
        };
        // A pane that holds no conversation draws no buttons, as GTK's
        // header empties with nothing open.
        if self.open.is_some() || !empty {
            reader_pane = reader_pane.child(toolbar);
        }
        // GTK's bar over a message whose pictures were held back.
        let blocked = self.bridge.settings().remote_images
            == crate::settings::RemoteImages::Ask
            && self.bodies.iter().any(|body| {
                body.html.is_some()
                    && !crate::images::allowed(&self.image_senders, body.sender.as_deref())
            });
        if blocked {
            let weak = cx.entity().downgrade();
            reader_pane = reader_pane.child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(cx.theme().colors.accent)
                    .child(
                        UiLabel::new(gettext("Pictures from the network are held back."))
                            .id("images-blocked-line")
                        .text_size(rems(0.85))
                        .text_color(cx.theme().colors.accent_foreground),
                    )
                    .child(
                        Button::new("images-load")
                            .compact()
                            .label(gettext("Load Images"))
                            .on_click(move |_, _, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    let sender = this
                                        .bodies
                                        .iter()
                                        .find_map(|body| body.sender.clone());
                                    this.image_offer = sender.map(|from| {
                                        let domain = crate::images::domain_of(&from)
                                            .map(str::to_string);
                                        (from, domain)
                                    });
                                    cx.notify();
                                });
                            }),
                    ),
            );
        }
        if let Some(find) = &self.find {
            // The find bar: an entry, the count in GTK's words, and the
            // two arrows, over the open conversation.
            let previous = Button::new("find-prev")
                .label(gettext("Previous Match"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.find_step(false, cx);
                }));
            let next = Button::new("find-next")
                .label(gettext("Next Match"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.find_step(true, cx);
                }));
            let close = Button::new("find-close")
                .label(gettext("Close"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_find(cx);
                }));
            reader_pane = reader_pane.child(
                div()
                    .h_flex()
                    .gap_1()
                    .items_center()
                    .id("find-bar")
                    .child(Input::new(&find.entry).cleanable(true).id("find-entry"))
                    .child(UiLabel::new(find.place.label()).id("find-count"))
                    .child(previous)
                    .child(next)
                    .child(close),
            );
        }
        if let Some(toast) = &self.toast {
            reader_pane = reader_pane.child(UiLabel::new(toast.as_str()).id("toast"));
        }
        if let Some(error) = &self.error {
            reader_pane =
                reader_pane.child(UiLabel::new(error.as_str()).id("reader-error"));
        }
        if let Some((_, _, at)) = &self.pending_send {
            // The Undo Send pill: the time left, rounded up to the second,
            // and the way to call the message back.
            let left = (*at - mailrs_sync::now_millis()).max(0);
            let undo = cx.entity().downgrade();
            reader_pane = reader_pane.child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .id("undo-send-pill")
                    .child(
                        UiLabel::new(crate::ui::window::undo_send::countdown(left))
                            .id("undo-send-count"),
                    )
                    .child(
                        Button::new("undo-send")
                            .compact()
                            .label(gettext("Undo Send"))
                            .on_click(move |_, _, cx| {
                                let _ = undo.update(cx, |this, cx| this.undo_send(cx));
                            }),
                    ),
            );
        }
        if let Some((index, way)) = self.unsubscribe_way() {
            let strip = div()
                .h_flex()
                .gap_2()
                .items_center()
                .id("unsubscribe-strip")
                .child(UiLabel::new(gettext("This message is from a mailing list")))
                .child(
                    Button::new("unsubscribe-open")
                        .label(match &way {
                            mailrs_sync::Unsubscribe::OneClick(_) => {
                                gettext("Unsubscribe")
                            }
                            _ => gettext("Unsubscribe…"),
                        })
                        .on_click({
                            let weak = cx.entity().downgrade();
                            move |_: &gpui_kit::ClickEvent,
                                  _: &mut gpui_kit::Window,
                                  cx: &mut gpui_kit::App| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.ask_unsubscribe(index, cx);
                                });
                            }
                        }),
                );
            reader_pane = reader_pane.child(strip);
        }
        let mut reader_messages = div().v_flex().gap_1().id("reader-messages");
        if self.bodies.is_empty() {
            let empty = match self.open {
                Some(_) => gettext("No Preview"),
                None => gettext("No thread selected"),
            };
            reader_messages = reader_messages.child(UiLabel::new(empty).id("reader-empty"));
        } else {
            let from_label = gettext("From");
            let subject_label = gettext("Subject");
            let weak = cx.entity().downgrade();
            for (index, body) in self.bodies.iter().enumerate() {
                // The sender and subject fold the message: GTK's reader
                // closes a message from its header, and so does this one.
                let toggled = body.id.clone();
                let lines = div()
                    .id(format!("reader-who-{index}"))
                    .v_flex()
                    .flex_1()
                    .cursor_pointer()
                    // The reading text size scales the message lines and
                    // the body, the way the web view's own zoom scales an
                    // HTML body.
                    .child(
                        UiLabel::new(format!("{}: {}", from_label, body.from))
                            .id(format!("reader-from-{index}"))
                            .text_size(rems(reader_zoom))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD),
                    )
                    .child(
                        UiLabel::new(format!("{}: {}", subject_label, body.subject))
                            .id(format!("reader-subject-{index}"))
                            .text_size(rems(reader_zoom))
                            .text_color(cx.theme().colors.muted_foreground),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.collapsed.remove(&toggled) {
                            this.collapsed.insert(toggled.clone());
                        }
                        cx.notify();
                    }));
                let mut header = div().h_flex().gap_1().child(lines);
                if body.at > 0 {
                    let when = crate::format::relative_date(body.at, chrono::Local::now());
                    header = header.child(
                        UiLabel::new(when)
                            .id(format!("reader-time-{index}"))
                            .text_size(rems(0.8))
                            .text_color(cx.theme().colors.muted_foreground),
                    );
                }
                if let Some((heading, entries)) = self.message_menu(index) {
                    let weak = weak.clone();
                    header = header.child(
                        Button::new(format!("message-more-{index}"))
                            .ghost()
                            .compact()
                            .icon(IconName::Ellipsis)
                            .label("⋯")
                            .accessibility_label(gettext("More Actions"))
                            .dropdown_menu(move |mut menu, window, cx| {
                                menu = menu.label(heading.clone());
                                let mut first = true;
                                for group in &entries {
                                    if !first {
                                        menu = menu.separator();
                                    }
                                    first = false;
                                    for (item, op) in group {
                                        if let MessageOp::FlagColor { target } = op.clone() {
                                            let menu_weak = weak.clone();
                                            let mut colors = menu;
                                            colors = colors.submenu(
                                                item.label(),
                                                window,
                                                cx,
                                                move |submenu, _, _| {
                                                    let mut submenu = submenu;
                                                    for color in FlagColor::ALL {
                                                        let (menu_weak, target) =
                                                            (menu_weak.clone(), target.clone());
                                                        submenu = submenu.item(
                                                            PopupMenuItem::new(color.name())
                                                                .on_click(move |_, _, cx| {
                                                                    let (target, color) =
                                                                        (target.clone(), color);
                                                                    let _ = menu_weak.update(
                                                                        cx,
                                                                        move |this, cx| {
                                                                            this.run_targets(
                                                                                vec![target],
                                                                                MailAction::Flag(
                                                                                    Some(color),
                                                                                ),
                                                                                cx,
                                                                            );
                                                                        },
                                                                    );
                                                                }),
                                                        );
                                                    }
                                                    let (menu_weak, target) =
                                                        (menu_weak.clone(), target.clone());
                                                    submenu.separator().item(
                                                        PopupMenuItem::new(gettext("Clear Flag"))
                                                            .on_click(move |_, _, cx| {
                                                                let target = target.clone();
                                                                let _ = menu_weak.update(
                                                                    cx,
                                                                    move |this, cx| {
                                                                        this.run_targets(
                                                                            vec![target],
                                                                            MailAction::Flag(None),
                                                                            cx,
                                                                        );
                                                                    },
                                                                );
                                                            }),
                                                    )
                                                },
                                            );
                                            menu = colors;
                                            continue;
                                        }
                                        if let MessageOp::File {
                                            target,
                                            rows,
                                            applied,
                                        } = op.clone()
                                        {
                                            let menu_weak = weak.clone();
                                            let mut filing = menu;
                                            filing = filing.submenu(
                                                item.label(),
                                                window,
                                                cx,
                                                move |submenu, _, _| {
                                                    let mut submenu = submenu;
                                                    if rows.is_empty() {
                                                        return submenu.item(PopupMenuItem::new(
                                                            crate::offered::Filing::Labels
                                                                .none_yet(),
                                                        ));
                                                    }
                                                    for row in &rows {
                                                        let ticked =
                                                            applied.contains(&row.id);
                                                        let tick = match ticked {
                                                            true => "\u{2713} ",
                                                            false => "",
                                                        };
                                                        let name = format!(
                                                            "{tick}{}",
                                                            shown_label_name(&row.name)
                                                        );
                                                        // GTK's dot in the label's own
                                                        // colour,Kit's plain item has
                                                        // nowhere to put it.
                                                        let dot = row.color.clone();
                                                        let label = name.clone();
                                                        let (menu_weak, target, id) = (
                                                            menu_weak.clone(),
                                                            target.clone(),
                                                            row.id.clone(),
                                                        );
                                                        submenu = submenu.item(
                                                            PopupMenuItem::element(
                                                                move |_, _| {
                                                                    div()
                                                                        .h_flex()
                                                                        .gap_1p5()
                                                                        .items_center()
                                                                        .child(
                                                                            div()
                                                                                .size(px(8.))
                                                                                .rounded_full()
                                                                                .bg(gpui_kit::rgb(
                                                                                    parse_hex_color(
                                                                                        dot.as_deref()
                                                                                            .unwrap_or(
                                                                                                "",
                                                                                            ),
                                                                                    ),
                                                                                )),
                                                                        )
                                                                        .child(UiLabel::new(
                                                                            label.clone(),
                                                                        ))
                                                                },
                                                            )
                                                            .accessibility_label(name)
                                                            .on_click(
                                                                move |_, _, cx| {
                                                                    let triage = match ticked {
                                                                        true => TriageAction::RemoveLabel(
                                                                            id.clone(),
                                                                        ),
                                                                        false => TriageAction::AddLabel(
                                                                            id.clone(),
                                                                        ),
                                                                    };
                                                                    let target =
                                                                        target.clone();
                                                                    let _ = menu_weak.update(
                                                                        cx,
                                                                        move |this, cx| {
                                                                            this.run_targets(
                                                                                vec![target],
                                                                                MailAction::Triage(
                                                                                    triage,
                                                                                ),
                                                                                cx,
                                                                            );
                                                                        },
                                                                    );
                                                                },
                                                            ),
                                                        );
                                                    }
                                                    submenu
                                                },
                                            );
                                            menu = filing;
                                            continue;
                                        }
                                        let entry = match op.clone() {
                                            MessageOp::Erase { target } => {
                                                let weak = weak.clone();
                                                PopupMenuItem::new(item.label()).on_click(
                                                    move |_, _, cx| {
                                                        let target = target.clone();
                                                        let _ = weak.update(cx, move |this, cx| {
                                                            this.ask_erase(target, cx);
                                                        });
                                                    },
                                                )
                                            }
                                            MessageOp::FlagColor { .. } => continue,
                                            MessageOp::File { .. } => continue,
                                            MessageOp::Compose { target, kind } => {
                                                let (weak, target, title) = (
                                                    weak.clone(),
                                                    target.clone(),
                                                    item.label().to_string(),
                                                );
                                                PopupMenuItem::new(item.label()).on_click(
                                                    move |_, _, cx| {
                                                        let (target, title) =
                                                            (target.clone(), title.clone());
                                                        let _ = weak.update(
                                                            cx,
                                                            move |this, cx| {
                                                                this.open_compose(
                                                                    target, kind, title, cx,
                                                                );
                                                            },
                                                        );
                                                    },
                                                )
                                            }
                                            MessageOp::Act { target, action } => {
                                                let (weak, target, action) = (
                                                    weak.clone(),
                                                    target.clone(),
                                                    action.clone(),
                                                );
                                                PopupMenuItem::new(item.label()).on_click(
                                                    move |_, _, cx| {
                                                        let (target, action) =
                                                            (target.clone(), action.clone());
                                                        let _ = weak.update(
                                                            cx,
                                                            move |this, cx| {
                                                                this.run_targets(
                                                                    vec![target],
                                                                    action,
                                                                    cx,
                                                                );
                                                            },
                                                        );
                                                    },
                                                )
                                            }
                                            MessageOp::Export { target, name } => {
                                                let (weak, target, name) = (
                                                    weak.clone(),
                                                    target.clone(),
                                                    name.clone(),
                                                );
                                                PopupMenuItem::new(item.label()).on_click(
                                                    move |_, _, cx| {
                                                        let (target, name) =
                                                            (target.clone(), name.clone());
                                                        let _ = weak.update(cx, move |this, cx| {
                                                            this.export_message(target, name, cx);
                                                        });
                                                    },
                                                )
                                            }
                                            MessageOp::Copy { text, toast } => {
                                                let copied = {
                                                    let (weak, text, toast) = (
                                                        weak.clone(),
                                                        text.clone(),
                                                        toast.clone(),
                                                    );
                                                    move |_: &gpui_kit::ClickEvent,
                                                          _: &mut gpui_kit::Window,
                                                          cx: &mut gpui_kit::App| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(text.clone()),
                                                        );
                                                        let toast = toast.clone();
                                                        let _ = weak.update(cx, move |this, cx| {
                                                            this.toast = Some(toast);
                                                            cx.notify();
                                                        });
                                                    }
                                                };
                                                PopupMenuItem::new(item.label()).on_click(copied)
                                            }
                                        };
                                        menu = menu.item(entry);
                                    }
                                }
                                menu
                            }),
                    );
                }
                // Details opens the header's own table, the way the
                // page's `<details>` opens for GTK.
                let shown = self.details.contains(&body.id);
                let toggled = body.id.clone();
                header = header.child(
                    Button::new(format!("reader-details-{index}"))
                        .ghost()
                        .compact()
                        .label(gettext("Details"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.details.remove(&toggled) {
                                this.details.insert(toggled.clone());
                            }
                            cx.notify();
                        })),
                );
                // GTK separates the messages with a hairline; the first
                // one starts under the reader's own heading.
                if index > 0 {
                    header = header
                        .pt_3()
                        .border_t_1()
                        .border_color(cx.theme().colors.border);
                }
                reader_messages = reader_messages.child(header);
                // A folded message keeps its header and nothing under it.
                if self.collapsed.contains(&body.id) {
                    continue;
                }
                if shown {
                    let mut rows = div().v_flex().gap_1().id(format!("reader-details-rows-{index}"));
                    for (name, value) in details_rows(body) {
                        rows = rows.child(
                            div()
                                .h_flex()
                                .gap_2()
                                .items_start()
                                .child(
                                    UiLabel::new(name.clone())
                                        .id(format!("detail-name-{index}-{name}")),
                                )
                                .child(
                                    UiLabel::new(value)
                                        .id(format!("detail-value-{index}-{name}"))
                                        .text_size(rems(reader_zoom)),
                                ),
                        );
                    }
                    reader_messages = reader_messages.child(rows);
                }
                if let Some(opened) = body.invitation.clone() {
                    // The invitation strip: the event's title and when, the
                    // three answers in the card's order with the given one
                    // filled, and what was already said.
                    let invitation = &opened.invitation;
                    let mut strip = div()
                        .v_flex()
                        .gap_1()
                        .id(format!("invitation-{index}"))
                        .child(
                            UiLabel::new(invitation.summary.clone())
                                .id(format!("invitation-title-{index}")),
                        );
                    if let Some(when) = &invitation.when {
                        strip = strip.child(
                            UiLabel::new(crate::format::event_when(
                                when,
                                chrono::Local::now(),
                            ))
                            .id(format!("invitation-when-{index}")),
                        );
                    }
                    let mut answers = div().h_flex().gap_1().id(format!("invitation-answers-{index}"));
                    // Yes, Maybe, No: the card's order, not ALL's.
                    for answer in [
                        mailrs_domain::invitation::Answer::Yes,
                        mailrs_domain::invitation::Answer::Maybe,
                        mailrs_domain::invitation::Answer::No,
                    ] {
                        let mut button =
                            Button::new(format!("invitation-answer-{index}-{answer:?}"))
                                .label(answer.label());
                        if opened.answer == Some(answer) {
                            button = button.primary();
                        }
                        button = button.on_click(cx.listener(move |this, _, _, cx| {
                            this.answer_invitation(index, answer, cx);
                            cx.notify();
                        }));
                        answers = answers.child(button);
                    }
                    strip = strip.child(answers);
                    if let Some(said) = opened.answer {
                        strip = strip.child(
                            UiLabel::new(said.said()).id(format!("invitation-said-{index}")),
                        );
                    }
                    reader_messages = reader_messages.child(strip);
                }
                if let Some(mark) = body.protection.clone() {

                    // The protection card: one line for what happened, one
                    // for how much it is worth, in the engine's own words.
                    let mut lines = div().v_flex().child(
                        UiLabel::new(mark.title).id(format!("protection-title-{index}")),
                    );
                    if let Some(detail) = mark.detail {
                        lines = lines.child(
                            UiLabel::new(detail).id(format!("protection-detail-{index}")),
                        );
                    }
                    reader_messages = reader_messages.child(
                        div()
                            .h_flex()
                            .gap_2()
                            .items_start()
                            .id(format!("protection-{index}"))
                            .child(
                                UiLabel::new(tone_name(mark.tone))
                                    .id(format!("protection-tone-{index}")),
                            )
                            .child(lines),
                    );
                }
                match &body.html {
                    // Every message on macOS is a page, plain ones through
                    // the text renderer, so links and quoted lines work the
                    // same in both kinds.
                    #[cfg(target_os = "macos")]
                    _ => {
                        let view = self.views.get(&index).expect("built above");
                        // The page measured itself; a view that has not
                        // answered yet stands at the old fixed height.
                        let height = self.view_heights.get(&index).copied().unwrap_or(600.)
                            * reader_zoom;
                        reader_messages =
                            reader_messages.child(div().h(px(height)).child(view.clone()));
                    }
                    #[cfg(not(target_os = "macos"))]
                    Some(html) => {
                        // Cleaned the same way; without a scheme to serve
                        // them on, a body's `cid:` pictures stay unfetched.
                        let page = crate::sanitize::sanitize_html(html, None);
                        reader_messages = reader_messages.child(
                            TextView::html(format!("reader-body-{index}"), page)
                                .image_source(block_remote_images)
                                .on_link_click(|url, _, _, cx| {
                                    if let Some(target) = external_target(url) {
                                        open_external(target);
                                    }
                                    cx.stop_propagation();
                                })
                                .link_tooltip(|url, _, cx| cx.new(|_| LinkTip(url.clone())).into()),
                        );
                    }
                    #[cfg(not(target_os = "macos"))]
                    None => {
                        reader_messages = reader_messages.child(
                            UiLabel::new(body.text.as_str())
                                .id(format!("reader-text-{index}"))
                                .text_size(rems(reader_zoom)),
                        );
                    }
                }
                // The files the message carries, named and sized the way
                // GTK's attachment strip names them, with Save As… on each
                // and Save All when a message lists more than one. The
                // strip takes `body.strip`, so a picture the body draws
                // has no row here, as GTK leaves it out.
                let listed = &body.strip;
                if !listed.is_empty() {
                    let target = self.open.clone().map(|(account_id, thread_id)| {
                        mailrs_domain::Target {
                            account_id,
                            thread_id,
                            message_id: Some(body.id.clone()),
                        }
                    });
                    let count = listed.len();
                    let heading = fill_plural(
                        "{count} attachment",
                        "{count} attachments",
                        count,
                        &[("count", &count.to_string())],
                    );
                    let mut strip = div()
                        .v_flex()
                        .gap_1()
                        .id(format!("reader-files-{index}"))
                        .child(
                            UiLabel::new(heading.clone())
                                .id(format!("reader-files-heading-{index}"))
                                .text_size(rems(reader_zoom * 0.85))
                                .text_color(cx.theme().colors.muted_foreground),
                        );
                    let mut rows = div()
                        .v_flex()
                        .gap_1()
                        .id(format!("reader-files-list-{index}"))
                        .role(Role::List)
                        .aria_label(heading);
                    for file in listed {
                        let line = format!(
                            "{} · {}",
                            file.filename,
                            crate::format::human_size(file.size)
                        );
                        // GTK puts a small copy of a picture beside its
                        // name; the bytes come once per file, and the row
                        // reads as its name and size while they travel.
                        let picture = match target.as_ref() {
                            Some(target) => strip_thumbnail(
                                &mut self.thumbnails,
                                &self.bridge,
                                target.account_id,
                                &body.id,
                                file,
                                cx,
                            ),
                            None => None,
                        };
                        let mut name_row = div()
                            .id(format!("reader-file-{index}-{}", file.part_id))
                            .h_flex()
                            .items_center()
                            .gap_2();
                        if let Some(picture) = picture {
                            name_row = name_row.child(
                                img(ImageSource::Image(picture))
                                    .size(px(THUMBNAIL_EDGE))
                                    .flex_shrink_0()
                                    .rounded(px(5.))
                                    .object_fit(gpui_kit::ObjectFit::Cover)
                                    .with_fallback(|| div().into_any_element()),
                            );
                        }
                        name_row = name_row.child(
                            UiLabel::new(line)
                                .id(format!("reader-file-name-{index}-{}", file.part_id))
                                .text_size(rems(reader_zoom)),
                        );
                        if let (Some(target), Some(attachment_id)) =
                            (target.clone(), file.attachment_id.clone())
                        {
                            let (weak, name, mime_type) = (
                                weak.clone(),
                                file.filename.clone(),
                                file.mime_type.clone(),
                            );
                            name_row = name_row.cursor_pointer().on_click(move |_, _, cx| {
                                let (target, attachment_id, name, mime_type) = (
                                    target.clone(),
                                    attachment_id.clone(),
                                    name.clone(),
                                    mime_type.clone(),
                                );
                                let _ = weak.update(cx, move |this, cx| {
                                    this.quick_look(target, attachment_id, name, mime_type, cx);
                                });
                            });
                        }
                        let mut row = div()
                            .id(format!("reader-file-row-{index}-{}", file.part_id))
                            .role(Role::ListItem)
                            .h_flex()
                            .items_center()
                            .gap_2()
                            .child(name_row);
                        if let (Some(target), Some(attachment_id)) =
                            (target.clone(), file.attachment_id.clone())
                        {
                            let (weak, name) = (weak.clone(), file.filename.clone());
                            row = row.child(
                                Button::new(format!("save-file-{index}-{}", file.part_id))
                                    .ghost()
                                    .compact()
                                    .label(gettext("Save As…"))
                                    .on_click(move |_, _, cx| {
                                        let (target, attachment_id, name) = (
                                            target.clone(),
                                            attachment_id.clone(),
                                            name.clone(),
                                        );
                                        let _ = weak.update(cx, move |this, cx| {
                                            this.save_attachment(
                                                target,
                                                attachment_id,
                                                name,
                                                cx,
                                            );
                                        });
                                    }),
                            );
                        }
                        rows = rows.child(row);
                    }
                    if count > 1
                        && let Some(target) = target.clone()
                    {
                        let all = fill_plural(
                            "Save All ({count})",
                            "Save All ({count})",
                            count,
                            &[("count", &count.to_string())],
                        );
                        let attachments = listed.clone();
                        let weak = weak.clone();
                        rows = rows.child(
                            Button::new(format!("save-all-{index}"))
                                .ghost()
                                .compact()
                                .label(all)
                                .on_click(move |_, _, cx| {
                                    let (target, attachments) =
                                        (target.clone(), attachments.clone());
                                    let weak = weak.clone();
                                    let _ = weak.update(cx, move |this, cx| {
                                        this.save_all_attachments(target, attachments, cx);
                                    });
                                }),
                        );
                    }
                    strip = strip.child(rows);
                    reader_messages = reader_messages.child(strip);
                }
            }
        }

        // The column scrolls itself rather than through the scrollable
        // wrapper, so Page Up and Page Down and a new thread have a place
        // to move; the bar beside it is the same bar.
        use gpui_kit::component::scroll::Scrollbar;
        reader_pane = reader_pane.child(
            div()
                .relative()
                .flex_1()
                .min_h(px(0.))
                .child(
                    div()
                        .id("reader-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.reader_scroll)
                        .child(reader_messages),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(0.))
                        .right(px(0.))
                        .bottom(px(0.))
                        .w(px(10.))
                        .child(Scrollbar::vertical(&self.reader_scroll)),
                ),
        );
        // The window's keys reach the mail actions from here. A field
        // keeps its own keys first and they bubble on.
        if !self.focused_once {
            self.focused_once = true;
            window.focus(&self.focus, cx);
        }
        let weak = cx.entity().downgrade();
        // One screen at a time when the window is too narrow for three:
        // the list first, the reader after a row opens it.
        let width = f32::from(window.viewport_size().width);
        let narrow = width < 900.0;
        // A page that takes the room the list and reader had: contacts or
        // the calendar. Built before the dividers, which borrow the context
        // for their keys.
        let page: Option<gpui_kit::AnyElement> =
            match (self.detached, self.contacts_view.is_some(), self.calendar_open) {
                (false, true, _) => Some(self.contacts_pane(cx).into_any_element()),
                (false, false, true) => Some(self.calendar_view(cx).into_any_element()),
                _ => None,
            };
        // GTK's first-run page takes the window until the store holds an
        // account; a window of its own never shows it. Built here, where
        // the context can still be borrowed mutably, as the dividers below
        // hold it.
        let first_run = !self.detached && self.shows_first_run();
        let first_page = first_run.then(|| self.first_account_page(cx));
        // The dividers between the columns: dragging one widens the
        // column before it, inside the bounds MailColumn keeps, and the
        // width is saved when the button comes up.
        let divider = |column: crate::settings::MailColumn| {
            let id = match column {
                crate::settings::MailColumn::Mailboxes => "divider-mailboxes",
                crate::settings::MailColumn::Messages => "divider-messages",
            };
            let focus = match column {
                crate::settings::MailColumn::Mailboxes => self.mailboxes_divider.clone(),
                crate::settings::MailColumn::Messages => self.messages_divider.clone(),
            };
            div()
                .id(id)
                .track_focus(&focus)
                .w(px(6.))
                .h_full()
                .cursor_col_resize()
                // The arrows step the width and Home and End reach the
                // bounds, as GTK's dividers do once focused.
                .on_key_down(cx.listener(
                    move |this, event: &gpui_kit::KeyDownEvent, _, cx| {
                        let modifiers = &event.keystroke.modifiers;
                        if modifiers.shift || modifiers.control || modifiers.alt || modifiers.platform
                        {
                            return;
                        }
                        let (low, high) = column.limits();
                        let width = match column {
                            crate::settings::MailColumn::Mailboxes => this.sidebar_width,
                            crate::settings::MailColumn::Messages => this.list_width,
                        };
                        let next = match event.keystroke.key.as_str() {
                            "left" => Some(width - 12.),
                            "right" => Some(width + 12.),
                            "home" => Some(low as f32),
                            "end" => Some(high as f32),
                            _ => None,
                        };
                        let Some(next) = next else { return };
                        let next = next.clamp(low as f32, high as f32);
                        match column {
                            crate::settings::MailColumn::Mailboxes => this.sidebar_width = next,
                            crate::settings::MailColumn::Messages => this.list_width = next,
                        }
                        this.save_column_width(column, next, cx);
                        cx.notify();
                    },
                ))
                .on_mouse_down(
                    gpui_kit::MouseButton::Left,
                    cx.listener(move |this, event: &gpui_kit::MouseDownEvent, _, cx| {
                        let width = match column {
                            crate::settings::MailColumn::Mailboxes => this.sidebar_width,
                            crate::settings::MailColumn::Messages => this.list_width,
                        };
                        this.dragging = Some((column, f32::from(event.position.x), width));
                        cx.notify();
                    }),
                )
        };
        // Cmd+B puts the sidebar away in GTK; what it names steps aside
        // with it, and a window of its own never had one.
        let very_narrow = narrow && width < 640.0;
        // `narrow_reader` only decides the layout in a narrow window; a row
        // opened in a wide one keeps the three columns.
        let one_screen = narrow && self.narrow_reader;
        let show_sidebar =
            !first_run && !self.detached && !one_screen && !very_narrow && !self.sidebar_hidden;
        let mut content = div().h_flex().size_full().gap_2();
        content = match first_page {
            Some(first) => content.child(first),
            None => match (narrow, self.narrow_reader) {
                // The contacts or calendar page takes the room the list and
                // reader had.
                (_, _) if page.is_some() => content.child(page.expect("just checked")),
                // A window of its own shows the conversation and nothing else.
                (_, _) if self.detached => content.child(reader_pane),
                (true, true) => content.child(reader_pane),
                // Very narrow: the mailbox list would leave the rows a strip,
                // so the list stands alone and the sidebar waits for Back.
                (true, false) if very_narrow => content.child(message_pane),
                (true, false) => content.child(message_pane),
                (false, _) => content
                    .child(message_pane)
                    .child(divider(crate::settings::MailColumn::Messages))
                    .child(reader_pane),
            },
        };
        // A different id per shape: the panes' children change when the
        // sidebar comes and goes, and a fresh element keeps the layout from
        // being reused across the two.
        let mut panes = div()
            .h_flex()
            .size_full()
            .gap_2()
            .p_2()
            .id(if show_sidebar { "panes-with-sidebar" } else { "panes-alone" });
        if show_sidebar {
            panes = panes
                .child(mailbox_pane)
                .child(divider(crate::settings::MailColumn::Mailboxes));
        }
        let panes = panes.child(content);
        let panes = panes
            .on_mouse_move(cx.listener(
                |this, event: &gpui_kit::MouseMoveEvent, _, cx| {
                    let Some((column, from, start)) = this.dragging else {
                        return;
                    };
                    if event.pressed_button != Some(gpui_kit::MouseButton::Left) {
                        return;
                    }
                    let (low, high) = column.limits();
                    let width =
                        (start + (f32::from(event.position.x) - from)).clamp(low as f32, high as f32);
                    match column {
                        crate::settings::MailColumn::Mailboxes => this.sidebar_width = width,
                        crate::settings::MailColumn::Messages => this.list_width = width,
                    }
                    cx.notify();
                },
            ))
            .on_mouse_up(gpui_kit::MouseButton::Left, cx.listener(
                |this, _event: &gpui_kit::MouseUpEvent, _, cx| {
                    let Some((column, _, _)) = this.dragging.take() else {
                        return;
                    };
                    let width = match column {
                        crate::settings::MailColumn::Mailboxes => this.sidebar_width,
                        crate::settings::MailColumn::Messages => this.list_width,
                    };
                    this.save_column_width(column, width, cx);
                    cx.notify();
                },
            ))
            .track_focus(&self.focus)
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                let secondary = event.keystroke.modifiers.secondary(cx);
                let handled = match (secondary, event.keystroke.key.as_str()) {
                    (true, "n") if event.keystroke.modifiers.shift => {
                        let _ = weak.update(cx, |this, cx| this.check_for_mail(cx));
                        true
                    }
                    (true, "n") => {
                        let _ = weak.update(cx, |this, cx| this.new_message(cx));
                        true
                    }
                    // F5 checks for mail, or refreshes the calendar page
                    // the way GTK's calendar key table does.
                    (false, "f5") => {
                        let _ = weak.update(cx, |this, cx| {
                            if this.calendar_open {
                                this.load_calendar(cx);
                            } else {
                                this.check_for_mail(cx);
                            }
                            true
                        });
                        true
                    }
                    (true, "r") => {
                        let _ = weak.update(cx, |this, cx| {
                            if this.calendar_open {
                                this.load_calendar(cx);
                            } else {
                                this.reply_from_keyboard(crate::compose::ReplyKind::Reply, cx);
                            }
                            true
                        });
                        true
                    }
                    (true, "f") => {
                        let _ = weak.update(cx, |this, cx| this.open_find(window, cx));
                        true
                    }
                    (true, "o") if event.keystroke.modifiers.shift => {
                        let _ = weak.update(cx, |this, cx| this.open_mail_file(cx));
                        true
                    }
                    (true, "o") => {
                        let _ = weak.update(cx, |this, cx| this.open_detached_window(cx));
                        true
                    }
                    // Cmd+S saves the rule form from anywhere inside it,
                    // the way a desktop dialog keeps Save on the keyboard.
                    // A plain closure: a listener holding this while
                    // updating it panics the entity map.
                    (true, "s") => weak
                        .update(cx, |this, cx| {
                            if this.rule_form.is_some() {
                                this.save_rule_form(cx);
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false),
                    
                    (true, "u") if event.keystroke.modifiers.alt => {
                        let _ = weak.update(cx, |this, cx| this.open_source_window(cx));
                        true
                    }
                    // The conversation's own window closes on Cmd+W, the
                    // way GTK's does; the main window keeps the key.
                    (true, "w")
                        if weak
                            .update(cx, |this, _| this.detached)
                            .unwrap_or(false) =>
                    {
                        window.remove_window();
                        true
                    }
                    (false, "pageup") => weak
                        .update(cx, |this, cx| this.scroll_reader(-0.9, cx))
                        .unwrap_or(false),
                    (false, "pagedown") => weak
                        .update(cx, |this, cx| this.scroll_reader(0.9, cx))
                        .unwrap_or(false),
                    (false, "down") => weak
                        .update(cx, |this, cx| this.move_selection(1, window, cx))
                        .unwrap_or(false),
                    (false, "up") => weak
                        .update(cx, |this, cx| this.move_selection(-1, window, cx))
                        .unwrap_or(false),
                    // Shift+F10 and the Menu key open the menu of the
                    // row that has the keyboard: a sidebar row's own, or
                    // the selected conversation's, the way GTK's lists
                    // answer the same keys.
                    (false, "f10") if event.keystroke.modifiers.shift => weak
                        .update(cx, |this, cx| {
                            this.open_sidebar_menu_from_keys(window, cx)
                                || this.open_row_menu(window, cx)
                        })
                        .unwrap_or(false),
                    (false, "menu") => weak
                        .update(cx, |this, cx| {
                            this.open_sidebar_menu_from_keys(window, cx)
                                || this.open_row_menu(window, cx)
                        })
                        .unwrap_or(false),
                    (false, "escape") => weak
                        .update(cx, |this, cx| {
                            if this.find.is_some() {
                                this.close_find(cx);
                                true
                            } else if this.narrow_reader {
                                this.leave_narrow_reader(cx);
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false),
                    // Everything else GTK binds: the table lives in
                    // run_shortcut, so the keys and their words stay in
                    // one place.
                    _ => {
                        let key = event.keystroke.key.to_string();
                        let (shift, alt) = (
                            event.keystroke.modifiers.shift,
                            event.keystroke.modifiers.alt,
                        );
                        weak.update(cx, |this, cx| {
                            this.run_shortcut(&key, shift, alt, secondary, window, cx)
                        })
                        .unwrap_or(false)
                    }
                };
                if handled {
                    cx.stop_propagation();
                }
            });
        // The row menu the keys opened, drawn over the panes at the row
        // it acts on.
        let panes = match &self.row_menu {
            Some(row_menu) => panes.child(row_menu.layer(window)),
            None => panes,
        };
        // The sidebar row's menu, from its ⋯ button or from the keys on
        // the row.
        let panes = match &self.sidebar_menu {
            Some(sidebar_menu) => panes.child(sidebar_menu.layer(window)),
            None => panes,
        };
        if let Some(account_id) = self.new_label_in {
            // New Label, with the nesting hint in its entry: creating
            // applies the new label to the selection.
            let filing = crate::offered::Filing::of([self.bridge.offers(account_id)]);
            let entry = match self.new_label_entry.clone() {
                Some(entry) => entry,
                None => {
                    let entry = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(gettext("Name, or Parent/Name to nest it"))
                    });
                    entry.update(cx, |entry, cx| entry.focus(window, cx));
                    self.new_label_entry = Some(entry.clone());
                    entry
                }
            };
            let weak = cx.entity().downgrade();
            let close = weak.clone();
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .title(UiLabel::new(filing.new_heading()).id("new-label-heading"))
                            .description(
                                Input::new(&entry).cleanable(true).id("new-label-entry"),
                            )
                            .ok_text(gettext("Create"))
                            .on_ok(move |_, _, cx| {
                                let _ = weak.update(cx, |this, cx| this.create_label(cx));
                                true
                            })
                            .on_cancel(move |_, _, cx| {
                                let _ = close.update(cx, |this, cx| {
                                    this.new_label_in = None;
                                    cx.notify();
                                });
                                true
                            }),
                    ),
            );
        }
        if let Some(form) = self.label_form.as_ref() {
            let filing = crate::offered::Filing::of([self.bridge.offers(form.account_id)]);
            let renaming = form.renaming.is_some();
            let (heading, body, ok) = match renaming {
                true => (
                    filing.rename_heading(),
                    Some(filing.rename_body()),
                    gettext("Rename"),
                ),
                false => (filing.new_heading(), None, gettext("Create")),
            };
            let entry = form.entry.clone();
            let mut fields = div().v_flex().gap_2();
            if let Some(body) = body {
                fields = fields.child(UiLabel::new(body).id("label-form-body"));
            }
            fields = fields.child(Input::new(&entry).cleanable(true).id("label-form-entry"));
            let weak = cx.entity().downgrade();
            let close = weak.clone();
            return panes.child(
                dialog_layer().child(
                    AlertDialog::new(cx)
                        .confirm()
                        .title(UiLabel::new(heading).id("label-form-heading"))
                        .description(fields)
                        .ok_text(ok)
                        .on_ok(move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| this.save_label_form(cx));
                            true
                        })
                        .on_cancel(move |_, _, cx| {
                            let _ = close.update(cx, |this, cx| {
                                this.label_form = None;
                                cx.notify();
                            });
                            true
                        }),
                ),
            );
        }
        if let Some(gone) = self.label_delete.clone() {
            let account = self
                .accounts
                .iter()
                .find(|account| account.id == gone.account_id);
            let provider = account
                .map(|account| {
                    mailrs_discover::resolved_provider_name(account.provider_name())
                })
                .unwrap_or_default();
            let filing = crate::offered::Filing::of([self.bridge.offers(gone.account_id)]);
            let weak = cx.entity().downgrade();
            let close = weak.clone();
            return panes.child(
                dialog_layer().child(
                    AlertDialog::new(cx)
                        .confirm()
                        .title(
                            UiLabel::new(fill(
                                &gettext("Delete “{name}”?"),
                                &[("name", &gone.name)],
                            ))
                            .id("label-delete-heading"),
                        )
                        .description(
                            UiLabel::new(filing.delete_body(&provider))
                                .id("label-delete-body"),
                        )
                        .ok_text(gettext("Delete"))
                        // GTK deletes in red; the danger style is its twin.
                        .ok_variant(ButtonVariant::Danger)
                        .on_ok(move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| this.delete_label_now(cx));
                            true
                        })
                        .on_cancel(move |_, _, cx| {
                            let _ = close.update(cx, |this, cx| {
                                this.label_delete = None;
                                cx.notify();
                            });
                            true
                        }),
                ),
            );
        }
        if self
            .hidden_page
            .as_ref()
            .is_some_and(|page| page.note.is_none())
        {
            let note = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(gettext("Note (where it was given out)"))
            });
            if let Some(page) = self.hidden_page.as_mut() {
                page.note = Some(note);
            }
        }
        if let Some(page) = self.hidden_page.as_ref() {
            let close = cx.entity().downgrade();
            let mut list = div().v_flex().gap_1().max_h(px(360.)).overflow_y_scrollbar();
            if page.kept.is_empty() {
                list = list.child(
                    UiLabel::new(gettext("No hidden addresses here yet."))
                        .id("hidden-empty"),
                );
            }
            for (at, hidden) in page.kept.iter().enumerate() {
                let address = hidden.address.clone();
                let on = !hidden.active;
                let mut row = div()
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .id(format!("hidden-row-{at}"))
                    .child(
                        UiLabel::new(format!(
                            "{}{}",
                            match hidden.active {
                                true => "✓ ",
                                false => "  ",
                            },
                            hidden.address
                        ))
                        .id(format!("hidden-address-{at}")),
                    )
                    .child(
                        Button::new(format!("hidden-toggle-{at}"))
                            .ghost()
                            .compact()
                            .label(match hidden.active {
                                true => gettext("Turn Off"),
                                false => gettext("Turn On"),
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_hidden(address.clone(), on, cx);
                            })),
                    )
                    .child({
                        let gone = hidden.address.clone();
                        Button::new(format!("hidden-delete-{at}"))
                            .ghost()
                            .compact()
                            .label(gettext("Delete"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.delete_hidden(gone.clone(), cx);
                            }))
                    });
                if !hidden.note.trim().is_empty() {
                    row = row.child(
                        UiLabel::new(hidden.note.clone()).id(format!("hidden-note-{at}")),
                    );
                }
                list = list.child(row);
            }
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .show_cancel(false)
                            .width(px(520.))
                            .title(
                                UiLabel::new(gettext("Hide My Email"))
                                    .id("hidden-heading"),
                            )
                            .description(
                                div()
                                    .v_flex()
                                    .gap_2()
                                    .child(list)
                                    .child(
                                        div()
                                            .h_flex()
                                            .items_center()
                                            .gap_2()
                                            .child(div().flex_1().min_w_0().child(
                                                Input::new(
                                                    page.note
                                                        .as_ref()
                                                        .expect("note made above"),
                                                )
                                                .cleanable(true)
                                                .id("hidden-note"),
                                            ))
                                            .child(
                                                Button::new("hidden-new")
                                                    .compact()
                                                    .label(gettext("New Address"))
                                                    .on_click(cx.listener(
                                                        |this, _, _, cx| {
                                                            this.new_hidden(cx);
                                                        },
                                                    )),
                                            ),
                                    ),
                            )
                            .ok_text(gettext("Close"))
                            .on_ok(move |_, _, cx| {
                                let _ = close.update(cx, |this, cx| {
                                    this.hidden_page = None;
                                    cx.notify();
                                });
                                true
                            }),
                    ),
            );
        }
        if self.about {
            let close = cx.entity().downgrade();
            let colors = cx.theme().colors;
            let donate = Button::new("about-donate")
                .ghost()
                .compact()
                .label(gettext("Donate"))
                .on_click(move |_, _, _| {
                    open_external(crate::ui::about::DONATE_URL);
                });
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .width(px(420.))
                            .title(UiLabel::new(gettext("Penguin Mail")).id("about-heading"))
                            .description(
                                div()
                                    .v_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        UiLabel::new(fill(
                                            &gettext("Version {version}"),
                                            &[("version", env!("CARGO_PKG_VERSION"))],
                                        ))
                                        .id("about-version")
                                        .text_size(rems(0.85))
                                        .text_color(colors.muted_foreground),
                                    )
                                    .child(
                                        UiLabel::new(gettext(
                                            "Mail and calendar for Linux. Your mail stays on your computer.",
                                        ))
                                        .id("about-comments")
                                        .text_size(rems(0.9)),
                                    ),
                            )
                            .footer(
                                DialogFooter::new()
                                    .child(donate)
                                    .child(
                                        Button::new("about-close")
                                            .compact()
                                            .primary()
                                            .label(gettext("Close"))
                                            .on_click(move |_, _, cx| {
                                                let _ = close.update(cx, |this, cx| {
                                                    this.about = false;
                                                    cx.notify();
                                                });
                                            }),
                                    ),
                            ),
                    ),
            );
        }
        if self.shortcuts {
            let close = cx.entity().downgrade();
            let colors = cx.theme().colors;
            let mut rows = div().v_flex().gap_3();
            for (section_at, (section, entries)) in shortcuts().into_iter().enumerate() {
                let mut group = div().v_flex().gap_1().child(
                    UiLabel::new(section)
                        .id(format!("shortcut-section-{section_at}"))
                        .text_size(rems(0.8))
                        .text_color(colors.muted_foreground),
                );
                for (at, (keys, words)) in entries.into_iter().enumerate() {
                    let row = format!("shortcut-{section_at}-{at}");
                    group = group.child(
                        div()
                            .id(row.clone())
                            .h_flex()
                            .justify_between()
                            .gap_4()
                            .child(UiLabel::new(words.to_string()).id(format!("{row}-words")))
                            .child(
                                UiLabel::new(keys.to_string())
                                    .id(format!("{row}-keys"))
                                    .text_size(rems(0.85))
                                    .text_color(colors.muted_foreground),
                            ),
                    );
                }
                rows = rows.child(group);
            }
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .width(px(560.))
                            .title(
                                UiLabel::new(gettext("Keyboard Shortcuts"))
                                    .id("shortcuts-heading"),
                            )
                            .description(
                                div()
                                    .v_flex()
                                    .gap_3()
                                    .max_h(px(480.))
                                    .overflow_y_scrollbar()
                                    .child(rows),
                            )
                            .footer(
                                DialogFooter::new().child(
                                    Button::new("shortcuts-close")
                                        .compact()
                                        .primary()
                                        .label(gettext("Close"))
                                        .on_click(move |_, _, cx| {
                                            let _ = close.update(cx, |this, cx| {
                                                this.shortcuts = false;
                                                cx.notify();
                                            });
                                        }),
                                ),
                            ),
                    ),
            );
        }
        if let Some((sender, domain)) = self.image_offer.clone() {
            let close = cx.entity().downgrade();
            let address = cx.entity().downgrade();
            let whole = cx.entity().downgrade();
            let colors = cx.theme().colors;
            let mut footer = DialogFooter::new().child(
                Button::new("images-cancel")
                    .ghost()
                    .compact()
                    .label(gettext("Cancel"))
                    .on_click(move |_, _, cx| {
                        let _ = close.update(cx, |this, cx| {
                            this.image_offer = None;
                            cx.notify();
                        });
                    }),
            );
            let asked = sender.clone();
            footer = footer.child(
                Button::new("images-sender")
                    .compact()
                    .label(fill(
                        &gettext("From {sender}"),
                        &[("sender", &asked)],
                    ))
                    .on_click(move |_, _, cx| {
                        let from = sender.clone();
                        let _ = address.update(cx, |this, cx| {
                            this.allow_images(from, false, cx);
                        });
                    }),
            );
            if let Some(domain) = domain {
                let name = domain.clone();
                footer = footer.child(
                    Button::new("images-domain")
                        .compact()
                        .primary()
                        .label(fill(
                            &gettext("From Anyone at {domain}"),
                            &[("domain", &name)],
                        ))
                        .on_click(move |_, _, cx| {
                            let name = name.clone();
                            let _ = whole.update(cx, |this, cx| {
                                this.allow_images(name, true, cx);
                            });
                        }),
                );
            }
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .width(px(640.))
                            .title(
                                UiLabel::new(gettext("Always Load Images?"))
                                    .id("images-heading"),
                            )
                            .description(
                                UiLabel::new(gettext(
                                    "Loading a remote image tells the sender when you opened their mail.",
                                ))
                                .id("images-body")
                                .text_color(colors.muted_foreground),
                            )
                            .footer(footer),
                    ),
            );
        }
        if let Some(form) = self.remind_form.clone() {
            let cancel = cx.entity().downgrade();
            let confirm = cx.entity().downgrade();
            let picker = cx.entity().downgrade();
            let colors = cx.theme().colors;
            let lead = form.month.weekday().num_days_from_monday() as u64;
            let grid_start = form.month - chrono::Days::new(lead);
            let mut month_row = div().h_flex().items_center().justify_between();
            let back = cx.entity().downgrade();
            let forward = cx.entity().downgrade();
            month_row = month_row
                .child(
                    Button::new("remind-month-back")
                        .ghost()
                        .compact()
                        .label("‹")
                        .on_click(move |_, _, cx| {
                            let _ = back.update(cx, |this, cx| {
                                if let Some(form) = this.remind_form.as_mut() {
                                    form.month = shift_month(form.month, -1);
                                }
                                cx.notify();
                            });
                        }),
                )
                .child(
                    UiLabel::new(
                        form.month
                            .format_localized("%B %Y", mailrs_domain::translate::date_locale())
                            .to_string(),
                    )
                    .id("remind-month-label"),
                )
                .child(
                    Button::new("remind-month-forward")
                        .ghost()
                        .compact()
                        .label("›")
                        .on_click(move |_, _, cx| {
                            let _ = forward.update(cx, |this, cx| {
                                if let Some(form) = this.remind_form.as_mut() {
                                    form.month = shift_month(form.month, 1);
                                }
                                cx.notify();
                            });
                        }),
                );
            let mut weekdays = div().h_flex().w_full();
            for at in 0..7u64 {
                let day = grid_start + chrono::Days::new(at);
                weekdays = weekdays.child(
                    div().flex_1().child(
                        UiLabel::new(
                            day.format_localized("%a", mailrs_domain::translate::date_locale())
                                .to_string(),
                        )
                        .id(format!("remind-weekday-{at}"))
                        .text_size(rems(0.75))
                        .text_color(colors.muted_foreground),
                    ),
                );
            }
            let mut grid = div().grid().grid_cols(7).gap_1().w_full().id("remind-grid");
            for at in 0..42u64 {
                let date = grid_start + chrono::Days::new(at);
                let inside = date.month() == form.month.month();
                let picked = date == form.day;
                let weak = picker.clone();
                // A button, like the month's arrows: a plain div's
                // click does not reach inside the dialog's description.
                let mut cell = Button::new(format!("remind-cell-{at}"))
                    .ghost()
                    .compact()
                    .label(date.day().to_string())
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, move |this, cx| {
                            if let Some(form) = this.remind_form.as_mut() {
                                form.day = date;
                            }
                            cx.notify();
                        });
                    });
                if picked {
                    cell = cell.bg(colors.accent).text_color(colors.accent_foreground);
                } else if !inside {
                    cell = cell.text_color(colors.muted_foreground);
                }
                grid = grid.child(cell);
            }
            let hours = (0..24u32).map(|hour| {
                (
                    format!("{hour:02}"),
                    hour == form.hour,
                    crate::settings::Change::Threading(false),
                )
            });
            let _ = hours;
            let hour_weak = cx.entity().downgrade();
            let hour_button = Button::new("remind-hour")
                .compact()
                .label(format!("{:02}", form.hour))
                .dropdown_menu(move |mut menu, _, _| {
                    for hour in 0..24u32 {
                        let weak = hour_weak.clone();
                        menu = menu.item(
                            PopupMenuItem::new(format!("{hour:02}"))
                                .checked(hour == form.hour)
                                .on_click(move |_, _, cx| {
                                    let _ = weak.update(cx, move |this, cx| {
                                        if let Some(form) = this.remind_form.as_mut() {
                                            form.hour = hour;
                                        }
                                        cx.notify();
                                    });
                                }),
                        );
                    }
                    menu
                });
            let minute_weak = cx.entity().downgrade();
            let minute_button = Button::new("remind-minute")
                .compact()
                .label(format!("{:02}", form.minute))
                .dropdown_menu(move |mut menu, _, _| {
                    for minute in (0..60).step_by(5) {
                        let weak = minute_weak.clone();
                        menu = menu.item(
                            PopupMenuItem::new(format!("{minute:02}"))
                                .checked(minute == form.minute)
                                .on_click(move |_, _, cx| {
                                    let _ = weak.update(cx, move |this, cx| {
                                        if let Some(form) = this.remind_form.as_mut() {
                                            form.minute = minute;
                                        }
                                        cx.notify();
                                    });
                                }),
                        );
                    }
                    menu
                });
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .width(px(420.))
                            .title(UiLabel::new(gettext("Remind Me")).id("remind-heading"))
                            .description(
                                div()
                                    .v_flex()
                                    .gap_2()
                                    .child(
                                        UiLabel::new(gettext(
                                            "The conversation leaves the inbox now and comes back at this time, marked unread.",
                                        ))
                                        .id("remind-body")
                                        .text_size(rems(0.85))
                                        .text_color(colors.muted_foreground),
                                    )
                                    .child(month_row)
                                    .child(weekdays)
                                    .child(grid)
                                    .child(
                                        div()
                                            .h_flex()
                                            .items_center()
                                            .justify_center()
                                            .gap_2()
                                            .child(hour_button)
                                            .child(UiLabel::new(":").id("remind-colon"))
                                            .child(minute_button),
                                    ),
                            )
                            .footer(
                                DialogFooter::new()
                                    .child(
                                        Button::new("remind-cancel")
                                            .ghost()
                                            .compact()
                                            .label(gettext("Cancel"))
                                            .on_click(move |_, _, cx| {
                                                let _ = cancel.update(cx, |this, cx| {
                                                    this.remind_form = None;
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("remind-ok")
                                            .compact()
                                            .primary()
                                            .label(gettext("Remind Me"))
                                            .on_click(move |_, _, cx| {
                                                let _ = confirm.update(cx, |this, cx| {
                                                    this.confirm_remind_form(cx);
                                                });
                                            }),
                                    ),
                            ),
                    ),
            );
        }
        if let Some(form) = self.add_account.as_mut()
            && form.focus_password
            && matches!(
                form.step,
                AddStep::Servers { .. } | AddStep::Manual(_) | AddStep::Jmap { .. }
            )
        {
            let handle = form.password.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
            form.focus_password = false;
        }
        if let Some(form) = self.smart_edit.clone() {
            let colors = cx.theme().colors;
            let cancel = cx.entity().downgrade();
            let save = cx.entity().downgrade();
            let rows = self.bridge.settings().smart_mailboxes;
            let mut list = div().v_flex().gap_1();
            if rows.is_empty() {
                list = list.child(
                    UiLabel::new(gettext("No smart mailboxes yet."))
                        .id("smart-none")
                        .text_size(rems(0.85))
                        .text_color(colors.muted_foreground),
                );
            }
            for (at, mailbox) in rows.iter().enumerate() {
                let edit = cx.entity().downgrade();
                let gone = cx.entity().downgrade();
                let up = cx.entity().downgrade();
                let down = cx.entity().downgrade();
                let (edit_id, gone_id) = (mailbox.id.clone(), mailbox.id.clone());
                let (up_id, down_id) = (mailbox.id.clone(), mailbox.id.clone());
                list = list.child(
                    div()
                        .h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            UiLabel::new(mailbox.name.clone())
                                .id(SharedString::from(format!("smart-row-{at}"))),
                        )
                        .child(
                            Button::new(SharedString::from(format!("smart-edit-{at}")))
                                .ghost()
                                .compact()
                                .label(gettext("Edit"))
                                .on_click(move |_, window, cx| {
                                    let id = edit_id.clone();
                                    let _ = edit.update(cx, |this, cx| {
                                        this.edit_smart(id, window, cx);
                                    });
                                }),
                        )
                        .child(
                            Button::new(SharedString::from(format!("smart-up-{at}")))
                                .ghost()
                                .compact()
                                .label("↑")
                                .on_click(move |_, _, cx| {
                                    let id = up_id.clone();
                                    let _ = up.update(cx, |this, cx| {
                                        let _ = this.bridge.change_settings(
                                            crate::settings::Change::MoveSmartMailbox {
                                                id,
                                                step: -1,
                                            },
                                        );
                                        this.reload_all(cx);
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Button::new(SharedString::from(format!("smart-down-{at}")))
                                .ghost()
                                .compact()
                                .label("↓")
                                .on_click(move |_, _, cx| {
                                    let id = down_id.clone();
                                    let _ = down.update(cx, |this, cx| {
                                        let _ = this.bridge.change_settings(
                                            crate::settings::Change::MoveSmartMailbox {
                                                id,
                                                step: 1,
                                            },
                                        );
                                        this.reload_all(cx);
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Button::new(SharedString::from(format!("smart-delete-{at}")))
                                .ghost()
                                .compact()
                                .label(gettext("Delete"))
                                .on_click(move |_, _, cx| {
                                    let id = gone_id.clone();
                                    let _ = gone.update(cx, |this, cx| {
                                        this.delete_smart(id, cx);
                                    });
                                }),
                        ),
                );
            }
            let match_all = form.match_all;
            let toggle = cx.entity().downgrade();
            return panes.child(
                dialog_layer().child(
                    AlertDialog::new(cx)
                        .confirm()
                        .width(px(520.))
                        .title(
                            UiLabel::new(gettext("Smart Mailboxes"))
                                .id("smart-editor-heading"),
                        )
                        .description(
                            div()
                                .v_flex()
                                .gap_2()
                                .child(list)
                                .child(
                                    UiLabel::new(gettext("Name and conditions"))
                                        .id("smart-form-heading")
                                        .text_size(rems(0.85))
                                        .text_color(colors.muted_foreground),
                                )
                                .child(
                                    div()
                                        .v_flex()
                                        .gap_1()
                                        .child(
                                            UiLabel::new(gettext("Name"))
                                                .id("smart-name-label")
                                                .text_size(rems(0.85)),
                                        )
                                        .child(Input::new(&form.name).id("smart-name")),
                                )
                                .child(
                                    div()
                                        .v_flex()
                                        .gap_1()
                                        .child(
                                            UiLabel::new(mailrs_domain::smart::Field::From.label())
                                                .id("smart-from-label")
                                                .text_size(rems(0.85)),
                                        )
                                        .child(Input::new(&form.from).id("smart-from")),
                                )
                                .child(
                                    div()
                                        .v_flex()
                                        .gap_1()
                                        .child(
                                            UiLabel::new(
                                                mailrs_domain::smart::Field::Subject.label(),
                                            )
                                            .id("smart-subject-label")
                                            .text_size(rems(0.85)),
                                        )
                                        .child(Input::new(&form.subject).id("smart-subject")),
                                )
                                .child(
                                    div()
                                        .h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Checkbox::new("smart-match-all")
                                                .checked(match_all)
                                        .on_click(move |checked: &bool, _, cx| {
                                            let checked = *checked;
                                            let _ = toggle.update(cx, |this, cx| {
                                                if let Some(form) = this.smart_edit.as_mut() {
                                                    form.match_all = checked;
                                                }
                                                cx.notify();
                                            });
                                        }),
                                        )
                                        .child(
                                            UiLabel::new(gettext(
                                                "Match every condition, not any one",
                                            ))
                                            .id("smart-match-all-label")
                                            .text_size(rems(0.85)),
                                        ),
                                ),
                        )
                        .footer(
                            DialogFooter::new()
                                .child(
                                    Button::new("smart-cancel")
                                        .ghost()
                                        .compact()
                                        .label(gettext("Cancel"))
                                        .on_click(move |_, _, cx| {
                                            let _ = cancel.update(cx, |this, cx| {
                                                this.smart_edit = None;
                                                cx.notify();
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("smart-save")
                                        .compact()
                                        .primary()
                                        .label(gettext("Save"))
                                        .on_click(move |_, _, cx| {
                                            let _ = save.update(cx, |this, cx| {
                                                this.save_smart(cx);
                                            });
                                        }),
                                ),
                        ),
                ),
            );
        }
        if self.customize_mailboxes.is_some() {
            let dialog = self.customize_mailboxes_dialog(cx);
            return panes.child(dialog);
        }
        if let Some(order) = self.customize_toolbar.clone() {
            let colors = cx.theme().colors;
            let cancel = cx.entity().downgrade();
            let save = cx.entity().downgrade();
            let reset = cx.entity().downgrade();
            let mut list = div().v_flex().gap_1();
            // GTK's list puts the header's buttons first, in their order,
            // and the ones left out after them, so a drag and an arrow
            // move a row where the person sees it.
            let mut rows = order.clone();
            rows.extend(
                crate::settings::ToolbarSlot::ALL
                    .into_iter()
                    .filter(|slot| !order.contains(slot)),
            );
            for slot in &rows {
                let shown = order.contains(slot);
                let weak = cx.entity().downgrade();
                let toggle = *slot;
                // The handle drags the row anywhere in the list, as
                // GTK's list-drag-handle does; a drop puts the row where
                // the one under the pointer sits.
                let handle = div()
                    .id(SharedString::from(format!("toolbar-slot-handle-{slot:?}")))
                    .role(Role::Button)
                    .aria_label(gettext("Drag to Reorder Buttons"))
                    .cursor_pointer()
                    .child(UiLabel::new("⠿"))
                    .on_drag(ToolbarDrag(*slot), |drag, _, _, cx| {
                        cx.stop_propagation();
                        cx.new(|_| drag.clone())
                    });
                let drop_slot = *slot;
                let mut row = div()
                    .id(SharedString::from(format!("toolbar-slot-row-{slot:?}")))
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .on_drop(cx.listener(move |this, drag: &ToolbarDrag, _, cx| {
                        this.drop_toolbar_slot(drag.0, drop_slot);
                        cx.notify();
                    }))
                    .child(handle)
                    .child(
                        Checkbox::new(SharedString::from(format!("toolbar-slot-{slot:?}")))
                            .checked(shown)
                            .on_click(move |checked: &bool, _, cx| {
                                let (slot, checked) = (toggle, *checked);
                                let _ = weak.update(cx, |this, cx| {
                                    if let Some(order) = this.customize_toolbar.as_mut() {
                                        match checked {
                                            true if !order.contains(&slot) => order.push(slot),
                                            false => order.retain(|s| *s != slot),
                                            _ => {}
                                        }
                                    }
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        UiLabel::new(slot_label(*slot))
                            .id(SharedString::from(format!("toolbar-slot-label-{slot:?}"))),
                    );
                if shown {
                    let weak_up = cx.entity().downgrade();
                    let weak_down = cx.entity().downgrade();
                    let (up_slot, down_slot) = (*slot, *slot);
                    let up = Button::new(SharedString::from(format!("toolbar-slot-up-{slot:?}")))
                        .ghost()
                        .compact()
                        .label("↑")
                        .on_click(move |_, _, cx| {
                            let _ = weak_up.update(cx, |this, cx| {
                                this.move_toolbar_slot(up_slot, -1);
                                cx.notify();
                            });
                        });
                    let down = Button::new(SharedString::from(format!(
                        "toolbar-slot-down-{slot:?}"
                    )))
                    .ghost()
                    .compact()
                    .label("↓")
                    .on_click(move |_, _, cx| {
                        let _ = weak_down.update(cx, |this, cx| {
                            this.move_toolbar_slot(down_slot, 1);
                            cx.notify();
                        });
                    });
                    row = row.child(up).child(down);
                }
                list = list.child(row);
            }
            return panes.child(
                dialog_layer().child(
                    AlertDialog::new(cx)
                        .confirm()
                        .width(px(440.))
                        .title(
                            UiLabel::new(gettext("Customize Toolbar"))
                                .id("customize-toolbar-heading"),
                        )
                        .description(
                            div()
                                .v_flex()
                                .gap_2()
                                .child(
                                    UiLabel::new(gettext(
                                        "Choose buttons, then drag them or use the arrows to change their order.",
                                    ))
                                    .id("customize-toolbar-hint")
                                    .text_size(rems(0.85))
                                    .text_color(colors.muted_foreground),
                                )
                                .child(list),
                        )
                        .footer(
                            DialogFooter::new()
                                .child(
                                    Button::new("customize-toolbar-reset")
                                        .ghost()
                                        .compact()
                                        .label(gettext("Restore Defaults"))
                                        .on_click(move |_, _, cx| {
                                            let _ = reset.update(cx, |this, cx| {
                                                this.customize_toolbar = Some(
                                                    crate::settings::ToolbarSlot::DEFAULT.to_vec(),
                                                );
                                                cx.notify();
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("customize-toolbar-cancel")
                                        .ghost()
                                        .compact()
                                        .label(gettext("Cancel"))
                                        .on_click(move |_, _, cx| {
                                            let _ = cancel.update(cx, |this, cx| {
                                                this.customize_toolbar = None;
                                                cx.notify();
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("customize-toolbar-save")
                                        .compact()
                                        .primary()
                                        .label(gettext("Save"))
                                        .on_click(move |_, _, cx| {
                                            let _ = save.update(cx, |this, cx| {
                                                this.save_customize_toolbar(cx);
                                            });
                                        }),
                                ),
                        ),
                ),
            );
        }
        if self.preferences {
            let close = cx.entity().downgrade();
            let settings = self.bridge.settings();
            let colors = cx.theme().colors;
            let weak = cx.entity().downgrade();
            let mut rows = div().v_flex().gap_2();
            rows = rows.child(pref_row(
                "pref-row-threading",
                gettext("Show conversations as threads"),
                Checkbox::new("pref-threading")
                    .checked(settings.threading)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.apply_preference(
                            crate::settings::Change::Threading(*checked),
                            cx,
                        );
                    })),
            ));
            rows = rows.child(pref_row(
                "pref-row-categories",
                gettext("Split the inbox into categories"),
                Checkbox::new("pref-categories")
                    .checked(settings.inbox_categories)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.apply_preference(
                            crate::settings::Change::InboxCategories(*checked),
                            cx,
                        );
                    })),
            ));
            rows = rows.child(pref_row(
                "pref-row-follow-ups",
                gettext("Suggest Follow Up for mail nobody answered"),
                Checkbox::new("pref-follow-ups")
                    .checked(settings.suggest_follow_ups)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.apply_preference(
                            crate::settings::Change::SuggestFollowUps(*checked),
                            cx,
                        );
                    })),
            ));
            rows = rows.child(pref_row(
                "pref-row-pull",
                gettext("Check for mail when the list is pulled"),
                Checkbox::new("pref-pull")
                    .checked(settings.pull_to_refresh)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.apply_preference(
                            crate::settings::Change::PullToRefresh(*checked),
                            cx,
                        );
                    })),
            ));
            rows = rows.child(pref_row(
                "pref-row-attachments",
                gettext("Ask before a message that promises a file goes without one"),
                Checkbox::new("pref-attachments")
                    .checked(settings.check_attachments)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.apply_preference(
                            crate::settings::Change::CheckAttachments(*checked),
                            cx,
                        );
                    })),
            ));
            // The three choices GTK offers as menus.
            let choices = |label: &str,
                               current: String,
                               items: Vec<(String, bool, crate::settings::Change)>| {
                let weak = weak.clone();
                let button = Button::new(format!("pref-{label}"))
                    .compact()
                    .label(current)
                    .dropdown_menu(move |mut menu, _, _| {
                        for (name, on, change) in &items {
                            let weak = weak.clone();
                            let change = change.clone();
                            menu = menu.item(
                                PopupMenuItem::new(name.clone()).checked(*on).on_click(
                                    move |_, _, cx| {
                                        let change = change.clone();
                                        let _ = weak.update(cx, move |this, cx| {
                                            this.apply_preference(change, cx);
                                        });
                                    },
                                ),
                            );
                        }
                        menu
                    });
                button.into_any_element()
            };
            let mark_read = choices(
                "mark-read",
                settings.mark_read.label(),
                crate::settings::MarkRead::ALL
                    .iter()
                    .copied()
                    .map(|choice| {
                        (
                            choice.label(),
                            choice == settings.mark_read,
                            crate::settings::Change::MarkRead(choice),
                        )
                    })
                    .collect(),
            );
            rows = rows.child(pref_row("pref-row-mark-read", gettext("Mark as read"), mark_read));
            let images = choices(
                "remote-images",
                settings.remote_images.label(),
                crate::settings::RemoteImages::ALL
                    .iter()
                    .copied()
                    .map(|choice| {
                        (
                            choice.label(),
                            choice == settings.remote_images,
                            crate::settings::Change::RemoteImages(choice),
                        )
                    })
                    .collect(),
            );
            rows = rows.child(pref_row(
                "pref-row-images",
                gettext("Pictures from the network"),
                images,
            ));
            let undo = choices(
                "undo-send",
                settings.undo_send.label(),
                crate::settings::UndoSend::ALL
                    .iter()
                    .copied()
                    .map(|choice| {
                        (
                            choice.label(),
                            choice == settings.undo_send,
                            crate::settings::Change::UndoSend(choice),
                        )
                    })
                    .collect(),
            );
            rows = rows.child(pref_row("pref-row-undo", gettext("Undo Send waits"), undo));
            let text = choices(
                "text-size",
                settings.text_size.label(),
                crate::settings::TextSize::ALL
                    .iter()
                    .copied()
                    .map(|choice| {
                        (
                            choice.label(),
                            choice == settings.text_size,
                            crate::settings::Change::TextSize(choice),
                        )
                    })
                    .collect(),
            );
            rows = rows.child(pref_row("pref-row-text", gettext("Text size"), text));
            let mut account_rows = div().v_flex().gap_2();
            let mut signature_rows = div().v_flex().gap_2();
            let mut startup_rows = div().v_flex().gap_2().child(
                UiLabel::new(gettext("Startup"))
                    .id("pref-startup-heading")
                    .text_size(rems(0.95)),
            );
            // GTK keeps the row on screen in the demo, its switch
            // insensitive, and says why under it.
            let login = match self.startup_login {
                Some(on) => Switch::new("pref-startup-login").checked(on),
                None => Switch::new("pref-startup-login")
                    .checked(false)
                    .disabled(true),
            };
            let mut login_words = div()
                .v_flex()
                .gap_1()
                .child(UiLabel::new(gettext("Start in the Tray at Login")).id("pref-row-login-label"))
                .child(
                    UiLabel::new(gettext("Penguin Mail keeps syncing with no window open"))
                        .id("pref-row-login-note")
                        .text_size(rems(0.85)),
                );
            if self.startup_login.is_none() {
                login_words = login_words.child(
                    UiLabel::new(gettext("Not available in demo mode"))
                        .id("pref-startup-unavailable")
                        .text_size(rems(0.85)),
                );
            }
            startup_rows = startup_rows.child(
                div()
                    .id("pref-row-login")
                    .h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .child(login_words)
                    .child(
                        login
                            .accessibility_label(gettext("Start in the Tray at Login"))
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                this.set_startup_login(*checked, cx);
                            })),
                    ),
            );
            startup_rows = self.update_rows(cx, startup_rows);
            let mut encryption_rows = div().v_flex().gap_2();
            if self.bridge.has_gpg() || self.bridge.has_gpgsm() {
                // GTK's group sentence, naming the versions once the rows
                // have answered; before that it names GnuPG alone.
                let answered = (!self.bridge.has_gpg() || self.pref_pgp.is_some())
                    && (!self.bridge.has_gpgsm() || self.pref_smime.is_some());
                let description = if answered {
                    let mut programs = Vec::new();
                    if self.bridge.has_gpg() {
                        programs.push(named_program(
                            "gpg",
                            self.pref_pgp.as_ref().and_then(|ring| ring.version.clone()),
                        ));
                    }
                    if self.bridge.has_gpgsm() {
                        programs.push(named_program(
                            "gpgsm",
                            self.pref_smime.as_ref().and_then(|ring| ring.version.clone()),
                        ));
                    }
                    let named = crate::protection::joined(
                        &programs.iter().map(String::as_str).collect::<Vec<_>>(),
                    );
                    fill_plural(
                        "Penguin Mail signs and encrypts through {programs}, which holds your \
                         keys and asks for your passphrase itself.",
                        "Penguin Mail signs and encrypts through {programs}, which hold your \
                         keys and ask for your passphrase themselves.",
                        programs.len(),
                        &[("programs", &named)],
                    )
                } else {
                    gettext(
                        "Penguin Mail signs and encrypts through GnuPG, which holds your \
                         keys and asks for your passphrase itself.",
                    )
                };
                let mut group = div()
                    .v_flex()
                    .gap_1()
                    .child(
                        UiLabel::new(gettext("Signing and Encryption"))
                            .id("pref-encryption-heading")
                            .text_size(rems(0.95)),
                    )
                    .child(
                        UiLabel::new(description)
                            .id("pref-encryption-description")
                            .text_size(rems(0.85))
                            .text_color(colors.muted_foreground),
                    );
                if self.bridge.has_gpg() {
                    let subtitle = self
                        .pref_pgp
                        .as_ref()
                        .map(|ring| ring.held.clone())
                        .unwrap_or_else(|| gettext("Asking gpg…"));
                    group = group.child(key_row(
                        cx,
                        "pref-row-pgp",
                        gettext("Your OpenPGP Keys"),
                        subtitle,
                        gettext("Import OpenPGP Keys"),
                        Kind::Pgp,
                        self.key_busy == Some(Kind::Pgp),
                    ));
                }
                if self.bridge.has_gpgsm() {
                    let subtitle = self
                        .pref_smime
                        .as_ref()
                        .map(|ring| ring.held.clone())
                        .unwrap_or_else(|| gettext("Asking gpgsm…"));
                    group = group.child(key_row(
                        cx,
                        "pref-row-smime",
                        gettext("Your S/MIME Certificates"),
                        subtitle,
                        gettext("Import S/MIME Certificates"),
                        Kind::Smime,
                        self.key_busy == Some(Kind::Smime),
                    ));
                }
                encryption_rows = encryption_rows.child(group);
            }
            let mut server_rows = div().v_flex().gap_2();
            server_rows = server_rows.child(
                UiLabel::new(gettext("Space on the Server"))
                    .id("pref-server-heading")
                    .text_size(rems(0.95)),
            );
            let total = self.accounts.len();
            for (index, account) in self.accounts.iter().enumerate() {
                let words = match self.pref_space.get(&account.id) {
                    Some(Some(space)) => {
                        let percent = space.percent();
                        if space.full() {
                            gettext("Full")
                        } else {
                            format!(
                                "{} of {} ({percent}%)",
                                crate::format::human_size(space.used as i64),
                                crate::format::human_size(space.limit as i64),
                            )
                        }
                    }
                    Some(None) => gettext("The server has not reported its storage usage."),
                    None => gettext("Asking the server how full it is…"),
                };
                let remove = account.clone();
                let up = account.email.clone();
                let down = up.clone();
                server_rows = server_rows.child(
                    div()
                        .v_flex()
                        .items_start()
                        .gap_1()
                        .child(
                            div()
                                .h_flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    UiLabel::new(account.email.clone()).id(SharedString::from(
                                        format!("pref-account-{}", account.id),
                                    )),
                                )
                                .child(
                                    div()
                                        .h_flex()
                                        .items_center()
                                        .gap_1()
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "pref-account-up-{}",
                                                account.id
                                            )))
                                            .ghost()
                                            .compact()
                                            .label("↑")
                                            .disabled(index == 0)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.move_account(up.clone(), -1, cx);
                                            })),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "pref-account-down-{}",
                                                account.id
                                            )))
                                            .ghost()
                                            .compact()
                                            .label("↓")
                                            .disabled(index + 1 >= total)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.move_account(down.clone(), 1, cx);
                                            })),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "pref-remove-{}",
                                                account.id
                                            )))
                                            .ghost()
                                            .compact()
                                            .label(gettext("Remove Account…"))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.pref_remove = Some(remove.clone());
                                                cx.notify();
                                            })),
                                        ),
                                ),
                        )
                        .child(
                            UiLabel::new(words)
                                .id(SharedString::from(format!("pref-space-{}", account.id)))
                                .text_size(rems(0.85))
                                .text_color(colors.muted_foreground),
                        )
                        .child(match account.provider {
                            mailrs_domain::Provider::Imap => {
                                let all = self.pref_all_folders.get(&account.id).copied();
                                let picked = account.clone();
                                pref_row(
                                    &format!("pref-row-subscribed-{}", account.id),
                                    gettext("Show Only Subscribed Folders"),
                                    Checkbox::new(SharedString::from(format!(
                                        "pref-subscribed-{}",
                                        account.id
                                    )))
                                    .checked(!all.unwrap_or(false))
                                    .on_click(cx.listener(move |this, only: &bool, _, cx| {
                                        this.set_only_subscribed(picked.clone(), *only, cx);
                                    })),
                                )
                                .into_any_element()
                            }
                            _ => div().into_any_element(),
                        })
                        .child(match account.provider {
                            mailrs_domain::Provider::Imap
                            | mailrs_domain::Provider::Pop3
                            | mailrs_domain::Provider::Jmap => {
                                let words = self
                                    .pref_servers
                                    .get(&account.id)
                                    .map(|lines| {
                                        lines
                                            .iter()
                                            .map(|(title, subtitle)| {
                                                format!("{title} — {subtitle}")
                                            })
                                            .collect::<Vec<_>>()
                                            .join(" · ")
                                    })
                                    .unwrap_or_default();
                                UiLabel::new(words)
                                    .id(SharedString::from(format!(
                                        "pref-servers-{}",
                                        account.id
                                    )))
                                    .text_size(rems(0.8))
                                    .text_color(colors.muted_foreground)
                                    .into_any_element()
                            }
                            _ => div().into_any_element(),
                        }),
                );
            }

            let mut address_rows = div().v_flex().gap_3();
            // Accounts: the address new mail comes from, the task pickers
            // GTK keeps under Defaults, and each account's signature.
            {
                let open = cx.entity().downgrade();
                account_rows = account_rows.child(
                    div()
                        .h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            UiLabel::new(gettext("Accounts"))
                                .id("pref-accounts-heading")
                                .text_size(rems(0.95)),
                        )
                        .child(
                            Button::new("pref-add-account")
                                .compact()
                                .primary()
                                .label(gettext("Add Account…"))
                                .on_click(move |_, window, cx| {
                                    let _ = open.update(cx, |this, cx| {
                                        this.open_add_account(window, cx);
                                    });
                                }),
                        ),
                );
            }
            let accounts: Vec<String> = self
                .accounts
                .iter()
                .map(|account| account.email.clone())
                .collect();
            let chosen = settings.default_account.clone();
            let mut default_items =
                vec![(gettext("First Account"), chosen.is_none(), crate::settings::Change::DefaultAccount(None))];
            for email in &accounts {
                default_items.push((
                    email.clone(),
                    chosen.as_deref() == Some(email.as_str()),
                    crate::settings::Change::DefaultAccount(Some(email.clone())),
                ));
            }
            let default_button = choices("default-account", chosen.clone().unwrap_or_else(|| gettext("First Account")), default_items);
            account_rows = account_rows.child(pref_row(
                "pref-row-default-account",
                gettext("Default Account"),
                default_button,
            ));
            let defaults = settings.account_defaults.clone();
            account_rows = account_rows.child(pref_row(
                "pref-row-default-all",
                gettext("Use Default Account for All Tasks"),
                Checkbox::new("pref-default-all")
                    .checked(defaults.use_for_all)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        let mut next = this.bridge.settings().account_defaults;
                        next.use_for_all = *checked;
                        this.apply_preference(crate::settings::Change::AccountDefaults(next), cx);
                    })),
            ));
            for (task, name) in [
                (crate::settings::AccountUse::NewMessages, gettext("New messages")),
                (crate::settings::AccountUse::Replies, gettext("Replies")),
                (crate::settings::AccountUse::Forwards, gettext("Forwards")),
                (crate::settings::AccountUse::Calendar, gettext("Calendar")),
                (crate::settings::AccountUse::Startup, gettext("On startup")),
            ] {
                let defaults = settings.account_defaults.clone();
                let current = defaults.choice(task).clone();
                let label = match &current {
                    crate::settings::AccountChoice::Automatic => gettext("Automatic"),
                    crate::settings::AccountChoice::Default => gettext("Default Account"),
                    crate::settings::AccountChoice::Account(email) => email.clone(),
                };
                let mut items = vec![
                    (gettext("Automatic"), current == crate::settings::AccountChoice::Automatic, {
                        let mut next = defaults.clone();
                        next.set(task, crate::settings::AccountChoice::Automatic);
                        crate::settings::Change::AccountDefaults(next)
                    }),
                    (gettext("Default Account"), current == crate::settings::AccountChoice::Default, {
                        let mut next = defaults.clone();
                        next.set(task, crate::settings::AccountChoice::Default);
                        crate::settings::Change::AccountDefaults(next)
                    }),
                ];
                for email in &accounts {
                    let mut next = defaults.clone();
                    next.set(task, crate::settings::AccountChoice::Account(email.clone()));
                    items.push((
                        email.clone(),
                        matches!(&current, crate::settings::AccountChoice::Account(at) if at == email),
                        crate::settings::Change::AccountDefaults(next),
                    ));
                }
                let button = choices(&format!("task-{name}"), label, items);
                account_rows = account_rows.child(pref_row(&format!("pref-row-task-{name}"), name.clone(), button));
            }
            signature_rows = signature_rows.child(
                UiLabel::new(gettext("Signatures"))
                    .id("pref-signatures-heading")
                    .text_size(rems(0.95)),
            );
            for email in &accounts {
                if !self.pref_signatures.contains_key(email) {
                    let initial = settings.signature_text(email, email).to_string();
                    let state = cx.new(|cx| {
                        TextareaState::new(window, cx).default_value(initial.clone())
                    });
                    self.pref_signatures.insert(email.clone(), state);
                }
                let state = self.pref_signatures.get(email).cloned();
                // GTK asks the same three questions per address: keep the
                // account's signature, write one, or send none.
                let mode = settings.signature_mode(email, email);
                let (label, mode_id) = match mode {
                    crate::settings::SignatureMode::Account => {
                        (gettext("Use Account Signature"), "account")
                    }
                    crate::settings::SignatureMode::Custom => {
                        (gettext("Custom Signature"), "custom")
                    }
                    crate::settings::SignatureMode::None => (gettext("No signature"), "none"),
                };
                let typed = state
                    .as_ref()
                    .map(|state| state.read(cx).value().to_string())
                    .unwrap_or_else(|| settings.signature_text(email, email).to_string());
                let items = [
                    (
                        gettext("Use Account Signature"),
                        crate::settings::SignatureMode::Account,
                    ),
                    (
                        gettext("Custom Signature"),
                        crate::settings::SignatureMode::Custom,
                    ),
                    (gettext("No signature"), crate::settings::SignatureMode::None),
                ]
                .into_iter()
                .map(|(name, choice)| {
                    (
                        name,
                        choice == mode,
                        crate::settings::Change::SenderSignature {
                            email: email.clone(),
                            mode: choice,
                            text: typed.clone(),
                        },
                    )
                })
                .collect();
                let picker = choices(&format!("sig-mode-{mode_id}-{email}"), label, items);
                let mut block = div()
                    .v_flex()
                    .gap_1()
                    .child(
                        UiLabel::new(format!("{} — {}", gettext("Signature"), email))
                            .id(SharedString::from(format!("pref-sig-label-{email}"))),
                    )
                    .child(picker);
                if mode == crate::settings::SignatureMode::Custom
                    && let Some(state) = state
                {
                    block = block.child(Textarea::new(&state).h(px(84.)));
                }
                signature_rows = signature_rows.child(block);
            }
            // GTK's Spelling group from its Writing page: the language
            // each account checks spelling in, written to the settings
            // the next composer reads.
            signature_rows = signature_rows.child(
                UiLabel::new(gettext("Spelling"))
                    .id("pref-spelling-heading")
                    .text_size(rems(0.95)),
            );
            let installed = installed_dictionaries();
            if installed.is_empty() {
                signature_rows = signature_rows.child(
                    UiLabel::new(gettext(
                        "No dictionaries are installed, so Penguin Mail is not checking \
                         spelling. Install a Hunspell dictionary, such as hunspell-en-us \
                         or hunspell-pt-pt, and reopen the composer.",
                    ))
                    .id("pref-spelling-none")
                    .text_size(rems(0.85)),
                );
            } else {
                signature_rows = signature_rows.child(
                    UiLabel::new(with_language_names(|names| {
                        let named: Vec<String> =
                            installed.iter().map(|code| names.name(code)).collect();
                        fill(
                            &gettext(
                                "The language each account checks spelling in. \
                                 Dictionaries installed: {languages}.",
                            ),
                            &[(
                                "languages",
                                &crate::protection::joined(
                                    &named.iter().map(String::as_str).collect::<Vec<_>>(),
                                ),
                            )],
                        )
                    }))
                    .id("pref-spelling-note")
                    .text_size(rems(0.85)),
                );
                // GTK's order: the desktop's language first, then one
                // dictionary per row, then every one together for anyone
                // who writes in several languages.
                let offered = with_language_names(|names| {
                    let mut rows: Vec<(String, Vec<String>)> = vec![(
                        fill(
                            &gettext("System: {language}"),
                            &[(
                                "language",
                                &names.name(&crate::ui::composer::spell::locale_language()),
                            )],
                        ),
                        Vec::new(),
                    )];
                    for code in &installed {
                        rows.push((names.name(code), vec![code.clone()]));
                    }
                    if installed.len() > 1 {
                        rows.push((gettext("All Installed Languages"), installed.clone()));
                    }
                    rows
                });
                for email in &accounts {
                    let current = settings
                        .spell_languages
                        .get(&email.to_lowercase())
                        .cloned()
                        .unwrap_or_default();
                    let selected = offered
                        .iter()
                        .position(|(_, languages)| *languages == current)
                        .unwrap_or(0);
                    let label = offered[selected].0.clone();
                    let items = offered
                        .iter()
                        .map(|(name, languages)| {
                            (
                                name.clone(),
                                *languages == current,
                                crate::settings::Change::SpellLanguages {
                                    account: email.clone(),
                                    languages: languages.clone(),
                                },
                            )
                        })
                        .collect();
                    let picker = choices(&format!("spell-{email}"), label, items);
                    signature_rows = signature_rows.child(pref_row(
                        &format!("pref-row-spell-{email}"),
                        email.clone(),
                        picker,
                    ));
                }
            }
            // The addresses each account may send from, as GTK's
            // "Addresses You Send From" lists them.
            address_rows = address_rows.child(
                UiLabel::new(gettext("Addresses You Send From"))
                    .id("pref-addresses-heading")
                    .text_size(rems(0.95)),
            );
            for email in &accounts {
                let senders = settings.senders(email);
                let mut group = div()
                    .v_flex()
                    .items_start()
                    .gap_1()
                    .child(
                        UiLabel::new(email.clone())
                            .id(SharedString::from(format!("pref-addr-account-{email}"))),
                    );
                for sender in &senders {
                    // The account's own address is the heading above;
                    // listing it again would read as a second address.
                    if sender.email.eq_ignore_ascii_case(email) {
                        continue;
                    }
                    let shown = match sender.name.as_deref() {
                        Some(name) if !name.is_empty() => {
                            format!("{} <{}>", name, sender.email)
                        }
                        _ => sender.email.clone(),
                    };
                    let mut line = div()
                        .h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            UiLabel::new(shown)
                                .id(SharedString::from(format!(
                                    "pref-addr-{email}-{}",
                                    sender.email
                                )))
                                .text_size(rems(0.9)),
                        );
                    {
                        let account = email.clone();
                        let gone = sender.email.clone();
                        line = line.child(
                            Button::new(SharedString::from(format!(
                                "pref-addr-remove-{email}-{}",
                                sender.email
                            )))
                            .ghost()
                            .compact()
                            .label(gettext("Remove"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.bridge.change_settings(
                                    crate::settings::Change::RemoveSender {
                                        account: account.clone(),
                                        email: gone.clone(),
                                    },
                                );
                                cx.notify();
                            })),
                        );
                    }
                    group = group.child(line);
                }
                // One form at a time, under the account it adds to.
                let open_form = self
                    .pref_sender_form
                    .as_ref()
                    .is_some_and(|form| form.account == *email);
                if open_form {
                    let form = self.pref_sender_form.as_ref().expect("just asked");
                    let save = cx.entity().downgrade();
                    let cancel = cx.entity().downgrade();
                    group = group.child(
                        div()
                            .v_flex()
                            .gap_1()
                            .child(Input::new(&form.email).id("pref-addr-email"))
                            .child(Input::new(&form.name).id("pref-addr-name"))
                            .child(
                                div()
                                    .h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("pref-addr-cancel")
                                            .ghost()
                                            .compact()
                                            .label(gettext("Cancel"))
                                            .on_click(move |_, _, cx| {
                                                let _ = cancel.update(cx, |this, cx| {
                                                    this.pref_sender_form = None;
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("pref-addr-save")
                                            .compact()
                                            .primary()
                                            .label(gettext("Add Address"))
                                            .on_click(move |_, _, cx| {
                                                let _ = save.update(cx, move |this, cx| {
                                                    this.save_sender_form(cx);
                                                });
                                            }),
                                    ),
                            ),
                    );
                } else {
                    let account = email.clone();
                    group = group.child(
                        Button::new(SharedString::from(format!("pref-addr-add-{email}")))
                            .ghost()
                            .compact()
                            .label(gettext("Add Address…"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let account = account.clone();
                                let state = this.pref_sender_form.as_ref().map(|form| {
                                    (
                                        form.email.read(cx).value().to_string(),
                                        form.name.read(cx).value().to_string(),
                                    )
                                });
                                let (email_text, name_text) = state.unwrap_or_default();
                                let email_field = cx.new(|cx| {
                                    InputState::new(window, cx)
                                        .placeholder(gettext("Address"))
                                        .default_value(email_text)
                                });
                                let name_field = cx.new(|cx| {
                                    InputState::new(window, cx)
                                        .placeholder(gettext("Name (optional)"))
                                        .default_value(name_text)
                                });
                                this.pref_sender_form = Some(SenderForm {
                                    account,
                                    email: email_field,
                                    name: name_field,
                                });
                                cx.notify();
                            })),
                    );
                }
                address_rows = address_rows.child(group);
            }
            let heading = if let Some(pending) = self.key_report.as_ref() {
                pending.said.heading.clone()
            } else if self.add_account.is_some() {
                gettext("Add Account")
            } else if self.pref_remove.is_some() {
                gettext("Remove Account?")
            } else {
                gettext("Preferences")
            };
            let page = dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .width(px(660.))
                            .title(
                                UiLabel::new(heading)
                                .id("preferences-heading"),
                            )
                            .description({
                                let reading_tab = cx.entity().downgrade();
                                let accounts_tab = cx.entity().downgrade();
                                let signatures_tab = cx.entity().downgrade();
                                let addresses_tab = cx.entity().downgrade();
                                let server_tab = cx.entity().downgrade();
                                let mut reading = Button::new("pref-tab-reading")
                                    .compact()
                                    .label(gettext("Reading"))
                                    .on_click(move |_, _, cx| {
                                        let _ = reading_tab.update(cx, |this, cx| {
                                            this.pref_page = 0;
                                            cx.notify();
                                        });
                                    });
                                let mut accounts_tab = Button::new("pref-tab-accounts")
                                    .compact()
                                    .label(gettext("Accounts"))
                                    .on_click(move |_, _, cx| {
                                        let _ = accounts_tab.update(cx, |this, cx| {
                                            this.pref_page = 1;
                                            cx.notify();
                                        });
                                    });
                                let mut signatures_tab = Button::new("pref-tab-signatures")
                                    .compact()
                                    .label(gettext("Signatures"))
                                    .on_click(move |_, _, cx| {
                                        let _ = signatures_tab.update(cx, |this, cx| {
                                            this.pref_page = 2;
                                            cx.notify();
                                        });
                                    });
                                let mut server_tab = Button::new("pref-tab-server")
                                    .compact()
                                    .label(gettext("Servers"))
                                    .on_click(move |_, _, cx| {
                                        let _ = server_tab.update(cx, |this, cx| {
                                            this.pref_page = 4;
                                            cx.notify();
                                        });
                                    });
                                let mut addresses_tab = Button::new("pref-tab-addresses")
                                    .compact()
                                    .label(gettext("Addresses"))
                                    .on_click(move |_, _, cx| {
                                        let _ = addresses_tab.update(cx, |this, cx| {
                                            this.pref_page = 3;
                                            cx.notify();
                                        });
                                    });
                                let startup = cx.entity().downgrade();
                                let mut startup_tab = Button::new("pref-tab-startup")
                                    .compact()
                                    .label(gettext("Startup"))
                                    .on_click(move |_, _, cx| {
                                        let _ = startup.update(cx, |this, cx| {
                                            this.pref_page = 5;
                                            cx.notify();
                                        });
                                    });
                                let encryption = cx.entity().downgrade();
                                let mut encryption_tab = Button::new("pref-tab-encryption")
                                    .compact()
                                    .label(gettext("Encryption"))
                                    .on_click(move |_, _, cx| {
                                        let _ = encryption.update(cx, |this, cx| {
                                            this.pref_page = 6;
                                            cx.notify();
                                        });
                                    });
                                if self.pref_page == 0 {
                                    reading = reading.primary();
                                } else if self.pref_page == 1 {
                                    accounts_tab = accounts_tab.primary();
                                } else if self.pref_page == 2 {
                                    signatures_tab = signatures_tab.primary();
                                } else if self.pref_page == 3 {
                                    addresses_tab = addresses_tab.primary();
                                } else if self.pref_page == 5 {
                                    startup_tab = startup_tab.primary();
                                } else if self.pref_page == 6 {
                                    encryption_tab = encryption_tab.primary();
                                } else {
                                    server_tab = server_tab.primary();
                                }
                                if let Some(form) = self.add_account.as_ref() {
                                    let servers = matches!(form.step, AddStep::Servers { .. });
                                    let asking = matches!(form.step, AddStep::Asking);
                                    let manual = match &form.step {
                                        AddStep::Manual(manual) => Some(manual),
                                        _ => None,
                                    };
                                    let browser_note = match &form.step {
                                        AddStep::Browser { note, .. } => Some(note.clone()),
                                        _ => None,
                                    };
                                    let note = match &form.step {
                                        AddStep::Servers { note, .. } => note.clone(),
                                        _ => String::new(),
                                    };
                                    let jmap = match &form.step {
                                        AddStep::Jmap {
                                            proposal,
                                            address,
                                            token,
                                            confirmed,
                                            browser_offer,
                                        } => Some((
                                            proposal.clone(),
                                            address.clone(),
                                            *token,
                                            *confirmed,
                                            *browser_offer,
                                        )),
                                        _ => None,
                                    };
                                    let mut fields = div()
                                        .v_flex()
                                        .gap_2()
                                        .child(
                                            div()
                                                .v_flex()
                                                .gap_1()
                                                .child(
                                                    UiLabel::new(gettext("Your email address"))
                                                        .id("add-account-address-label")
                                                        .text_size(rems(0.85)),
                                                )
                                                .child(
                                                    Input::new(&form.address)
                                                        .id("add-account-address"),
                                                ),
                                        );
                                    if let Some(manual) = manual {
                                        let security = |weak: WeakEntity<MailShell>,
                                                        id: &'static str,
                                                        tls: bool,
                                                        incoming: bool| {
                                            Button::new(id)
                                                .compact()
                                                .label(match tls {
                                                    true => "TLS",
                                                    false => "STARTTLS",
                                                })
                                                .on_click(move |_, _, cx| {
                                                    let _ = weak.update(cx, |this, cx| {
                                                        if let Some(AddStep::Manual(manual)) =
                                                            this.add_account.as_mut().map(|form| &mut form.step)
                                                        {
                                                            match incoming {
                                                                true => manual.incoming_tls = !tls,
                                                                false => manual.smtp_tls = !tls,
                                                            }
                                                        }
                                                        cx.notify();
                                                    });
                                                })
                                        };
                                        let weak = cx.entity().downgrade();
                                        fields = fields
                                            .child(
                                                div()
                                                    .v_flex()
                                                    .gap_1()
                                                    .child(
                                                        UiLabel::new(gettext("Incoming server"))
                                                            .id("add-incoming-label")
                                                            .text_size(rems(0.85)),
                                                    )
                                                    .child(
                                                        div()
                                                            .h_flex()
                                                            .gap_1()
                                                            .child(
                                                                div()
                                                                    .flex_1()
                                                                    .child(Input::new(&manual.incoming_host).id("add-incoming-host")),
                                                            )
                                                            .child(
                                                                div()
                                                                    .w(px(64.))
                                                                    .child(Input::new(&manual.incoming_port).id("add-incoming-port")),
                                                            )
                                                            .child(security(
                                                                weak.clone(),
                                                                "add-incoming-security",
                                                                manual.incoming_tls,
                                                                true,
                                                            )),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .v_flex()
                                                    .gap_1()
                                                    .child(
                                                        UiLabel::new(gettext("Outgoing server"))
                                                            .id("add-outgoing-label")
                                                            .text_size(rems(0.85)),
                                                    )
                                                    .child(
                                                        div()
                                                            .h_flex()
                                                            .gap_1()
                                                            .child(
                                                                div()
                                                                    .flex_1()
                                                                    .child(Input::new(&manual.smtp_host).id("add-smtp-host")),
                                                            )
                                                            .child(
                                                                div()
                                                                    .w(px(64.))
                                                                    .child(Input::new(&manual.smtp_port).id("add-smtp-port")),
                                                            )
                                                            .child(security(
                                                                weak.clone(),
                                                                "add-smtp-security",
                                                                manual.smtp_tls,
                                                                false,
                                                            )),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .v_flex()
                                                    .gap_1()
                                                    .child(
                                                        UiLabel::new(gettext("Password"))
                                                            .id("add-manual-password-label")
                                                            .text_size(rems(0.85)),
                                                    )
                                                    .child(
                                                        Input::new(&manual.password)
                                                            .id("add-manual-password"),
                                                    ),
                                            );
                                    }
                                    if let Some(note) = browser_note {
                                        fields = fields.child(
                                            UiLabel::new(note)
                                                .id("add-browser-note")
                                                .text_size(rems(0.85))
                                                .text_color(colors.muted_foreground),
                                        );
                                    }
                                    if servers {
                                        fields = fields
                                            .child(
                                                UiLabel::new(note)
                                                    .id("add-account-note")
                                                    .text_size(rems(0.85))
                                                    .text_color(colors.muted_foreground),
                                            )
                                            .child(
                                                div()
                                                    .v_flex()
                                                    .gap_1()
                                                    .child(
                                                        UiLabel::new(gettext("Password"))
                                                            .id("add-account-password-label")
                                                            .text_size(rems(0.85)),
                                                    )
                                                    .child(
                                                        Input::new(&form.password)
                                                            .id("add-account-password"),
                                                    ),
                                            );
                                    }
                                    if let Some((proposal, address, token, confirmed, browser_offer)) =
                                        jmap
                                    {
                                        let secret_title =
                                            crate::add_account::jmap_secret_title(token);
                                        fields = fields
                                            .child(
                                                UiLabel::new(crate::add_account::jmap_title(
                                                    &proposal, &address,
                                                ))
                                                .id("add-jmap-title")
                                                .text_size(rems(0.9)),
                                            )
                                            .child(
                                                UiLabel::new(crate::add_account::jmap_found_line(
                                                    &proposal, &address,
                                                ))
                                                .id("add-jmap-lede")
                                                .text_size(rems(0.85))
                                                .text_color(colors.muted_foreground),
                                            )
                                            .child(
                                                UiLabel::new(crate::add_account::session_line(
                                                    &proposal,
                                                ))
                                                .id("add-jmap-session")
                                                .text_size(rems(0.85))
                                                .text_color(colors.muted_foreground),
                                            )
                                            .child(
                                                div()
                                                    .v_flex()
                                                    .gap_1()
                                                    .child(
                                                        UiLabel::new(secret_title)
                                                            .id("add-jmap-secret-label")
                                                            .text_size(rems(0.85)),
                                                    )
                                                    .child(
                                                        Input::new(&form.password)
                                                            .id("add-jmap-secret"),
                                                    ),
                                            );
                                        if browser_offer {
                                            let go =
                                                crate::add_account::can_sign_in_jmap_browser(
                                                    &proposal, confirmed, false,
                                                );
                                            fields = fields
                                                .child(
                                                    Button::new("add-jmap-browser")
                                                        .compact()
                                                        .label(gettext("Sign In With Browser"))
                                                        .disabled(!go)
                                                        .on_click(cx.listener(
                                                            |this, _, _, cx| {
                                                                this.sign_in_jmap_in_browser(cx);
                                                            },
                                                        )),
                                                )
                                                .child(
                                                    UiLabel::new(
                                                        crate::add_account::browser_line(&proposal),
                                                    )
                                                    .id("add-jmap-browser-line")
                                                    .text_size(rems(0.85))
                                                    .text_color(colors.muted_foreground),
                                                );
                                        }
                                        if !crate::add_account::token_only(&proposal) {
                                            fields = fields.child(pref_row(
                                                "add-jmap-token-row",
                                                gettext("Sign In With a Token"),
                                                Checkbox::new("add-jmap-token").checked(token).on_click(
                                                    cx.listener(|this, on: &bool, _, cx| {
                                                        if let Some(form) =
                                                            this.add_account.as_mut()
                                                            && let AddStep::Jmap { token, .. } =
                                                                &mut form.step
                                                        {
                                                            *token = *on;
                                                        }
                                                        cx.notify();
                                                    }),
                                                ),
                                            ));
                                        }
                                        if let Some((heading, body, link)) =
                                            crate::add_account::jmap_hint(&proposal, token)
                                        {
                                            fields = fields
                                                .child(
                                                    UiLabel::new(heading)
                                                        .id("add-jmap-hint-heading")
                                                        .text_size(rems(0.85)),
                                                )
                                                .child(
                                                    UiLabel::new(body)
                                                        .id("add-jmap-hint-body")
                                                        .text_size(rems(0.85))
                                                        .text_color(colors.muted_foreground),
                                                );
                                            if let Some(link) = link {
                                                let opened = link.url.clone();
                                                fields = fields.child(
                                                    Button::new("add-jmap-hint-link")
                                                        .compact()
                                                        .label(link.label)
                                                        .on_click(move |_, _, _| {
                                                            open_external(&opened)
                                                        }),
                                                );
                                            }
                                        }
                                        if crate::add_account::asks_dav_password(&proposal, token)
                                        {
                                            fields = fields.child(
                                                div()
                                                    .v_flex()
                                                    .gap_1()
                                                    .child(
                                                        UiLabel::new(gettext(
                                                            "App Password for Calendar",
                                                        ))
                                                        .id("add-jmap-dav-label")
                                                        .text_size(rems(0.85)),
                                                    )
                                                    .child(
                                                        Input::new(&form.dav_password)
                                                            .id("add-jmap-dav"),
                                                    ),
                                            );
                                        }
                                        if proposal.confirm {
                                            let (agree_title, agree_line) =
                                                crate::add_account::jmap_agree(
                                                    &proposal, &address, token,
                                                );
                                            fields = fields
                                                .child(pref_row(
                                                    "add-jmap-agree-row",
                                                    agree_title,
                                                    Checkbox::new("add-jmap-agree")
                                                        .checked(confirmed)
                                                        .on_click(cx.listener(
                                                            |this, on: &bool, _, cx| {
                                                                if let Some(form) =
                                                                    this.add_account.as_mut()
                                                                    && let AddStep::Jmap {
                                                                        confirmed,
                                                                        ..
                                                                    } = &mut form.step
                                                                {
                                                                    *confirmed = *on;
                                                                }
                                                                cx.notify();
                                                            },
                                                        )),
                                                ))
                                                .child(
                                                    UiLabel::new(agree_line)
                                                        .id("add-jmap-agree-line")
                                                        .text_size(rems(0.85))
                                                        .text_color(colors.muted_foreground),
                                                );
                                        }
                                        if proposal.imap.is_some() {
                                            fields = fields
                                                .child(
                                                    Button::new("add-jmap-imap-instead")
                                                        .compact()
                                                        .label(gettext("Use IMAP Instead"))
                                                        .on_click(cx.listener(
                                                            |this, _, _, cx| {
                                                                let imap = match this
                                                                    .add_account
                                                                    .as_ref()
                                                                    .map(|form| &form.step)
                                                                {
                                                                    Some(AddStep::Jmap {
                                                                        proposal,
                                                                        ..
                                                                    }) => proposal.imap.clone(),
                                                                    _ => None,
                                                                };
                                                                if let (Some(form), Some(imap)) = (
                                                                    this.add_account.as_mut(),
                                                                    imap,
                                                                ) {
                                                                    let note =
                                                                        crate::add_account::found_line(
                                                                            imap.as_ref(),
                                                                        );
                                                                    form.step =
                                                                        AddStep::Servers {
                                                                            proposal: imap,
                                                                            note,
                                                                        };
                                                                    form.focus_password = true;
                                                                }
                                                                cx.notify();
                                                            },
                                                        )),
                                                )
                                                .child(
                                                    UiLabel::new(
                                                        crate::add_account::imap_instead_line(
                                                            &proposal,
                                                        ),
                                                    )
                                                    .id("add-jmap-imap-instead-line")
                                                    .text_size(rems(0.85))
                                                    .text_color(colors.muted_foreground),
                                                );
                                        }
                                    }
                                    if let Some(line) = form.line.clone() {
                                        fields = fields.child(
                                            UiLabel::new(line)
                                                .id("add-account-line")
                                                .text_size(rems(0.85))
                                                .text_color(colors.muted_foreground),
                                        );
                                    }
                                    let _ = asking;
                                    fields
                                } else if let Some(account) = self.pref_remove.clone() {
                                    div()
                                        .v_flex()
                                        .gap_2()
                                        .child(
                                            UiLabel::new(format!(
                                                "{} {}",
                                                account.email,
                                                gettext(
                                                    "leaves this computer, and its mail with it.",
                                                ),
                                            ))
                                            .id("remove-account-body")
                                            .text_size(rems(0.9)),
                                        )
                                } else if let Some(pending) = self.key_report.as_ref() {
                                    let said = &pending.said;
                                    let mut body = div().v_flex().gap_2().child(
                                        UiLabel::new(said.body.clone())
                                            .id("key-import-body")
                                            .text_size(rems(0.9)),
                                    );
                                    if !said.lines.is_empty() {
                                        let mut lines = div().v_flex().gap_1();
                                        for (at, line) in said.lines.iter().enumerate() {
                                            let mut words = div().v_flex().gap_0p5().child(
                                                UiLabel::new(line.title.clone())
                                                    .id(format!("key-import-line-{at}-title")),
                                            );
                                            if let Some(subtitle) = &line.subtitle {
                                                words = words.child(
                                                    UiLabel::new(subtitle.clone())
                                                        .id(format!("key-import-line-{at}-subtitle"))
                                                        .text_size(rems(0.8))
                                                        .text_color(colors.muted_foreground),
                                                );
                                            }
                                            lines = lines.child(
                                                div()
                                                    .h_flex()
                                                    .justify_between()
                                                    .items_center()
                                                    .gap_3()
                                                    .child(words)
                                                    .child(
                                                        UiLabel::new(line.status.clone())
                                                            .id(format!(
                                                                "key-import-line-{at}-status"
                                                            ))
                                                            .text_size(rems(0.8))
                                                            .text_color(colors.muted_foreground),
                                                    ),
                                            );
                                        }
                                        if said.more > 0 {
                                            lines = lines.child(
                                                UiLabel::new(key_import::more_text(said.more))
                                                    .id("key-import-more")
                                                    .text_size(rems(0.85))
                                                    .text_color(colors.muted_foreground),
                                            );
                                        }
                                        body = body.child(lines);
                                    }
                                    body
                                } else {
                                    let mut tabs = div()
                                        .h_flex()
                                        .flex_wrap()
                                        .gap_2()
                                        .child(reading)
                                        .child(accounts_tab)
                                        .child(signatures_tab)
                                        .child(addresses_tab)
                                        .child(server_tab)
                                        .child(startup_tab);
                                    if self.bridge.has_gpg() || self.bridge.has_gpgsm() {
                                        tabs = tabs.child(encryption_tab);
                                    }
                                    div()
                                        .v_flex()
                                        .gap_3()
                                        .child(tabs)
                                        .child(match self.pref_page {
                                            0 => rows,
                                            1 => account_rows,
                                            2 => signature_rows,
                                            3 => address_rows,
                                            4 => server_rows,
                                            5 => startup_rows,
                                            _ => encryption_rows,
                                        })
                                        .child(
                                            UiLabel::new(gettext(
                                                "Both windows read this file, so a change here shows in the GTK window too.",
                                            ))
                                            .id("preferences-footnote")
                                            .text_size(rems(0.8))
                                            .text_color(colors.muted_foreground),
                                        )
                                }
                            })
                            .footer(if self.key_report.is_some() {
                                let close = cx.entity().downgrade();
                                let mut footer = DialogFooter::new().child(
                                    Button::new("key-import-close")
                                        .ghost()
                                        .compact()
                                        .label(gettext("Close"))
                                        .on_click(move |_, _, cx| {
                                            let _ = close.update(cx, |this, cx| {
                                                this.key_report = None;
                                                cx.notify();
                                            });
                                        }),
                                );
                                let retry = self
                                    .key_report
                                    .as_ref()
                                    .filter(|pending| pending.said.retry)
                                    .and_then(|pending| {
                                        pending.bytes.clone().map(|bytes| (pending.kind, bytes))
                                    });
                                if let Some((kind, bytes)) = retry {
                                    let again = cx.entity().downgrade();
                                    footer = footer.child(
                                        Button::new("key-import-retry")
                                            .compact()
                                            .primary()
                                            .label(gettext("Try Again"))
                                            .on_click(move |_, _, cx| {
                                                let bytes = Arc::clone(&bytes);
                                                let _ = again.update(cx, move |this, cx| {
                                                    this.key_report = None;
                                                    this.import_keys(kind, bytes, cx);
                                                });
                                            }),
                                    );
                                }
                                footer
                            } else if self.add_account.is_some() {
                                let cancel = cx.entity().downgrade();
                                let go = cx.entity().downgrade();
                                let manual = matches!(
                                    self.add_account.as_ref().map(|form| &form.step),
                                    Some(AddStep::Manual(_))
                                );
                                let browser = matches!(
                                    self.add_account.as_ref().map(|form| &form.step),
                                    Some(AddStep::Browser { .. })
                                );
                                let label = match self.add_account.as_ref().map(|form| &form.step) {
                                    Some(AddStep::Servers { .. })
                                    | Some(AddStep::Manual(_))
                                    | Some(AddStep::Browser { .. })
                                    | Some(AddStep::Jmap { .. }) => gettext("Sign In"),
                                    Some(AddStep::Asking) => gettext("Looking…"),
                                    _ => gettext("Continue"),
                                };
                                let mut footer = DialogFooter::new().child(
                                    Button::new("add-account-cancel")
                                        .ghost()
                                        .compact()
                                        .label(gettext("Cancel"))
                                        .on_click(move |_, _, cx| {
                                            let _ = cancel.update(cx, |this, cx| {
                                                // Dropping the sender tells
                                                // a waiting browser sign-in
                                                // to stop.
                                                if let Some(form) = this.add_account.as_mut() {
                                                    form.browser_cancel = None;
                                                }
                                                this.add_account = None;
                                                cx.notify();
                                            });
                                        }),
                                );
                                if matches!(
                                    self.add_account.as_ref().map(|form| &form.step),
                                    Some(AddStep::Address)
                                ) {
                                    let servers = cx.entity().downgrade();
                                    footer = footer.child(
                                        Button::new("add-account-servers")
                                            .ghost()
                                            .compact()
                                            .label(gettext("Server Settings…"))
                                            .on_click(move |_, window, cx| {
                                                let _ = servers.update(cx, |this, cx| {
                                                    this.open_server_settings(window, cx);
                                                });
                                            }),
                                    );
                                }
                                let jmap_ready = match self.add_account.as_ref() {
                                    Some(form) => match &form.step {
                                        AddStep::Jmap {
                                            proposal,
                                            confirmed,
                                            ..
                                        } => {
                                            let secret =
                                                form.password.read(cx).value().to_string();
                                            crate::add_account::can_sign_in_jmap(
                                                &secret,
                                                proposal,
                                                *confirmed,
                                                false,
                                            )
                                        }
                                        _ => true,
                                    },
                                    None => true,
                                };
                                footer.child(
                                    Button::new("add-account-go")
                                        .compact()
                                        .primary()
                                        .disabled(!jmap_ready)
                                        .label(label)
                                        .on_click(move |_, _, cx| {
                                            let _ = go.update(cx, |this, cx| {
                                                match (manual, browser) {
                                                    (true, _) => this.sign_in_manual(cx),
                                                    (_, true) => this.sign_in_in_browser(cx),
                                                    _ => this.add_account_step(cx),
                                                }
                                            });
                                        }),
                                )
                            } else if let Some(account) = self.pref_remove.clone() {
                                {
                                    let cancel = cx.entity().downgrade();
                                    let remove = cx.entity().downgrade();
                                    DialogFooter::new()
                                        .child(
                                            Button::new("remove-account-cancel")
                                                .ghost()
                                                .compact()
                                                .label(gettext("Cancel"))
                                                .on_click(move |_, _, cx| {
                                                    let _ = cancel.update(cx, |this, cx| {
                                                        this.pref_remove = None;
                                                        cx.notify();
                                                    });
                                                }),
                                        )
                                        .child(
                                            Button::new("remove-account-yes")
                                                .compact()
                                                // GTK removes in red; the danger
                                                // style is its twin.
                                                .danger()
                                                .label(gettext("Remove"))
                                                .on_click(move |_, _, cx| {
                                                    let _ = remove.update(cx, |this, cx| {
                                                        this.remove_account(account.clone(), cx);
                                                    });
                                                }),
                                        )
                                }
                            } else {
                                DialogFooter::new().child(
                                    Button::new("preferences-close")
                                        .compact()
                                        .primary()
                                        .label(gettext("Close"))
                                        .on_click(move |_, _, cx| {
                                            let _ = close.update(cx, |this, cx| {
                                                // The signatures are saved when
                                                // the dialog closes, as GTK saves
                                                // them when the field is left.
                                                let written: Vec<(String, String)> = this
                                                    .pref_signatures
                                                    .iter()
                                                    .map(|(email, state)| {
                                                        (email.clone(), state.read(cx).value().to_string())
                                                    })
                                                    .collect();
                                                for (email, text) in written {
                                                    let mode = this.bridge.settings().signature_mode(&email, &email);
                                                    let _ = this.bridge.change_settings(
                                                        crate::settings::Change::SenderSignature { email, mode, text },
                                                    );
                                                }
                                                this.pref_signatures.clear();
                                                this.preferences = false;
                                                cx.notify();
                                            });
                                        }),
                                )
                            }
                    )
                    );
            return panes.child(page);
        }
        self.fill_rule_form(window, cx);
        if let Some(form) = self.rule_form.clone() {
            let cancel = cx.entity().downgrade();
            let save = cx.entity().downgrade();
            let mut fields = div().v_flex().gap_1();
            let row = |label: String, input: &Entity<InputState>, id: &str| {
                div()
                    .v_flex()
                    .gap_0p5()
                    .child(UiLabel::new(label).id(format!("{id}-label")))
                    .child(Input::new(input).id(SharedString::from(id.to_string())))
            };
            fields = fields
                .child(row(gettext("From"), &form.from, "rule-from"))
                .child(row(gettext("To"), &form.to, "rule-to"))
                .child(row(gettext("Subject"), &form.subject, "rule-subject"))
                .child(row(
                    gettext("Has the Words"),
                    &form.has_words,
                    "rule-has",
                ))
                .child(row(
                    gettext("Doesn't Have"),
                    &form.not_words,
                    "rule-not",
                ));
            // Six switches in two columns: one column of six overflows
            // the dialog's description, hiding whatever falls below.
            let pairs: Vec<(String, String, bool)> = [
                ("rule-attachment", gettext("Has an Attachment"), form.has_attachment),
                ("rule-skip", gettext("Skip the Inbox"), form.skip_inbox),
                ("rule-read", gettext("Mark as Read"), form.mark_read),
                ("rule-star", gettext("Star It"), form.star),
                ("rule-never-spam", gettext("Never Send to Spam"), form.never_spam),
                ("rule-trash", gettext("Delete It"), form.trash),
            ]
            .into_iter()
            .map(|(id, label, on)| (id.to_string(), label, on))
            .collect();
            let mut switches = div().v_flex().gap_1();
            for pair in pairs.chunks(2) {
                let [left, right] = pair else { continue };
                let mut lane = div().h_flex().gap_2();
                for (id, label, on) in [left.clone(), right.clone()] {
                    let tick = match on {
                        true => "✓ ",
                        false => "☐ ",
                    };
                    let name = id.to_string();
                    lane = lane.child(
                        div().flex_1().child(
                            Button::new(format!("{id}-toggle")).ghost()
                        .compact()
                        .label(format!("{tick}{label}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(form) = this.rule_form.as_mut() {
                                match name.as_str() {
                                    "rule-attachment" => {
                                        form.has_attachment = !form.has_attachment
                                    }
                                    "rule-skip" => form.skip_inbox = !form.skip_inbox,
                                    "rule-read" => form.mark_read = !form.mark_read,
                                    "rule-star" => form.star = !form.star,
                                    "rule-never-spam" => {
                                        form.never_spam = !form.never_spam
                                    }
                                    _ => form.trash = !form.trash,
                                }
                                cx.notify();
                            }
                        }))),
                    );
                    }
                    switches = switches.child(lane);
                }
            fields = fields.child(switches);
            if let Some(error) = self.error.clone() {
                fields = fields.child(UiLabel::new(error).id("rule-form-error"));
            }
            let filing = crate::offered::Filing::of([self.bridge.offers(form.account_id)]);
            if filing == crate::offered::Filing::Labels {
                let picked = match form.label.as_deref() {
                    Some(id) => form
                        .labels
                        .iter()
                        .find(|label| label.id == id)
                        .map(|label| label.name.clone())
                        .unwrap_or_else(|| gettext("Don't Apply a Label")),
                    None => gettext("Don't Apply a Label"),
                };
                let weak = cx.entity().downgrade();
                let menu = Button::new("rule-label")
                    .compact()
                    .label(format!("{}: {picked}", gettext("Apply Label")))
                    .dropdown_menu(move |mut menu, _, _| {
                        let none = weak.clone();
                        menu = menu.item(
                            PopupMenuItem::new(gettext("Don't Apply a Label")).on_click(
                                move |_, _, cx| {
                                    let _ = none.update(cx, |this, cx| {
                                        if let Some(form) = this.rule_form.as_mut() {
                                            form.label = None;
                                            cx.notify();
                                        }
                                    });
                                },
                            ),
                        );
                        for label in form.labels.clone() {
                            let lane = weak.clone();
                            let id = label.id.clone();
                            menu = menu.item(
                                PopupMenuItem::new(label.name.clone().replace('/', " › ")).on_click(
                                    move |_, _, cx| {
                                        let _ = lane.update(cx, |this, cx| {
                                            if let Some(form) = this.rule_form.as_mut() {
                                                form.label = Some(id.clone());
                                                cx.notify();
                                            }
                                        });
                                    },
                                ),
                            );
                        }
                        menu
                    });
                fields = fields.child(menu);
            }
            if !form.unshown.is_empty() {
                fields = fields.child(
                    UiLabel::new(gettext(
                        "This rule also does things this form can't show. Saving keeps them.",
                    ))
                    .id("rule-unshown"),
                );
            }
            let title = match form.editing.is_some() {
                true => gettext("Edit Rule"),
                false => gettext("New Rule"),
            };
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .width(px(480.))
                            .title(UiLabel::new(title).id("rule-form-heading"))
                            .description(
                                div()
                                    .v_flex()
                                    .gap_2()
                                    .max_h(px(420.))
                                    .overflow_y_scrollbar()
                                    .child(fields),
                            )
                            // The form's own footer: kit's Confirm dispatch
                            // leaves synthetic clicks unheard, so these
                            // press straight through like the toggles.
                            .footer(
                                DialogFooter::new()
                                    .child(
                                        Button::new("rule-form-cancel")
                                            .ghost()
                                            .compact()
                                            .label(gettext("Cancel"))
                                            .on_click(move |_, _, cx| {
                                                let _ = cancel.update(cx, |this, cx| {
                                                    this.rule_form = None;
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("rule-form-save")
                                            .compact()
                                            .primary()
                                            .label(gettext("Save"))
                                            .on_click(move |_, _, cx| {
                                                let _ = save.update(cx, |this, cx| {
                                                    this.save_rule_form(cx)
                                                });
                                            }),
                                    ),
                            ),
                    ),
            );
        }
        if let Some((_, _, script)) = self.rule_takeover.clone() {
            let cancel = cx.entity().downgrade();
            let take = cx.entity().downgrade();
            let account = self
                .accounts
                .iter()
                .find(|account| Some(account.id) == self.rules_page.as_ref().map(|page| page.account_id))
                .cloned();
            let provider = account
                .as_ref()
                .map(|account| {
                    mailrs_discover::resolved_provider_name(account.provider_name())
                })
                .unwrap_or_default();
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .width(px(460.))
                            .title(
                                UiLabel::new(fill(
                                    &gettext("Replace “{script}”?"),
                                    &[("script", &script)],
                                ))
                                .id("rule-takeover-heading"),
                            )
                            .description(
                                UiLabel::new(fill(
                                    &gettext(
                                        "{provider} runs one set of rules at a time, and it runs “{script}” now. Penguin Mail's rules would take its place; “{script}” stays on the server, switched off.",
                                    ),
                                    &[("provider", &provider), ("script", &script)],
                                ))
                                .id("rule-takeover-body"),
                            )
                            .ok_text(gettext("Replace"))
                            // GTK replaces in red; the danger style is its twin.
                            .ok_variant(ButtonVariant::Danger)
                            .cancel_text(gettext("Cancel"))
                            .on_ok(move |_, _, cx| {
                                let _ = take.update(cx, |this, cx| this.take_over_rules(cx));
                                true
                            })
                            .on_cancel(move |_, _, cx| {
                                let _ = cancel.update(cx, |this, cx| {
                                    this.rule_takeover = None;
                                    cx.notify();
                                });
                                true
                            }),
                    ),
            );
        }
        if let Some(page) = self.rules_page.as_ref() {
            let close = cx.entity().downgrade();
            let adder = cx.entity().downgrade();
            let mut list = div().v_flex().gap_1().max_h(px(360.)).overflow_y_scrollbar();
            list = list.child(
                Button::new("rule-new")
                    .compact()
                    .label(gettext("New Rule"))
                    .on_click({
                        let adder = adder.clone();
                        move |_, window, cx| {
                            let _ = adder.update(cx, |this, cx| {
                                this.open_rule_form(None, window, cx);
                            });
                        }
                    }),
            );
            match page.list.as_ref() {
                None => {
                    list = list.child(UiLabel::new(gettext("Reading the rules…")).id("rules-reading"));
                }
                Some(read) => {
                    if read.rules.is_empty() && read.elsewhere.is_empty() {
                        list = list.child(
                            UiLabel::new(gettext("This account has no rules.")).id("rules-empty"),
                        );
                    }
                    for (at, rule) in read.rules.iter().enumerate() {
                        let criteria = crate::rules::describe_criteria(&rule.criteria);
                        let names: Vec<Label> = self.label_rows.clone();
                        let action = crate::rules::describe_action(&rule.action, |id| {
                            names
                                .iter()
                                .find(|label| label.id == id)
                                .map(|label| shown_label_name(&label.name))
                        });
                        let mut row = div()
                            .v_flex()
                            .min_w_0()
                            .p_1()
                            .gap_0p5()
                            .child(UiLabel::new(criteria).id(format!("rule-when-{at}")))
                            .child(UiLabel::new(action).id(format!("rule-then-{at}")));
                        if rule.read_only {
                            row = row.child(
                                UiLabel::new(gettext(
                                    "Made elsewhere. Change it where you made it.",
                                ))
                                .id(format!("rule-elsewhere-{at}")),
                            );
                        } else if let Some(id) = rule.id.clone() {
                            let edit_rule = rule.clone();
                            row = row.child(
                                div()
                                    .h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new(format!("rule-edit-{at}"))
                                            .ghost()
                                            .compact()
                                            .label(gettext("Edit"))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_rule_form(
                                                    Some(edit_rule.clone()),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(
                                        Button::new(format!("rule-delete-{at}"))
                                            .ghost()
                                            .compact()
                                            .label(gettext("Delete"))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.delete_rule(id.clone(), cx);
                                            })),
                                    ),
                            );
                        }
                        list = list.child(row);
                    }
                    for (at, held) in read.elsewhere.iter().enumerate() {
                        list = list.child(
                            UiLabel::new(held.clone()).id(format!("rule-held-{at}")),
                        );
                    }
                }
            }
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .show_cancel(false)
                            .width(px(560.))
                            .title(UiLabel::new(gettext("Rules")).id("rules-heading"))
                            .description(list)
                            .ok_text(gettext("Close"))
                            .on_ok(move |_, _, cx| {
                                let _ = close.update(cx, |this, cx| {
                                    this.rules_page = None;
                                    cx.notify();
                                });
                                true
                            }),
                    ),
            );
        }
        if let Some(page) = self.folders.as_ref() {
            use crate::ui::manage_folders::Check;
            let close = cx.entity().downgrade();
            let account = self
                .accounts
                .iter()
                .find(|account| account.id == page.account_id);
            let title = match account {
                Some(account) => fill(
                    &gettext("Folders of {account}"),
                    &[("account", &account.email)],
                ),
                None => gettext("Folders"),
            };
            let query = page.search.read(cx).value().to_string();
            let found = crate::ui::manage_folders::lines(&page.folders, &query, &page.expanded);
            let muted = cx.theme().colors.muted_foreground;
            let mut list = div().v_flex().gap_1().max_h(px(360.)).overflow_y_scrollbar();
            if page.loading {
                list = list.child(UiLabel::new(gettext("Loading…")).id("folders-loading"));
            } else if let Some(problem) = &page.problem {
                list = list
                    .child(
                        UiLabel::new(gettext("Could Not List the Folders"))
                            .id("folders-problem"),
                    )
                    .child(UiLabel::new(problem.clone()).id("folders-reason"));
            } else if found.is_empty() {
                list = list.child(
                    UiLabel::new(gettext("No Matching Folders")).id("folders-empty"),
                );
            }
            for (at, line) in found.iter().enumerate() {
                let mut row = div()
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .id(format!("folder-row-{at}"))
                    .pl(px(line.depth as f32 * 18.));
                if line.children {
                    let said = match line.expanded {
                        true => fill(
                            &gettext("Hide the folders in {folder}"),
                            &[("folder", &line.path)],
                        ),
                        false => fill(
                            &gettext("Show the folders in {folder}"),
                            &[("folder", &line.path)],
                        ),
                    };
                    let path = line.path.clone();
                    row = row.child(
                        Button::new(format!("folder-fold-{at}"))
                            .ghost()
                            .compact()
                            .label(match line.expanded {
                                true => "▾",
                                false => "▸",
                            })
                            .accessibility_label(said)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.flip_folder(path.clone(), cx);
                            })),
                    );
                } else {
                    // A folder with nothing under it keeps the arrow's
                    // room, so the names line up.
                    row = row.child(div().w(px(24.)));
                }
                match line.check {
                    Check::Toggle(on) => {
                        let id = line.id.clone();
                        let path = line.path.clone();
                        row = row.child(
                            Checkbox::new(format!("folder-check-{at}"))
                                .checked(on)
                                .accessibility_label(path)
                                .on_change(cx.listener(move |this, on, _, cx| {
                                    this.set_folder_subscribed(id.clone(), *on, cx);
                                })),
                        );
                    }
                    Check::AlwaysShown => {
                        let said = fill(
                            &gettext("{folder}, always shown"),
                            &[("folder", &line.path)],
                        );
                        row = row.child(
                            Checkbox::new(format!("folder-check-{at}"))
                                .checked(true)
                                .disabled(true)
                                .accessibility_label(said),
                        );
                    }
                    Check::None => {
                        // A parent that holds no mail keeps the box's
                        // room, so the names under it line up.
                        row = row.child(div().w(px(24.)));
                    }
                }
                let mut name = UiLabel::new(line.label.clone()).id(format!("folder-name-{at}"));
                if line.check == Check::None {
                    name = name.text_color(muted);
                }
                list = list.child(row.child(name));
            }
            let mut servers = div().h_flex().flex_wrap().gap_1();
            let imap: Vec<_> = self
                .accounts
                .iter()
                .filter(|account| account.provider == mailrs_domain::Provider::Imap)
                .cloned()
                .collect();
            if imap.len() > 1 {
                for account in imap {
                    let mut button = Button::new(format!("folders-account-{}", account.email))
                        .ghost()
                        .compact()
                        .label(account.email.clone());
                    if account.id == page.account_id {
                        button = button.primary();
                    }
                    let id = account.id;
                    servers = servers.child(button.on_click(cx.listener(
                        move |this, _, _, cx| this.pick_folder_account(id, cx),
                    )));
                }
            }
            let body = div()
                .v_flex()
                .gap_2()
                .child(
                    UiLabel::new(gettext(
                        "The sidebar shows the folders you subscribe to. Inbox and the folders mail is filed into always show.",
                    ))
                    .id("folders-about"),
                )
                .child(servers)
                .child(Input::new(&page.search).cleanable(true).id("folders-search"))
                .child(list);
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .show_cancel(false)
                            .width(px(520.))
                            .title(UiLabel::new(title).id("folders-heading"))
                            .description(body)
                            .ok_text(gettext("Close"))
                            .on_ok(move |_, _, cx| {
                                let _ = close.update(cx, |this, cx| {
                                    this.folders = None;
                                    cx.notify();
                                });
                                true
                            }),
                    ),
            );
        }
        if self.vacation.is_some() {
            let cancel = cx.entity().downgrade();
            let save = cx.entity().downgrade();
            let pending = self.pending_vacation.take();
            let form = self.vacation.as_ref();
            if let (Some(form), Some(reply)) = (form, pending) {
                let day = |at: Option<mailrs_domain::EpochMillis>| {
                    at.and_then(|at| chrono::Local.timestamp_millis_opt(at).single())
                        .map(|at| at.format("%Y-%m-%d").to_string())
                        .unwrap_or_default()
                };
                form.subject
                    .update(cx, |state, cx| state.set_value(reply.subject.clone(), window, cx));
                form.body
                    .update(cx, |state, cx| state.set_value(reply.body.clone(), window, cx));
                form.first
                    .update(cx, |state, cx| state.set_value(day(reply.first_day), window, cx));
                form.last
                    .update(cx, |state, cx| state.set_value(day(reply.last_day), window, cx));
                if let Some(form) = self.vacation.as_mut() {
                    form.enabled = reply.enabled;
                    form.contacts_only = reply.contacts_only;
                    form.domain_only = reply.domain_only;
                }
            }
            if let Some(form) = self.vacation.as_ref() {
                let enabled = form.enabled;
                let contacts_only = form.contacts_only;
                let row = |label: String, input: &Entity<InputState>, id: &str| {
                    let id = id.to_string();
                    div()
                        .v_flex()
                        .gap_0p5()
                        .child(UiLabel::new(label).id(format!("{id}-label")))
                        .child(Input::new(input).id(gpui_kit::SharedString::from(id.clone())))
                };
                let mut fields = div()
                    .v_flex()
                    .gap_2()
                    .child(
                        div()
                            .h_flex()
                            .gap_2()
                            .child({
                                let mut toggle = Button::new("vacation-enabled")
                                    .ghost()
                                    .compact()
                                    .label(gettext("Answer while away"));
                                if enabled {
                                    toggle = toggle.primary();
                                }
                                toggle.on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(form) = this.vacation.as_mut() {
                                        form.enabled = !form.enabled;
                                    }
                                    cx.notify();
                                }))
                            })
                            .child({
                                let mut toggle = Button::new("vacation-contacts")
                                    .ghost()
                                    .compact()
                                    .label(gettext("Only contacts"));
                                if contacts_only {
                                    toggle = toggle.primary();
                                }
                                toggle.on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(form) = this.vacation.as_mut() {
                                        form.contacts_only = !form.contacts_only;
                                    }
                                    cx.notify();
                                }))
                            })
                            .child({
                                let domain_only = form.domain_only;
                                let mut toggle = Button::new("vacation-domain")
                                    .ghost()
                                    .compact()
                                    .label(gettext("Only the Workspace domain"));
                                if domain_only {
                                    toggle = toggle.primary();
                                }
                                toggle.on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(form) = this.vacation.as_mut() {
                                        form.domain_only = !form.domain_only;
                                    }
                                    cx.notify();
                                }))
                            }),
                    )
                    .child(row(gettext("Subject"), &form.subject, "vacation-subject"))
                    .child(row(gettext("Message"), &form.body, "vacation-body"))
                    .child(
                        div()
                            .h_flex()
                            .gap_2()
                            .child(div().flex_1().child(row(
                                gettext("First day"),
                                &form.first,
                                "vacation-first",
                            )))
                            .child(div().flex_1().child(row(
                                gettext("Last day"),
                                &form.last,
                                "vacation-last",
                            ))),
                    );
                let _ = &mut fields;
                return panes.child(
                    dialog_layer()
                        .child(
                            AlertDialog::new(cx)
                                .confirm()
                                .width(px(480.))
                                .title(
                                    UiLabel::new(gettext("Automatic Reply"))
                                        .id("vacation-heading"),
                                )
                                .description(fields)
                                .ok_text(gettext("Save"))
                                .cancel_text(gettext("Cancel"))
                                .on_ok(move |_, _, cx| {
                                    let _ = save.update(cx, |this, cx| this.save_vacation(cx));
                                    true
                                })
                                .on_cancel(move |_, _, cx| {
                                    let _ = cancel.update(cx, |this, cx| {
                                        this.vacation = None;
                                        cx.notify();
                                    });
                                    true
                                }),
                        ),
                );
            }
        }
        if let Some((_, email, sender)) = self.block_question.clone() {
            let cancel = cx.entity().downgrade();
            let block = cx.entity().downgrade();
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .width(px(440.))
                            .title(
                                UiLabel::new(fill(
                                    &gettext("Block {sender}?"),
                                    &[("sender", &sender)],
                                ))
                                .id("block-heading"),
                            )
                            .description(
                                UiLabel::new(fill(
                                    &gettext(
                                        "New mail from {email} goes straight to the Trash. This conversation moves there now. Remove the rule under Rules to unblock.",
                                    ),
                                    &[("email", &email)],
                                ))
                                .id("block-body"),
                            )
                            .ok_text(gettext("Block"))
                            // GTK answers this question in red; the danger
                            // style is its twin.
                            .ok_variant(ButtonVariant::Danger)
                            .cancel_text(gettext("Cancel"))
                            .on_ok(move |_, _, cx| {
                                let _ = block.update(cx, |this, cx| this.block_sender_now(cx));
                                true
                            })
                            .on_cancel(move |_, _, cx| {
                                let _ = cancel.update(cx, |this, cx| {
                                    this.block_question = None;
                                    cx.notify();
                                });
                                true
                            }),
                    ),
            );
        }
        if let Some((account_id, people)) = self.save_offer.clone() {
            let save = cx.entity().downgrade();
            let later = cx.entity().downgrade();
            let label = self
                .accounts
                .iter()
                .find(|account| account.id == account_id)
                .map(|account| account.email.clone())
                .unwrap_or_default();
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .width(px(460.))
                            .title(
                                UiLabel::new(crate::contacts::offer_title(&people, &label))
                                    .id("save-offer-heading"),
                            )
                            .description(
                                UiLabel::new(gettext(
                                    "Save them now, or turn the offer down and never hear of them again.",
                                ))
                                .id("save-offer-body"),
                            )
                            .footer(
                                DialogFooter::new()
                                    .child(
                                        Button::new("save-offer-later")
                                            .ghost()
                                            .compact()
                                            .label(gettext("Not Now"))
                                            .on_click(move |_, _, cx| {
                                                let _ = later.update(cx, |this, cx| {
                                                    this.decline_offered(cx)
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("save-offer-save")
                                            .compact()
                                            .primary()
                                            .label(gettext("Save"))
                                            .on_click(move |_, _, cx| {
                                                let _ = save.update(cx, |this, cx| {
                                                    this.save_offered(cx)
                                                });
                                            }),
                                    ),
                            ),
                    ),
            );
        }
        if let Some(contact) = self.contact_open.clone() {
            let close = cx.entity().downgrade();
            let writer = cx.entity().downgrade();
            let vipper = cx.entity().downgrade();
            let searcher = cx.entity().downgrade();
            let write_to = contact.email().unwrap_or("").to_string();
            let search_name = contact.email().unwrap_or("").to_string();
            let vip_now = !write_to.is_empty() && self.bridge.is_vip(&write_to);
            let mut lines = div().v_flex().gap_1();
            for (at, email) in contact.emails.iter().enumerate() {
                let writer = writer.clone();
                let to = email.clone();
                lines = lines.child(
                    Button::new(format!("contact-card-email-{at}"))
                        .ghost()
                        .compact()
                        .label(email.clone())
                        .on_click(move |_, _, cx| {
                            let _ = writer.update(cx, |this, cx| {
                                this.contact_open = None;
                                this.contacts_view = None;
                                this.write_to_address(to.clone(), cx);
                            });
                        }),
                );
            }
            if let Some(organization) = contact.organization.clone() {
                lines = lines.child(UiLabel::new(organization).id("contact-card-org"));
            }
            if let Some(phone) = contact.phone.clone() {
                lines = lines.child(UiLabel::new(phone).id("contact-card-phone"));
            }
            let vip_label = match vip_now {
                true => gettext("取消重要联系人"),
                false => gettext("标为重要联系人"),
            };
            let vip_name = contact.display().to_string();
            let vip_email = write_to.clone();
            lines = lines.child(
                div()
                    .h_flex()
                    .flex_wrap()
                    .gap_2()
                    .mt_2()
                    .child(
                        Button::new("contact-card-message")
                            .compact()
                            .label(gettext("New Message"))
                            .on_click(move |_, _, cx| {
                                let _ = writer.update(cx, |this, cx| {
                                    this.contact_open = None;
                                    this.contacts_view = None;
                                    this.write_to_address(write_to.clone(), cx);
                                });
                            }),
                    )
                    .child(
                        Button::new("contact-card-vip")
                            .compact()
                            .label(vip_label)
                            .on_click(move |_, _, cx| {
                                let _ = vipper.update(cx, |this, cx| {
                                    this.toggle_vip(vip_name.clone(), vip_email.clone(), cx);
                                });
                            }),
                    )
                    .child(
                        Button::new("contact-card-mail")
                            .compact()
                            .label(gettext("All Their Mail"))
                            .on_click(move |_, _, cx| {
                                let _ = searcher.update(cx, |this, cx| {
                                    this.contact_open = None;
                                    this.contacts_view = None;
                                    this.run_search(format!("from:{search_name}"), cx);
                                });
                            }),
                    ),
            );
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .show_cancel(false)
                            .width(px(420.))
                            .title(
                                UiLabel::new(contact.display().to_string())
                                    .id("contact-card-name"),
                            )
                            .description(lines)
                            .ok_text(gettext("Close"))
                            .on_ok(move |_, _, cx| {
                                let _ = close.update(cx, |this, cx| {
                                    this.contact_open = None;
                                    this.contacts_view = None;
                                    cx.notify();
                                });
                                true
                            }),
                    ),
            );
        }
        if let Some(write) = self.pending_write.as_ref() {
            let send = cx.entity().downgrade();
            let quiet = cx.entity().downgrade();
            let write = write.clone();
            let telling = write.clone();
            let keeping = write.clone();
            let message = match write.guests() {
                true => gettext("Tell the guests about this change?"),
                false => String::new(),
            };
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .width(px(460.))
                            .title(UiLabel::new(gettext("Guests")).id("notify-heading"))
                            .description(
                                UiLabel::new(message).id("notify-body"),
                            )
                            .ok_text(gettext("Tell Guests"))
                            .cancel_text(gettext("Keep Quiet"))
                            .on_ok(move |_, _, cx| {
                                let write = telling.clone();
                                let _ = send.update(cx, move |this, cx| {
                                    this.pending_write = None;
                                    this.write_pending(
                                        write,
                                        mailrs_domain::calendar::Notify::Guests,
                                        cx,
                                    );
                                });
                                true
                            })
                            .on_cancel(move |_, _, cx| {
                                let write = keeping.clone();
                                let _ = quiet.update(cx, move |this, cx| {
                                    this.pending_write = None;
                                    this.write_pending(
                                        write,
                                        mailrs_domain::calendar::Notify::Nobody,
                                        cx,
                                    );
                                });
                                true
                            }),
                    ),
            );
        }
        if self.scope_question.is_some() {
            let cancel = cx.entity().downgrade();
            let this_scope = cx.entity().downgrade();
            let following = cx.entity().downgrade();
            let all = cx.entity().downgrade();
            let choice = |label: String, id: &'static str, entity: gpui::WeakEntity<Self>, scope: mailrs_domain::calendar::series::RepeatScope| {
                Button::new(id).compact().label(label).on_click(move |_, _, cx| {
                    let _ = entity.update(cx, |this, cx| this.save_edited_scope(scope, cx));
                })
            };
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .show_cancel(false)
                            .width(px(520.))
                            .title(
                                UiLabel::new(gettext("Which events change?"))
                                    .id("scope-heading"),
                            )
                            .description(
                                div()
                                    .h_flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(choice(
                                        gettext("This Event"),
                                        "scope-this",
                                        this_scope,
                                        mailrs_domain::calendar::series::RepeatScope::This,
                                    ))
                                    .child(choice(
                                        gettext("This and Following"),
                                        "scope-following",
                                        following,
                                        mailrs_domain::calendar::series::RepeatScope::Following,
                                    ))
                                    .child(choice(
                                        gettext("All Events"),
                                        "scope-all",
                                        all,
                                        mailrs_domain::calendar::series::RepeatScope::All,
                                    )),
                            )
                            .ok_text(gettext("Cancel"))
                            .on_ok(move |_, _, cx| {
                                let _ = cancel.update(cx, |this, cx| {
                                    this.scope_question = None;
                                    cx.notify();
                                });
                                true
                            }),
                    ),
            );
        }
        if let Some(rows) = self.ics_preview.clone() {
            let close = cx.entity().downgrade();
            let add = cx.entity().downgrade();
            let hand = cx.entity().downgrade();
            let picker = cx.entity().downgrade();
            let mut list = div().v_flex().gap_2();
            for (at, (title, when, place)) in rows.iter().enumerate() {
                let mut entry = div()
                    .v_flex()
                    .gap_0p5()
                    .child(UiLabel::new(title.clone()).id(format!("ics-title-{at}")));
                if !when.is_empty() {
                    entry = entry.child(UiLabel::new(when.clone()).id(format!("ics-when-{at}")));
                }
                if !place.is_empty() {
                    entry = entry.child(UiLabel::new(place.clone()).id(format!("ics-place-{at}")));
                }
                list = list.child(entry);
            }
            if rows.is_empty() {
                list = list
                    .child(UiLabel::new(gettext("The file holds no events.")).id("ics-empty"));
            }
            let mut targets = div().h_flex().flex_wrap().gap_2().id("ics-targets");
            for (at, target) in self.ics_targets.iter().enumerate() {
                let label = target.label.clone();
                let mut button = Button::new(format!("ics-target-{at}"))
                    .compact()
                    .label(label);
                if at == self.ics_target {
                    button = button.primary();
                }
                let picker = picker.clone();
                targets = targets.child(button.on_click(move |_, _, cx| {
                    let _ = picker.update(cx, |this, cx| {
                        this.ics_target = at;
                        cx.notify();
                    });
                }));
            }
            if self.ics_targets.is_empty() {
                targets = targets.child(
                    UiLabel::new(gettext("No account here has a calendar to add to."))
                        .id("ics-no-target"),
                );
            }
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .show_cancel(false)
                            .width(px(480.))
                            .title(UiLabel::new(gettext("Calendar File")).id("ics-heading"))
                            .description(
                                div()
                                    .v_flex()
                                    .gap_2()
                                    .max_h(px(360.))
                                    .overflow_y_scrollbar()
                                    .child(list)
                                    .child(targets)
                                    .child(
                                        Button::new("ics-handoff")
                                            .ghost()
                                            .compact()
                                            .label(gettext("Open in Calendar App"))
                                            .on_click(move |_, _, cx| {
                                                let _ = hand.update(cx, |this, cx| {
                                    this.add_calendar_file(cx)
                                });
                                            }),
                                    ),
                            )
                            .ok_text(gettext("Add to Calendar"))
                            .cancel_text(gettext("Close"))
                            .on_ok(move |_, _, cx| {
                                let _ = add.update(cx, |this, cx| this.import_calendar_file(cx));
                                true
                            })
                            .on_cancel(move |_, _, cx| {
                                let _ = close.update(cx, |this, cx| {
                                    this.ics_preview = None;
                                    this.ics_file = None;
                                    this.ics_invitations = Vec::new();
                                    this.ics_targets = Vec::new();
                                    cx.notify();
                                });
                                true
                            }),
                    ),
            );
        }
        if let Some(form) = self.event_form.as_ref() {
            let save = cx.entity().downgrade();
            let cancel = cx.entity().downgrade();
            let row = |label: String, input: &Entity<InputState>, id: &str| {
                let id = id.to_string();
                div()
                    .v_flex()
                    .gap_0p5()
                    .child(UiLabel::new(label).id(format!("{id}-label")))
                    .child(Input::new(input).id(gpui_kit::SharedString::from(id.clone())))
            };
            let all_day = form.all_day;
            let mut fields = div()
                .v_flex()
                .gap_2()
                .child(
                    div()
                        .h_flex()
                        .gap_2()
                        .child(div().flex_1().child(row(gettext("Title"), &form.title, "new-event-title")))
                        .child({
                            let mut toggle =
                                Button::new("event-all-day").ghost().compact().label(gettext("All day"));
                            if all_day {
                                toggle = toggle.primary();
                            }
                            toggle.on_click(cx.listener(|this, _, window, cx| {
                                if let Some(form) = this.event_form.as_mut() {
                                    form.all_day = !form.all_day;
                                    // A day span's Ends is a date: start it
                                    // on the Day it has rather than on the
                                    // hours a timed event ended at.
                                    if form.all_day {
                                        let day = form.day.read(cx).value().to_string();
                                        form.end.update(cx, |state, cx| {
                                            state.set_value(day, window, cx)
                                        });
                                    }
                                }
                                cx.notify();
                            }))
                        }),
                )
                .child(row(
                    match all_day {
                        true => gettext("First day"),
                        false => gettext("Day"),
                    },
                    &form.day,
                    "new-event-day",
                ));
            fields = match all_day {
                true => fields.child(row(gettext("Last day"), &form.end, "new-event-end")),
                false => fields.child(
                    div()
                        .h_flex()
                        .gap_2()
                        .child(div().flex_1().child(row(gettext("Starts"), &form.start, "new-event-start")))
                        .child(div().flex_1().child(row(gettext("Ends"), &form.end, "new-event-end"))),
                ),
            };
            // The guests the field names, each removable on its own;
            // adding one is typing it into the field.
            let guests_words: Vec<String> = form
                .guests
                .read(cx)
                .value()
                .split([',', ';'])
                .map(|email| email.trim().to_string())
                .filter(|email| email.contains('@'))
                .collect();
            let mut chips = div().h_flex().flex_wrap().gap_1();
            for (slot, email) in guests_words.iter().enumerate() {
                let guests = form.guests.clone();
                let email = email.clone();
                chips = chips.child(
                    Button::new(format!("guest-del-{slot}"))
                        .ghost()
                        .compact()
                        .label(format!("{email} ✕"))
                        .on_click(cx.listener(move |_, _, window, cx| {
                            let rest: Vec<String> = guests
                                .read(cx)
                                .value()
                                .split([',', ';'])
                                .map(str::trim)
                                .filter(|kept| kept.contains('@') && !kept.eq_ignore_ascii_case(&email))
                                .map(str::to_string)
                                .collect();
                            guests.update(cx, |state, cx| {
                                state.set_value(rest.join(", "), window, cx)
                            });
                        })),
                );
            }
            fields = fields
                .child(row(gettext("Guests"), &form.guests, "new-event-guests"))
                .child(chips)
                .child(row(
                    gettext("Remind (minutes before)"),
                    &form.remind,
                    "new-event-remind",
                ));
            {
                let repeated = crate::ui::calendar::words::repeat_words(&form.repeat);
                fields = fields.child(
                    div()
                        .h_flex()
                        .items_center()
                        .gap_2()
                        .child(UiLabel::new(gettext("Repeats")).id("new-event-repeat-label"))
                        .child(
                            Button::new("event-repeat")
                                .ghost()
                                .compact()
                                .label(repeated)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(form) = this.event_form.as_mut() {
                                        form.repeat = next_repeat(&form.repeat);
                                    }
                                    cx.notify();
                                })),
                        ),
                );
            }
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .width(px(420.))
                            .title(UiLabel::new(gettext("New Event")).id("new-event-heading"))
                            .description(fields)
                            .ok_text(gettext("Save"))
                            .on_ok(move |_, _, cx| {
                                let _ = save.update(cx, |this, cx| this.save_new_event(cx));
                                true
                            })
                            .on_cancel(move |_, _, cx| {
                                let _ = cancel.update(cx, |this, cx| {
                                    this.event_form = None;
                                    cx.notify();
                                });
                                true
                            }),
                    ),
            );
        }
        if let Some(opened) = self.open_event.clone() {
            // The card GTK shows for an event: the details, with Edit in
            // place of Save, and Close where Cancel sits.
            let close = cx.entity().downgrade();
            let edit = cx.entity().downgrade();
            let eraser = cx.entity().downgrade();
            let editing = opened.index;
            let mut lines = div().v_flex().gap_1().child(
                UiLabel::new(opened.when.clone()).id("event-details-when"),
            );
            let where_line = match opened.place.trim().is_empty() {
                true => opened.calendar.clone(),
                false => format!("{} · {}", opened.calendar, opened.place),
            };
            lines = lines.child(UiLabel::new(where_line).id("event-details-where"));
            if !opened.description.trim().is_empty() {
                lines = lines
                    .child(UiLabel::new(opened.description.clone()).id("event-details-notes"));
            }
            lines = lines.child(
                Button::new("event-details-delete")
                    .ghost()
                    .compact()
                    .label(gettext("Delete"))
                    .on_click(move |_, _, cx| {
                        let _ = eraser.update(cx, |this, cx| {
                            let Some(page) = this.calendar.as_ref() else {
                                return;
                            };
                            let Some(occurrence) = page.occurrences.get(editing).cloned() else {
                                return;
                            };
                            this.open_event = None;
                            this.start_delete(occurrence, cx);
                        });
                    }),
            );
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .width(px(460.))
                            .title(UiLabel::new(opened.title.clone()).id("event-details-title"))
                            .description(lines)
                            .ok_text(gettext("Edit…"))
                            .cancel_text(gettext("Close"))
                            .on_ok(move |_, window, cx| {
                                let _ = edit.update(cx, |this, cx| {
                                    this.open_event = None;
                                    this.open_event_form(Some(editing), None, window, cx);
                                });
                                true
                            })
                            .on_cancel(move |_, _, cx| {
                                let _ = close.update(cx, |this, cx| {
                                    this.open_event = None;
                                    cx.notify();
                                });
                                true
                            }),
                    ),
            );
        }
        if let Some((draft, reason)) = self.pending_readable.clone() {
            // A message the writer meant to encrypt that cannot be: GTK's
            // question, answered readable only when the person says so.
            // GTK defaults to Cancel and closes on Escape, so Enter and
            // Escape both leave the message open; Send Readable is the
            // one button that goes on, in red as GTK draws it.
            let send = cx.entity().downgrade();
            let cancel = cx.entity().downgrade();
            let enter = cx.entity().downgrade();
            let escape = cx.entity().downgrade();
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .width(px(480.))
                            .title(
                                UiLabel::new(gettext("Send Without Encryption?"))
                                    .id("readable-heading"),
                            )
                            .description(
                                UiLabel::new(fill(
                                    &gettext(
                                        "This message was to go out encrypted, and it cannot be. \
                                         {reason}",
                                    ),
                                    &[("reason", &reason)],
                                ))
                                .id("readable-body"),
                            )
                            .footer(
                                DialogFooter::new()
                                    .child(
                                        Button::new("readable-cancel")
                                            .ghost()
                                            .compact()
                                            .label(gettext("Cancel"))
                                            .on_click(move |_, _, cx| {
                                                let _ = cancel.update(cx, |this, cx| {
                                                    this.pending_readable = None;
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("readable-send")
                                            .compact()
                                            .danger()
                                            .label(gettext("Send Readable"))
                                            .on_click(move |_, _, cx| {
                                                let draft = draft.clone();
                                                let _ = send.update(cx, move |this, cx| {
                                                    this.send_readable(draft, cx);
                                                });
                                            }),
                                    ),
                            )
                            .on_ok(move |_, _, cx| {
                                let _ = enter.update(cx, |this, cx| {
                                    this.pending_readable = None;
                                    cx.notify();
                                });
                                true
                            })
                            .on_cancel(move |_, _, cx| {
                                let _ = escape.update(cx, |this, cx| {
                                    this.pending_readable = None;
                                    cx.notify();
                                });
                                true
                            }),
                    ),
            );
        }
        if let Some((draft, sentence)) = self.pending_missing_file.clone() {
            // A message that promises a file and carries none: GTK's
            // question, with the sentence the writer wrote.
            let send = cx.entity().downgrade();
            let back = cx.entity().downgrade();
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .width(px(480.))
                            .title(
                                UiLabel::new(gettext("Attachment Missing?"))
                                    .id("missing-file-heading"),
                            )
                            .description(
                                UiLabel::new(fill(
                                    &gettext(
                                        "The message says “{sentence}” and carries no file.",
                                    ),
                                    &[("sentence", &sentence)],
                                ))
                                .id("missing-file-body"),
                            )
                            .ok_text(gettext("Send Anyway"))
                            .cancel_text(gettext("Add Attachment"))
                            .on_ok(move |_, _, cx| {
                                let draft = draft.clone();
                                let _ = send.update(cx, move |this, cx| {
                                    this.pending_missing_file = None;
                                    this.deliver_compose(draft, cx);
                                });
                                true
                            })
                            .on_cancel(move |_, _, cx| {
                                let _ = back.update(cx, |this, cx| {
                                    this.attach_after_missing_file(cx);
                                });
                                true
                            }),
                    ),
            );
        }
        if self.compose.is_some() {
            // To, Subject and body over the reader: the first composer.
            // The fields build here, where the window is at hand, and
            // stay built while the dialog is open.
            if let Some(compose) = self.compose.as_mut() {
                if compose.to.is_none() {
                    let initial = compose
                        .draft
                        .to
                        .iter()
                        .map(|address| address.email.clone())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let input = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(gettext("To"))
                            .default_value(initial)
                    });
                    cx.subscribe(&input, |this: &mut MailShell, state, event, cx| {
                        if !matches!(event, InputEvent::Change) {
                            return;
                        }
                        let text = state.read(cx).value().to_string();
                        this.query_to_suggestions(&text, cx);
                        this.check_compose_keys(cx);
                    })
                    .detach();
                    compose.to = Some(input);
                }
                if compose.show_cc && compose.cc.is_none() {
                    let initial = compose
                        .draft
                        .cc
                        .iter()
                        .map(|address| address.email.clone())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let input = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(gettext("Cc"))
                            .default_value(initial)
                    });
                    cx.subscribe(&input, |this: &mut MailShell, _, event, cx| {
                        if matches!(event, InputEvent::Change) {
                            this.check_compose_keys(cx);
                        }
                    })
                    .detach();
                    compose.cc = Some(input);
                }
                if compose.show_bcc && compose.bcc.is_none() {
                    let initial = compose
                        .draft
                        .bcc
                        .iter()
                        .map(|address| address.email.clone())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let input = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(gettext("Bcc"))
                            .default_value(initial)
                    });
                    cx.subscribe(&input, |this: &mut MailShell, _, event, cx| {
                        if matches!(event, InputEvent::Change) {
                            this.check_compose_keys(cx);
                        }
                    })
                    .detach();
                    compose.bcc = Some(input);
                }
                if compose.subject.is_none() {
                    let initial = compose.draft.subject.clone();
                    compose.subject = Some(cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(gettext("Subject"))
                            .default_value(initial)
                    }));
                }
                if compose.body.is_none() {
                    let mut initial = compose.draft.markdown.clone();
                    if let Some(quoted) = compose.draft.quoted.as_deref() {
                        initial.push_str(quoted);
                    }
                    let settings = self.bridge.settings();
                    let email = self
                        .accounts
                        .iter()
                        .find(|account| account.id == compose.draft.account_id)
                        .map(|account| account.email.clone())
                        .unwrap_or_default();
                    let spelling = ComposerSpelling {
                        dictionaries: dictionaries_for(&email, &settings),
                        bridge: Arc::clone(&self.bridge),
                    };
                    let reply = compose.draft.quoted.is_some();
                    compose.body = Some(cx.new(|cx| {
                        TextareaState::new(window, cx)
                            .default_value(initial)
                            .spell_checker(spelling)
                    }));
                    // A reply opens on its body, as GTK's composer does:
                    // the person is about to write, not to address.
                    if reply && let Some(body) = compose.body.as_ref() {
                        let handle = body.read(cx).focus_handle(cx);
                        window.focus(&handle, cx);
                    }
                }
                if let Some(words) = compose.pending_insert.take()
                    && let Some(body) = compose.body.clone()
                {
                    body.update(cx, |state, cx| state.insert(words, window, cx));
                }
            }
            let Some(compose) = self.compose.as_ref() else {
                return panes;
            };
            let (Some(to), Some(subject), Some(body)) =
                (compose.to.clone(), compose.subject.clone(), compose.body.clone())
            else {
                return panes;
            };
            let weak = cx.entity().downgrade();
            let close = weak.clone();
            let send = weak.clone();
            // Cc and Bcc wait behind GTK's two buttons under To.
            let (show_cc, show_bcc) = (compose.show_cc, compose.show_bcc);
            let reveal = weak.clone();
            let mut fields = div()
                .v_flex()
                .gap_2()
                .child(Input::new(&to).id("compose-to"));
            if !compose.to_suggestions.is_empty() {
                let mut row = div().h_flex().flex_wrap().gap_1().id("compose-suggestions");
                for address in &compose.to_suggestions {
                    let label = match &address.name {
                        Some(name) if !name.trim().is_empty() => {
                            format!("{name} <{}>", address.email)
                        }
                        _ => address.email.clone(),
                    };
                    let email = address.email.clone();
                    let field = to.clone();
                    let clear = cx.entity().downgrade();
                    row = row.child(
                        Button::new(format!("compose-suggest-{email}"))
                            .ghost()
                            .compact()
                            .label(label)
                            .on_click(move |_, window, cx| {
                                let text = field.read(cx).value().to_string();
                                let (start, _) = crate::contacts::current_token(&text);
                                let next = format!("{}{}, ", &text[..start], email);
                                field.update(cx, |state, cx| {
                                    state.set_value(next.clone(), window, cx);
                                });
                                // The list has said its piece; the field
                                // is empty again for the next address.
                                let _ = clear.update(cx, |this, cx| {
                                    if let Some(compose) = this.compose.as_mut() {
                                        compose.to_suggestions.clear();
                                    }
                                    cx.notify();
                                });
                            }),
                    );
                }
                fields = fields.child(row);
            }
            fields = fields.child({
                    let mut toggles = div().h_flex().gap_2();
                    if !show_cc {
                        toggles = toggles.child(
                            Button::new("compose-cc")
                                .ghost()
                                .compact()
                                .label(gettext("Cc"))
                                .on_click({
                                    let reveal = reveal.clone();
                                    move |_, _, cx| {
                                        let _ = reveal.update(cx, |this, cx| {
                                            if let Some(compose) = this.compose.as_mut() {
                                                compose.show_cc = true;
                                            }
                                            cx.notify();
                                        });
                                    }
                                }),
                        );
                    }
                    if !show_bcc {
                        toggles = toggles.child(
                            Button::new("compose-bcc")
                                .ghost()
                                .compact()
                                .label(gettext("Bcc"))
                                .on_click({
                                    let reveal = cx.entity().downgrade();
                                    move |_, _, cx| {
                                        let _ = reveal.update(cx, |this, cx| {
                                            if let Some(compose) = this.compose.as_mut() {
                                                compose.show_bcc = true;
                                            }
                                            cx.notify();
                                        });
                                    }
                                }),
                        );
                    }
                    toggles
                });
            if show_cc && let Some(cc) = compose.cc.clone() {
                fields = fields.child(Input::new(&cc).id("compose-cc-field"));
            }
            if show_bcc && let Some(bcc) = compose.bcc.clone() {
                fields = fields.child(Input::new(&bcc).id("compose-bcc-field"));
            }
            // GTK's style buttons, as Markdown on a plain body.
            let format_weak = cx.entity().downgrade();
            let mut styles = div().h_flex().gap_1().id("compose-styles");
            for (format, letter, id, name) in [
                (BodyFormat::Bold, "B", "bold", gettext("Bold")),
                (BodyFormat::Italic, "I", "italic", gettext("Italic")),
                (BodyFormat::Monospace, "</>", "code", gettext("Code")),
                (BodyFormat::Bullet, "•", "bullet", gettext("Bulleted List")),
                (BodyFormat::Numbered, "1.", "numbered", gettext("Numbered List")),
                (BodyFormat::Quote, ">", "quote", gettext("Quote")),
            ] {
                let weak = format_weak.clone();
                styles = styles.child(
                    Button::new(format!("compose-style-{id}"))
                        .ghost()
                        .compact()
                        .label(letter)
                        .accessibility_label(name)
                        .on_click(move |_, window, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.format_body(format, window, cx);
                            });
                        }),
                );
            }
            fields = fields
                .child(Input::new(&subject).id("compose-subject"))
                .child(styles)
                .child(Textarea::new(&body).h(px(240.)));
            // The files that go with the message, and the way to add
            // more: GTK's attachment strip above its buttons.
            let attach = cx.entity().downgrade();
            let picture = cx.entity().downgrade();
            // GTK keeps the tools on one line above Send.
            let attach_button = Button::new("compose-attach")
                .ghost()
                .compact()
                .label(gettext("Attach Files…"))
                .on_click(move |_, _, cx| {
                    let _ = attach.update(cx, |this, cx| this.attach_files(cx));
                });
            let picture_button = Button::new("compose-picture")
                .ghost()
                .compact()
                .label(gettext("Insert Picture…"))
                .on_click(move |_, _, cx| {
                    let _ = picture.update(cx, |this, cx| this.insert_pictures(cx));
                });
            // The saved replies, as GTK's Templates menu offers them.
            let templates = compose.templates.clone();
            let picker = cx.entity().downgrade();
            let templates_button = Button::new("compose-templates")
                        .ghost()
                        .compact()
                        .label(gettext("Templates"))
                        .dropdown_menu(move |mut menu, _window, _cx| {
                            if templates.is_empty() {
                                return menu.item(PopupMenuItem::new(gettext(
                                    "No saved replies yet",
                                )));
                            }
                            for template in &templates {
                                let (weak, chosen) = (picker.clone(), template.clone());
                                menu = menu.item(
                                    PopupMenuItem::new(chosen.name.clone()).on_click(
                                        move |_, window, cx| {
                                            let chosen = chosen.clone();
                                            let _ = weak.update(cx, move |this, cx| {
                                                this.fill_template(chosen, window, cx);
                                            });
                                        },
                                    ),
                                );
                            }
                            menu
                        });
            // GTK's More menu: Sign and Encrypt over the engines' note,
            // and Request Read Receipt in a section of its own.
            let more = cx.entity().downgrade();
            let has_engine = compose.has_engine;
            let sign_on = compose.protection.sign;
            let encrypt_on = compose.protection.encrypt;
            let encrypt_available = compose.protection.encrypt_available;
            let encrypt_note = compose.protection.encrypt_note.clone();
            let receipt_on = compose.protection.receipt;
            let more_button = Button::new("compose-more")
                .ghost()
                .compact()
                .label(gettext("More"))
                .dropdown_menu(move |mut menu, _window, _cx| {
                    if has_engine {
                        let toggle = more.clone();
                        menu = menu.item(
                            PopupMenuItem::new(gettext("Sign"))
                                .checked(sign_on)
                                .on_click(move |_, _, cx| {
                                    let _ = toggle.update(cx, |this, cx| {
                                        if let Some(compose) = this.compose.as_mut() {
                                            compose.protection.sign =
                                                !compose.protection.sign;
                                        }
                                        cx.notify();
                                    });
                                }),
                        );
                        let toggle = more.clone();
                        menu = menu.item(
                            PopupMenuItem::new(gettext("Encrypt"))
                                .checked(encrypt_on)
                                .disabled(!encrypt_available)
                                .on_click(move |_, _, cx| {
                                    let _ = toggle.update(cx, |this, cx| {
                                        if let Some(compose) = this.compose.as_mut() {
                                            let on = !compose.protection.encrypt;
                                            compose.protection.chose_encrypt(on);
                                            compose.secret = on;
                                        }
                                        cx.notify();
                                    });
                                }),
                        );
                        menu = menu.item(PopupMenuItem::label(encrypt_note.clone()));
                        menu = menu.item(PopupMenuItem::separator());
                    }
                    let toggle = more.clone();
                    menu.item(
                        PopupMenuItem::new(gettext("Request Read Receipt"))
                            .checked(receipt_on)
                            .on_click(move |_, _, cx| {
                                let _ = toggle.update(cx, |this, cx| {
                                    if let Some(compose) = this.compose.as_mut() {
                                        compose.protection.receipt =
                                            !compose.protection.receipt;
                                    }
                                    cx.notify();
                                });
                            }),
                    )
                });
            let mut files = div().v_flex().gap_1().id("compose-files");
            for (index, file) in compose.draft.attachments.iter().enumerate() {
                let remove = cx.entity().downgrade();
                files = files.child(
                    div()
                        .h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            UiLabel::new(format!(
                                "{} · {}",
                                file.filename,
                                crate::format::human_size(file.data.len() as i64)
                            ))
                            .id(format!("compose-file-{index}")),
                        )
                        .child(
                            Button::new(format!("compose-file-remove-{index}"))
                                .ghost()
                                .compact()
                                .label("✕")
                                .on_click(move |_, _, cx| {
                                    let _ = remove.update(cx, |this, cx| {
                                        if let Some(compose) = this.compose.as_mut() {
                                            compose.draft.attachments.remove(index);
                                        }
                                        cx.notify();
                                    });
                                }),
                        ),
                );
            }
            fields = fields.child(files);
            if let Some(error) = compose.error.as_deref() {
                fields = fields.child(UiLabel::new(error.to_string()).id("compose-error"));
            }
            let save = cx.entity().downgrade();
            let save_button = Button::new("compose-save")
                .ghost()
                .compact()
                .label(gettext("Save Draft"))
                .on_click(move |_, _, cx| {
                    let _ = save.update(cx, |this, cx| this.save_compose(cx));
                });
            fields = fields.child(
                div()
                    .h_flex()
                    .justify_end()
                    .gap_1()
                    .child(attach_button)
                    .child(picture_button)
                    .child(templates_button)
                    .child(more_button)
                    .child(save_button),
            );
            return panes.child(
                dialog_layer()
                    // GTK's composer keys: Cmd+Return or Cmd+Shift+D
                    // sends, Cmd+S saves the draft, Cmd+Shift+A attaches,
                    // and Cmd+B/I/K mark the body up.
                    .on_key_down(cx.listener(
                        |this, event: &gpui_kit::KeyDownEvent, window, cx| {
                            if !event.keystroke.modifiers.secondary(cx) {
                                return;
                            }
                            let shift = event.keystroke.modifiers.shift;
                            let handled = match (shift, event.keystroke.key.as_str()) {
                                (_, "enter") => {
                                    this.send_compose(cx);
                                    true
                                }
                                (true, "d") => {
                                    this.send_compose(cx);
                                    true
                                }
                                (false, "s") => {
                                    this.save_compose(cx);
                                    true
                                }
                                (true, "a") => {
                                    this.attach_files(cx);
                                    true
                                }
                                (true, "p") => {
                                    this.insert_pictures(cx);
                                    true
                                }
                                (false, "b") => {
                                    this.format_body(BodyFormat::Bold, window, cx);
                                    true
                                }
                                (false, "i") => {
                                    this.format_body(BodyFormat::Italic, window, cx);
                                    true
                                }
                                (false, "k") => {
                                    this.format_body(BodyFormat::Monospace, window, cx);
                                    true
                                }
                                _ => false,
                            };
                            if handled {
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .width(px(560.))
                            .title(UiLabel::new(compose.title.clone()).id("compose-heading"))
                            .description(fields)
                            .ok_text(gettext("Send"))
                            .on_ok(move |_, _, cx| {
                                send.update(cx, |this, cx| this.send_compose(cx)).unwrap_or(true)
                            })
                            .on_cancel(move |_, _, cx| {
                                let _ = close.update(cx, |this, cx| {
                                    this.compose = None;
                                    cx.notify();
                                });
                                true
                            }),
                    ),
            );
        }
        if let Some((index, way)) = self.pending_unsubscribe.clone() {
            // One list, about to be left: GTK's question with its words,
            // naming what the way out does.
            let sender = self
                .bodies
                .get(index)
                .map(|b| b.from.clone())
                .filter(|from| !from.trim().is_empty())
                .unwrap_or_else(|| gettext("this list"));
            let line = match &way {
                mailrs_sync::Unsubscribe::OneClick(_) => {
                    gettext("ask the sender to take you off the list")
                }
                mailrs_sync::Unsubscribe::Email { .. } => {
                    let from = self
                        .open
                        .clone()
                        .map(|(account_id, _)| self.unsubscribe_from(account_id))
                        .unwrap_or_default();
                    fill(
                        &gettext("send this request from {address}"),
                        &[("address", &crate::ui::unsubscribe::mask(&from))],
                    )
                }
                mailrs_sync::Unsubscribe::Page(url)
                | mailrs_sync::Unsubscribe::BodyLink(url) => url.clone(),
            };
            let weak = cx.entity().downgrade();
            let close = weak.clone();
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .title(
                                UiLabel::new(
                                    fill(
                                        &gettext("Unsubscribe from {sender}?"),
                                        &[("sender", &sender)],
                                    ),
                                )
                                .id("unsubscribe-heading"),
                            )
                            .description(UiLabel::new(line).id("unsubscribe-line"))
                            .ok_text(gettext("Unsubscribe"))
                            .on_ok(move |_, _, cx| {
                                let _ = weak.update(cx, |this, cx| this.leave_list(cx));
                                true
                            })
                            .on_cancel(move |_, _, cx| {
                                let _ = close.update(cx, |this, cx| {
                                    this.pending_unsubscribe = None;
                                    cx.notify();
                                });
                                true
                            }),
                    ),
            );
        }
        if let Some(pending) = self.pending_link.clone() {
            // The address could pass itself off as another site: the
            // person sees where it really goes before the desktop opens it.
            let close = cx.entity().downgrade();
            let weak = cx.entity().downgrade();
            let url = pending.url.clone();
            return panes.child(
                dialog_layer()
                    .child(
                        AlertDialog::new(cx)
                            .confirm()
                            .title(UiLabel::new(pending.site.clone()).id("link-site"))
                            .description(
                                div()
                                    .v_flex()
                                    .gap_1()
                                    .child(UiLabel::new(pending.address.clone()).id("link-address"))
                                    .child(UiLabel::new(pending.reason.clone()).id("link-reason")),
                            )
                            .ok_text(gettext("Open"))
                            .on_ok(move |_, _, cx| {
                                let url = url.clone();
                                let _ = weak.update(cx, |this, cx| {
                                    this.pending_link = None;
                                    open_external(&url);
                                    cx.notify();
                                });
                                true
                            })
                            .on_cancel(move |_, _, cx| {
                                let _ = close.update(cx, |this, cx| {
                                    this.pending_link = None;
                                    cx.notify();
                                });
                                true
                            }),
                    ),
            );
        }
        if let Some(ask) = self.permission_ask.clone() {
            // A permission the account left out: GTK's question, answered
            // here. Grant Access runs the provider's consent in the
            // browser again; Not Now puts the question away for this run.
            let words = ask
                .permission
                .wording(ask.occasion, &ask.email, ask.provider);
            let grant = cx.entity().downgrade();
            let close = cx.entity().downgrade();
            return panes.child(
                dialog_layer().child(
                    AlertDialog::new(cx)
                        .confirm()
                        .width(px(440.))
                        .title(UiLabel::new(words.heading).id("permission-heading"))
                        .description(UiLabel::new(words.body).id("permission-body"))
                        .footer(
                            DialogFooter::new()
                                .child(
                                    Button::new("permission-later")
                                        .ghost()
                                        .compact()
                                        .label(gettext("Not Now"))
                                        .on_click(move |_, _, cx| {
                                            let _ = close.update(cx, |this, cx| {
                                                this.permission_ask = None;
                                                cx.notify();
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("permission-grant")
                                        .compact()
                                        .primary()
                                        .label(gettext("Grant Access"))
                                        .on_click(move |_, _, cx| {
                                            let _ = grant.update(cx, |this, cx| {
                                                this.grant_access(cx);
                                            });
                                        }),
                                ),
                        ),
                ),
            );
        }
        if let Some(held) = self.smart_trash.clone() {
            // Trashing from a smart mailbox would leave sent messages
            // behind: GTK's question, answered here. Move to Trash
            // carries them along in red, Cancel calls the Trash off, and
            // the tick remembers the answer on the smart mailbox.
            let trash = cx.entity().downgrade();
            let close = cx.entity().downgrade();
            return panes.child(
                dialog_layer().child(
                    AlertDialog::new(cx)
                        .confirm()
                        .width(px(440.))
                        .title(
                            UiLabel::new(gettext("Also Move Sent Messages to Trash?"))
                                .id("smart-trash-heading"),
                        )
                        .description(
                            UiLabel::new(fill(
                                &gettext(
                                    "Sent messages keep these conversations in “{mailbox}”. Move the matching sent messages to Trash too? You can undo this action.",
                                ),
                                &[("mailbox", &held.smart.name)],
                            ))
                            .id("smart-trash-body"),
                        )
                        .footer(
                            DialogFooter::new()
                                .child(
                                    Checkbox::new("smart-trash-remember")
                                        .label(gettext("Don't Ask Again for This Smart Mailbox"))
                                        .checked(self.smart_trash_remember)
                                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                            this.smart_trash_remember = *checked;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("smart-trash-cancel")
                                        .ghost()
                                        .compact()
                                        .label(gettext("Cancel"))
                                        .on_click(move |_, _, cx| {
                                            let _ = close.update(cx, |this, cx| {
                                                this.forget_smart_trash(cx);
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("smart-trash-yes")
                                        .compact()
                                        .danger()
                                        .label(gettext("Move to Trash"))
                                        .on_click(move |_, _, cx| {
                                            let _ = trash.update(cx, |this, cx| {
                                                let remember = this.smart_trash_remember;
                                                this.smart_trash_remember = false;
                                                this.trash_smart(true, remember, cx);
                                            });
                                        }),
                                ),
                        ),
                ),
            );
        }
        let Some(target) = self.pending_erase.clone() else {
            return panes;
        };

        // One message, about to be erased for good: GTK's question with
        // its words, answered here.
        let threading = self.bridge.settings().threading;
        let question = erase_question(&[target], threading, &self.accounts, |id| {
            self.bridge.offers(id)
        });
        let weak = cx.entity().downgrade();
        let close = weak.clone();
        panes.child(
            div()
                .absolute()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    AlertDialog::new(cx)
                        .confirm()
                        .title(UiLabel::new(question.heading).id("erase-heading"))
                        .description(UiLabel::new(question.body).id("erase-body"))
                        .ok_text(question.verb)
                        // GTK erases in red; the danger style is its twin.
                        .ok_variant(ButtonVariant::Danger)
                        .on_ok(move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| this.erase_pending(cx));
                            true
                        })
                        .on_cancel(move |_, _, cx| {
                            let _ = close.update(cx, |this, cx| {
                                this.pending_erase = None;
                                cx.notify();
                            });
                            true
                        }),
                ),
        )
    }
}

// The composer's dictionaries, read once per process: a Hunspell file
// costs long enough that reading it twice would show.
/// What the composer caches per process: the languages, the custom
/// words, and the dictionaries loaded for them.
type CachedDictionaries = (
    Vec<String>,
    Vec<String>,
    std::rc::Rc<crate::ui::composer::spell::Dictionaries>,
);

thread_local! {
    static DICTIONARIES: std::cell::RefCell<Option<CachedDictionaries>> =
        const { std::cell::RefCell::new(None) };
    static INSTALLED_DICTIONARIES: std::cell::RefCell<Option<Vec<String>>> =
        const { std::cell::RefCell::new(None) };
    static LANGUAGE_NAMES: std::cell::OnceCell<crate::language_names::IsoNames> =
        const { std::cell::OnceCell::new() };
}

/// Every language a dictionary is installed for, read once per process:
/// the Spelling rows and the composer ask the same question.
fn installed_dictionaries() -> Vec<String> {
    INSTALLED_DICTIONARIES.with(|cache| {
        cache
            .borrow_mut()
            .get_or_insert_with(crate::ui::composer::spell::installed_languages)
            .clone()
    })
}

/// A dictionary's locale code as a person reads it, from the iso-codes
/// lists read once per process, as GTK's Spelling rows name them.
fn with_language_names<T>(f: impl FnOnce(&crate::language_names::IsoNames) -> T) -> T {
    LANGUAGE_NAMES.with(|names| f(names.get_or_init(crate::language_names::IsoNames::load)))
}

/// The dictionaries for `account_email`'s languages, as GTK's composer
/// asks for them. The first call reads the files; the window may wait a
/// moment for it.
fn dictionaries_for(
    account_email: &str,
    settings: &crate::settings::Settings,
) -> std::rc::Rc<crate::ui::composer::spell::Dictionaries> {
    let wanted = settings
        .spell_languages
        .get(&account_email.to_lowercase())
        .cloned()
        .unwrap_or_default();
    let installed = installed_dictionaries();
    let languages = crate::ui::composer::spell::languages_to_load(
        &wanted,
        &crate::ui::composer::spell::locale_language(),
        &installed,
    );
    let words = settings.spell_words.clone();
    DICTIONARIES.with(|cache| {
        let mut held = cache.borrow_mut();
        if let Some((kept, kept_words, loaded)) = held.as_ref()
            && kept == &languages
            && kept_words == &words
        {
            return std::rc::Rc::clone(loaded);
        }
        let loaded = std::rc::Rc::new(crate::ui::composer::spell::Dictionaries::load(
            &languages, &words,
        ));
        *held = Some((languages.clone(), words.clone(), std::rc::Rc::clone(&loaded)));
        loaded
    })
}

/// The editor's spell checker, over the dictionaries GTK's composer reads
/// its words from: the same words, the same squiggles. It also keeps an
/// accepted word where the next composer reads it, as GTK's Add to
/// Dictionary does.
struct ComposerSpelling {
    dictionaries: std::rc::Rc<crate::ui::composer::spell::Dictionaries>,
    bridge: Arc<Bridge>,
}

impl ComposerSpelling {
    /// Accepts `word` from now on and writes it to the settings file. A
    /// file that cannot be written costs the word its memory only: the
    /// typing goes on.
    fn keep(&self, word: &str) {
        self.dictionaries.remember(word);
        if let Err(error) = self
            .bridge
            .change_settings(crate::settings::Change::KeepWord(word.to_string()))
        {
            tracing::warn!(%error, "could not keep a spelling word");
        }
    }
}

impl gpui_kit::base::input::SpellChecker for ComposerSpelling {
    fn misspelled_words(
        &self,
        text: &str,
        _cx: &gpui_kit::App,
    ) -> Vec<std::ops::Range<usize>> {
        crate::ui::composer::spell::words_in(text)
            .into_iter()
            .filter(|(_, word)| !self.dictionaries.accepts(word))
            .map(|(range, _)| range)
            .collect()
    }

    fn guesses(&self, word: &str, _cx: &gpui_kit::App) -> Vec<gpui_kit::SharedString> {
        self.dictionaries
            .suggest(word)
            .into_iter()
            .take(6)
            .map(gpui_kit::SharedString::from)
            .collect()
    }

    fn learn(&self, word: &str, _cx: &mut gpui_kit::App) {
        self.keep(word);
    }
}

/// What Send does with the gate's answer, away from the window so the
/// Send Readable question can be checked on its own.
enum AfterGate {
    /// Nothing stands in the way.
    Send(crate::compose::Draft),
    /// The writer meant it to go out encrypted and it cannot be: ask, and
    /// send only on Send Readable.
    AskReadable(crate::compose::Draft),
    /// It promises a file it does not carry: ask.
    AskNoFile(crate::compose::Draft, String),
    /// It cannot go, and this says why.
    Refused(String),
}

fn after_gate(gate: crate::compose::Gate, draft: crate::compose::Draft) -> AfterGate {
    match gate {
        crate::compose::Gate::Send => AfterGate::Send(draft),
        crate::compose::Gate::ConfirmReadable => AfterGate::AskReadable(draft),
        crate::compose::Gate::ConfirmNoFile(promise) => {
            AfterGate::AskNoFile(draft, promise.sentence)
        }
        crate::compose::Gate::Refuse(problem) => AfterGate::Refused(problem),
    }
}

/// Which standard would encrypt `draft`, or what the engines said stands
/// in the way: the answer GTK's composer shows under its Encrypt switch,
/// and what the Send Readable question quotes.
async fn encrypting_for(
    bridge: &Bridge,
    draft: &crate::compose::Draft,
) -> Result<crate::protection::Standard, String> {
    let mut addresses: Vec<String> = [&draft.to, &draft.cc, &draft.bcc]
        .into_iter()
        .flat_map(|field| field.iter())
        .map(|address| address.email.trim().to_lowercase())
        .filter(|email| crate::compose::is_address(email))
        .collect();
    addresses.sort();
    addresses.dedup();
    let held = crate::protection::held(bridge.core(), &addresses).await;
    crate::protection::encrypting(&held, !draft.bcc.is_empty())
}

/// The events a `.ics` file names, as title, when and place, the three
/// lines GTK's card shows before anything is added.
fn ics_rows(
    invitations: &[mailrs_domain::invitation::Invitation],
) -> Vec<(String, String, String)> {
    let zone = chrono::Local;
    let mut found = Vec::new();
    for invitation in invitations {
        let when = match &invitation.when {
            Some(mailrs_domain::invitation::When::At {
                starts_at,
                ends_at,
            }) => {
                let Some(from) = zone.timestamp_millis_opt(*starts_at).single() else {
                    continue;
                };
                let to = match ends_at {
                    Some(ends) => zone.timestamp_millis_opt(*ends).single(),
                    None => None,
                };
                match to {
                    Some(to) => format!(
                        "{} – {}",
                        from.format_localized(
                            "%a %-d %b %H:%M",
                            mailrs_domain::translate::date_locale()
                        ),
                        to.format("%H:%M")
                    ),
                    None => from
                        .format_localized("%a %-d %b %H:%M", mailrs_domain::translate::date_locale())
                        .to_string(),
                }
            }
            Some(mailrs_domain::invitation::When::Days { first, last }) => format!(
                "{} – {}",
                first.format_localized("%-d %b", mailrs_domain::translate::date_locale()),
                last.format_localized("%-d %b", mailrs_domain::translate::date_locale())
            ),
            None => String::new(),
        };
        found.push((
            invitation.summary.clone(),
            when,
            invitation.location.clone().unwrap_or_default(),
        ));
    }
    found
}

/// The foreign script a refused rule write would replace, if that is
/// why the server refused, so the window can ask first.
fn would_replace_rule(err: &anyhow::Error) -> Option<String> {
    match err.downcast_ref::<mailrs_sync::SyncError>() {
        Some(mailrs_sync::SyncError::Backend(
            mailrs_sync::BackendError::WouldReplace { script },
        )) => Some(script.clone()),
        _ => None,
    }
}

/// The IANA zone an event names, or UTC when it names none the system
/// knows.
fn zone_name(name: &str) -> chrono_tz::Tz {
    name.parse().unwrap_or(chrono_tz::Tz::UTC)
}

/// The repeat choice after `repeat` in the editor's cycle.
fn next_repeat(
    repeat: &mailrs_domain::calendar::repeat::Repeat,
) -> mailrs_domain::calendar::repeat::Repeat {
    use mailrs_domain::calendar::repeat::Repeat;
    match repeat {
        Repeat::Never => Repeat::EveryDay,
        Repeat::EveryDay => Repeat::EveryWeekday,
        Repeat::EveryWeekday => Repeat::EveryWeek,
        Repeat::EveryWeek => Repeat::EveryMonth,
        Repeat::EveryMonth => Repeat::EveryYear,
        _ => Repeat::Never,
    }
}

/// The keys the shell answers, in GTK's sections and words. Only what
/// the window really binds: a dialog that names a key nothing listens
/// for is worse than none.
fn shortcuts() -> Vec<(String, Vec<(&'static str, &'static str)>)> {
    vec![
        (
            gettext("Reading"),
            vec![
                ("j / k / ↑ / ↓", "Next or previous conversation"),
                ("⌘1 … ⌘9", "Open mailbox 1 to 9"),
                ("/", "Search"),
                ("⌘F", "Find in the conversation"),
                ("⌘⇧N / F5", "Check for mail"),
                ("⌘A", "Select all"),
                ("Esc", "Clear the selection or close Find"),
                ("⌘= / ⌘- / ⌘0", "Bigger or smaller text"),
                ("PgUp / PgDn", "Scroll the conversation"),
                ("⌘O", "Open in a new window"),
                ("⌘⇧O", "Open Mail File…"),
                ("⌘P", "Print"),
                ("⌘⌥U", "View source"),
                ("⌘,", "Preferences"),
                ("⌘B", "Show or hide mailboxes"),
                ("⌘?", "Keyboard Shortcuts"),
                ("⌘W", "Close window"),
            ],
        ),
        (
            gettext("Organizing"),
            vec![
                ("e", "Archive"),
                ("⌘⌥A", "Archive"),
                ("Delete / #", "Move to Trash"),
                ("⌘⇧J", "Junk"),
                ("s / ⌘⇧L", "Flag or unflag"),
                ("⌘⌥1 … ⌘⌥7", "Flag colours"),
                ("u / ⌘⇧U", "Mark read or unread"),
                ("⇧M", "Mute or unmute"),
                ("l / ⌘⌥M", "Labels"),
                ("⌘Z", "Undo"),
            ],
        ),
        (
            gettext("Writing"),
            vec![
                ("c / ⌘N", "New message"),
                ("r / ⌘R", "Reply"),
                ("a / ⌘⇧R", "Reply all"),
                ("f / ⌘⇧F", "Forward"),
                ("⌘↩ / ⌘⇧D", "Send"),
                ("⌘S", "Save Draft"),
                ("⌘⇧A", "Attach Files…"),
                ("⌘⇧P", "Insert Picture…"),
                ("⌘B / ⌘I / ⌘K", "Bold (Ctrl+B)"),
            ],
        ),
    ]
}

/// The first day of the month `months` away from the one `day` is in,
/// for the Remind Me calendar's arrows.
fn shift_month(day: chrono::NaiveDate, months: i32) -> chrono::NaiveDate {
    let mut year = day.year();
    let mut month = day.month() as i32 + months;
    while month < 1 {
        month += 12;
        year -= 1;
    }
    while month > 12 {
        month -= 12;
        year += 1;
    }
    chrono::NaiveDate::from_ymd_opt(year, month as u32, 1).unwrap_or(day)
}

/// What the browser step says for a provider, whether discovery found it
/// or a tile on the first-run page asked for it.
fn browser_note(browser: mailrs_sync::sign_in::Browser) -> String {
    match browser {
        mailrs_sync::sign_in::Browser::Google => {
            gettext("Google signs you in on its own page, which opens in your browser.")
        }
        mailrs_sync::sign_in::Browser::Microsoft => {
            gettext("Microsoft signs you in on its own page, which opens in your browser.")
        }
    }
}

/// The colour a flag's name stands for, the values GTK's stylesheet
/// paints its rows and menus with.
fn flag_rgb(color: FlagColor) -> u32 {
    match color {
        FlagColor::Red => 0xe62d42,
        FlagColor::Orange => 0xed5b00,
        FlagColor::Yellow => 0xe5a50a,
        FlagColor::Green => 0x3a944a,
        FlagColor::Blue => 0x3584e4,
        FlagColor::Purple => 0x9141ac,
        FlagColor::Gray => 0x6f8396,
    }
}

/// GTK's own name for a slot, as Customize Toolbar lists it.
fn slot_label(slot: crate::settings::ToolbarSlot) -> String {
    use crate::settings::ToolbarSlot as Slot;
    match slot {
        Slot::Reply => gettext("Reply"),
        Slot::ReplyAll => gettext("Reply All"),
        Slot::Forward => gettext("Forward"),
        Slot::Edit => gettext("Edit Draft"),
        Slot::Archive => gettext("Archive"),
        Slot::Trash => gettext("Move to Trash"),
        Slot::Junk => gettext("Junk"),
        Slot::Read => gettext("Mark Read or Unread"),
        Slot::Flag => gettext("Flag"),
        Slot::Labels => gettext("Labels or Move to Folder"),
        Slot::Tags => gettext("Tags"),
        Slot::Print => gettext("Print…"),
        Slot::Source => gettext("View Source"),
    }
}

/// The conversation's More menu: the entries GTK's More Actions lists,
/// worded and ordered as GTK has them, built from the mail on screen.
/// The toolbar's More button opens it in a narrow window, and the list's
/// keys open it for a row, so the two doors never drift apart.
struct MoreMenu {
    weak: WeakEntity<MailShell>,
    in_junk: bool,
    empty: bool,
    /// A window of its own has no list selection for Labels and Tags.
    detached: bool,
    filing: crate::offered::Filing,
    label_rows: Vec<Label>,
    applied_labels: std::collections::HashSet<String>,
    label_account: Option<AccountId>,
    single: bool,
    keeps_tags: bool,
    tag_rows: Vec<Label>,
    tag_applied: std::collections::HashSet<String>,
    /// The open message's sender, for Block Sender.
    blockable: Option<(AccountId, String, String)>,
    /// The categories the account sorts into, for Categorize Sender.
    categorize_from: Option<(AccountId, String, Vec<Category>, bool)>,
}

impl MoreMenu {
    /// The menu's items, ready for a button's dropdown or for the row
    /// menu the keys open.
    fn builder(
        &self,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let weak = self.weak.clone();
        let in_junk = self.in_junk;
        let empty = self.empty;
        let detached = self.detached;
        let filing = self.filing;
        let label_rows = self.label_rows.clone();
        let applied_labels = self.applied_labels.clone();
        let label_account = self.label_account;
        let single = self.single;
        let keeps_tags = self.keeps_tags;
        let tag_rows = self.tag_rows.clone();
        let tag_applied = self.tag_applied.clone();
        let blockable = self.blockable.clone();
        let categorize_from = self.categorize_from.clone();
        move |mut menu, window, cx| {
            let junk_label = match in_junk {
                true => gettext("Not Junk"),
                false => gettext("Junk"),
            };
            let junk_weak = weak.clone();
            menu = menu.item(
                PopupMenuItem::new(junk_label)
                    .disabled(empty)
                    .on_click(move |_, _, cx| {
                        let _ = junk_weak.update(cx, |this, cx| {
                            this.junk_from_keyboard(cx);
                        });
                    }),
            );
            menu = menu.separator();
            let flag_weak = weak.clone();
            menu = menu.item(
                PopupMenuItem::new(gettext("Flag or Unflag"))
                    .disabled(empty)
                    .on_click(move |_, _, cx| {
                        let _ = flag_weak.update(cx, |this, cx| {
                            this.star_from_keyboard(cx);
                        });
                    }),
            );
            let read_weak = weak.clone();
            menu = menu.item(
                PopupMenuItem::new(gettext("Mark Read or Unread"))
                    .disabled(empty)
                    .on_click(move |_, _, cx| {
                        let _ = read_weak.update(cx, |this, cx| {
                            this.read_from_keyboard(cx);
                        });
                    }),
            );
            // Labels work on the list's selection, which a window of its
            // own does not have.
            if !detached {
                menu = menu.submenu(
                    filing.menu_item(),
                    window,
                    cx,
                    labels_menu_builder(
                        weak.clone(),
                        filing,
                        label_rows.clone(),
                        applied_labels.clone(),
                        label_account,
                        single,
                        empty,
                    ),
                );
                if keeps_tags {
                    menu = menu.submenu(
                        gettext("Tags…"),
                        window,
                        cx,
                        tags_menu_builder(
                            weak.clone(),
                            tag_rows.clone(),
                            tag_applied.clone(),
                            single,
                        ),
                    );
                }
            }
            menu = menu.separator();
            let print_weak = weak.clone();
            menu = menu.item(
                PopupMenuItem::new(gettext("Print…"))
                    .disabled(empty)
                    .on_click(move |_, _, cx| {
                        let _ = print_weak.update(cx, |this, cx| {
                            this.print_open(cx);
                        });
                    }),
            );
            let source_weak = weak.clone();
            menu = menu.item(
                PopupMenuItem::new(gettext("View Source"))
                    .disabled(empty)
                    .on_click(move |_, _, cx| {
                        let _ = source_weak.update(cx, |this, cx| {
                            this.open_source_window(cx);
                        });
                    }),
            );
            let Some((account_id, sender, shown)) = blockable.clone() else {
                return menu;
            };
            menu = menu.separator();
            let block_weak = weak.clone();
            menu = menu.item(
                PopupMenuItem::new(gettext("Block Sender…")).on_click(
                    move |_, _, cx| {
                        let (block_weak, sender, shown) =
                            (block_weak.clone(), sender.clone(), shown.clone());
                        let _ = block_weak.update(cx, move |this, cx| {
                            this.ask_block(account_id, sender, shown, cx);
                        });
                    },
                ),
            );
            if let Some((account_id, from, choices, enabled)) = categorize_from.clone() {
                let submenu = PopupMenu::build(
                    window,
                    cx,
                    categorize_menu_builder(weak.clone(), account_id, from, choices),
                );
                menu = menu.item(
                    PopupMenuItem::submenu(gettext("Categorize Sender"), submenu)
                        .disabled(!enabled),
                );
            }
            menu
        }
    }
}

/// The thread row's menu while it is up: the menu itself, which holds
/// the focus until dismissed, and the row it points at.
struct RowMenu {
    menu: Entity<PopupMenu>,
    /// The selected row's bounds, as the last frame painted them.
    at: Bounds<Pixels>,
    /// Clears the shell's row menu when the menu dismisses itself.
    _dismissed: Subscription,
}

impl RowMenu {
    /// The menu's layer over the window, under the row it points at
    /// while it fits, and over it otherwise.
    fn layer(&self, window: &Window) -> impl IntoElement {
        deferred(
            anchored().child(
                div()
                    .w(window.bounds().size.width)
                    .h(window.bounds().size.height)
                    .on_scroll(|_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        anchored()
                            .anchor(Anchor::TopLeft)
                            .attach(self.at, Anchor::BottomLeft)
                            .offset(point(px(0.), px(4.)))
                            .snap_to_window_with_margin(px(8.))
                            .child(self.menu.clone()),
                    ),
            ),
        )
        .with_priority(gpui_kit::base::POPUP_PRIORITY)
    }
}

/// The Labels picker's rows, the account's labels ticked where the mail
/// carries them, with its New item. The toolbar's Labels button opens
/// them, and so does the More menu of a window too narrow for it.
fn labels_menu_builder(
    weak: WeakEntity<MailShell>,
    filing: crate::offered::Filing,
    rows: Vec<Label>,
    applied: std::collections::HashSet<String>,
    account: Option<AccountId>,
    single: bool,
    empty: bool,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |mut menu, _, _| {
        menu = menu.label(filing.shortcut_line());
        if empty {
            return menu.item(PopupMenuItem::new(filing.nothing_picked()));
        }
        if !single {
            return menu.item(PopupMenuItem::new(filing.one_account_only()));
        }
        if rows.is_empty() {
            menu = menu.item(PopupMenuItem::new(filing.none_yet()));
        }
        if let Some(account) = account {
            let weak = weak.clone();
            menu = menu.item(
                PopupMenuItem::new(filing.new_item()).on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.ask_new_label(account, cx);
                    });
                }),
            );
        }
        for row in &rows {
            let applied = applied.contains(&row.id);
            let (weak, id) = (weak.clone(), row.id.clone());
            let tick = match applied {
                true => "\u{2713} ",
                false => "",
            };
            let name = format!("{tick}{}", shown_label_name(&row.name));
            menu = menu.item(PopupMenuItem::new(name).on_click(move |_, _, cx| {
                let (id, weak) = (id.clone(), weak.clone());
                let _ = weak.update(cx, |this, cx| {
                    this.toggle_label(id, applied, cx);
                });
            }));
        }
        menu
    }
}

/// The Tags menu's rows, the account's tags ticked where the mail
/// carries them. Outlook makes tags, so there is no New item.
fn tags_menu_builder(
    weak: WeakEntity<MailShell>,
    rows: Vec<Label>,
    applied: std::collections::HashSet<String>,
    single: bool,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |mut menu, _, _| {
        if !single {
            return menu.item(PopupMenuItem::new(gettext(
                "Select mail from one account to tag it.",
            )));
        }
        if rows.is_empty() {
            return menu.item(PopupMenuItem::new(gettext(
                "This account has no tags yet. Make one in Outlook.",
            )));
        }
        for row in &rows {
            let applied = applied.contains(&row.id);
            let (weak, id) = (weak.clone(), row.id.clone());
            let tick = match applied {
                true => "\u{2713} ",
                false => "",
            };
            let name = format!("{tick}{}", shown_label_name(&row.name));
            menu = menu.item(PopupMenuItem::new(name).on_click(move |_, _, cx| {
                let (id, weak) = (id.clone(), weak.clone());
                let _ = weak.update(cx, |this, cx| {
                    this.toggle_label(id, applied, cx);
                });
            }));
        }
        menu
    }
}

/// GTK's Categorize Sender submenu: one item per category the account
/// sorts mail into, each moving the sender's mail there.
fn categorize_menu_builder(
    weak: WeakEntity<MailShell>,
    account_id: AccountId,
    from: String,
    choices: Vec<Category>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |mut menu, _, _| {
        for category in &choices {
            let weak = weak.clone();
            let mail = (account_id, from.clone());
            let label = category.name();
            let choice = *category;
            menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                let (account_id, from) = mail.clone();
                let category = choice;
                let _ = weak.update(cx, move |this, cx| {
                    this.categorize_sender(account_id, from, category, cx);
                });
            }));
        }
        menu
    }
}

/// A row being dragged in Customize Mailboxes, drawn under the pointer
/// while the drag runs, as GTK's own drag icon follows it.
#[derive(Clone)]
struct MailboxDrag(crate::ui::sidebar::sections::Place);

impl Render for MailboxDrag {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(cx.theme().colors.accent)
            .text_color(cx.theme().colors.accent_foreground)
            .child(UiLabel::new(place_label(self.0)))
    }
}

/// A row being dragged in Customize Toolbar, drawn under the pointer
/// while the drag runs, as GTK's own drag icon follows it.
#[derive(Clone)]
struct ToolbarDrag(crate::settings::ToolbarSlot);

impl Render for ToolbarDrag {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(cx.theme().colors.accent)
            .text_color(cx.theme().colors.accent_foreground)
            .child(UiLabel::new(slot_label(self.0)))
    }
}

/// The text a smart mailbox's condition of `field` carries, or empty.
fn condition_value(mailbox: &mailrs_domain::SmartMailbox, field: mailrs_domain::smart::Field) -> String {
    mailbox
        .conditions
        .iter()
        .find(|condition| condition.field == field)
        .map(|condition| condition.value.clone())
        .unwrap_or_default()
}

/// GTK's words for a sidebar place, as Customize Mailboxes lists it.
fn place_label(place: crate::ui::sidebar::sections::Place) -> String {
    use crate::ui::sidebar::sections::Place;
    match place {
        Place::Unified(which) => which.unified_name(),
        Place::Vips => gettext("Important Contacts"),
        Place::FlagColors => gettext("Flag Colours"),
        Place::Outbox => gettext("Outbox"),
        Place::Scheduled => gettext("Send Later"),
        Place::Reminders => gettext("Remind Me"),
        Place::FollowUp => gettext("Follow Up"),
        Place::Folder(folder) => mailrs_sync::mailbox::folder_name(folder),
    }
}

/// The places Customize Mailboxes offers: the rows under Mailboxes, in
/// the order the sidebar would draw them.
fn customizable_places() -> Vec<crate::ui::sidebar::sections::Place> {
    crate::ui::sidebar::sections::LAYOUT[1].1.to_vec()
}

/// Whether a place shows before anyone chooses: the Mailboxes rows do,
/// the ones Favorites already carries do not.
fn place_by_default(place: crate::ui::sidebar::sections::Place) -> bool {
    use crate::ui::sidebar::sections::Place;
    !matches!(
        place,
        Place::Unified(mailrs_sync::mailbox::Standard::Inbox | mailrs_sync::mailbox::Standard::Flagged)
            | Place::FollowUp
    )
}

/// Records whether the sidebar shows `key`, leaving the layout's lists as
/// if it were the default when it is.
fn set_shown(
    layout: &mut crate::settings::SidebarLayout,
    key: &str,
    shown: bool,
    by_default: bool,
) {
    layout.hidden.retain(|item| item != key);
    layout.shown.retain(|item| item != key);
    match shown == by_default {
        true => {}
        false if shown => layout.shown.push(key.into()),
        false => layout.hidden.push(key.into()),
    }
}

/// A label order as positions, the shape `label_rows` sorts by.
fn positions_of(ids: &[String]) -> std::collections::HashMap<String, i64> {
    ids.iter()
        .enumerate()
        .map(|(position, id)| (id.clone(), position as i64))
        .collect()
}

/// One row per folder of an account, in the tree order the sidebar draws.
fn folder_rows(
    labels: &[Label],
    positions: &std::collections::HashMap<String, i64>,
) -> Vec<CustomizeFolder> {
    tree::label_rows(labels, positions)
        .into_iter()
        .map(|row| CustomizeFolder {
            id: row.label.id.clone(),
            name: row.leaf.to_string(),
            depth: row.depth,
        })
        .collect()
}

/// Moves `order` into `wanted`'s order one adjacent step up at a time,
/// asking `move_it` for each, and reports whether it asked for any.
fn place_blocks(
    order: &mut [String],
    wanted: &[String],
    mut move_it: impl FnMut(&[String], &str, isize),
) -> bool {
    let mut moved = false;
    loop {
        let Some(want) = wanted
            .iter()
            .zip(order.iter())
            .find(|(want, current)| !want.eq_ignore_ascii_case(current))
            .map(|(want, _)| want.clone())
        else {
            return moved;
        };
        let Some(at) = order
            .iter()
            .position(|email| email.eq_ignore_ascii_case(&want))
        else {
            return moved;
        };
        let email = order[at].clone();
        move_it(order, &email, -1);
        order.swap(at, at - 1);
        moved = true;
    }
}

/// The layer a dialog sits on: the whole window, dimmed, so the dialog
/// reads as one surface above the window rather than part of it.
fn dialog_layer() -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .absolute()
        .id("dialog-layer")
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui_kit::hsla(0.0, 0.0, 0.0, 0.45))
}

/// One Preferences row: the words on the left, its control on the right.
fn pref_row(id: &str, label: String, control: impl IntoElement) -> impl IntoElement {
    div()
        .id(id.to_string())
        .h_flex()
        .justify_between()
        .items_center()
        .gap_3()
        .child(UiLabel::new(label).id(format!("{id}-label")))
        .child(control)
}

/// One program with the version it reported, for the Encryption page's
/// sentence. A program that would not say leaves the number out rather
/// than guessing at one, as GTK does.
fn named_program(program: &str, version: Option<String>) -> String {
    match version {
        Some(version) => format!("{program} {version}"),
        None => program.to_string(),
    }
}

/// One Encryption page row: what gpg or gpgsm holds, and the Import…
/// button at its end. Both buttons read "Import…", and each keeps its own
/// accessible name, so a screen reader tells them apart.
fn key_row(
    cx: &mut Context<MailShell>,
    id: &'static str,
    title: String,
    subtitle: String,
    accessibility: String,
    kind: Kind,
    busy: bool,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let button = Button::new(SharedString::from(format!("{id}-import")))
        .compact()
        .label(gettext("Import…"))
        .accessibility_label(accessibility)
        .disabled(busy)
        .on_click(cx.listener(move |this, _, _, cx| this.pick_keys(kind, cx)));
    div()
        .id(id.to_string())
        .h_flex()
        .justify_between()
        .items_center()
        .gap_3()
        .child(
            div()
                .v_flex()
                .gap_1()
                .flex_1()
                .child(UiLabel::new(title).id(format!("{id}-title")))
                .child(
                    UiLabel::new(subtitle)
                        .id(format!("{id}-subtitle"))
                        .text_size(rems(0.85))
                        .text_color(colors.muted_foreground),
                ),
        )
        .child(button)
}

/// `text` with the characters an HTML body would read as markup escaped,
/// for the words the print page writes itself.
#[cfg(target_os = "macos")]
fn html_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The colour a calendar's `#rrggbb` names, or grey when it names none.
fn parse_hex_color(color: &str) -> u32 {
    let hex = color.trim().trim_start_matches('#');
    u32::from_str_radix(hex, 16).unwrap_or(0x808080)
}

/// One file as the picker answers: the name the strip shows, its bytes,
/// and the type its extension gives them.
type PickedFile = (String, Vec<u8>, String);

/// Reads the files at `paths`, leaving out any that cannot be read, as
/// GTK's picker does.
fn read_picked_files(paths: &[std::path::PathBuf]) -> Vec<PickedFile> {
    let mut read = Vec::new();
    for path in paths {
        let Ok(data) = std::fs::read(path) else {
            continue;
        };
        let filename = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| gettext("attachment"));
        read.push((filename, data, mime_for(path)));
    }
    read
}

/// Puts the files the picker answered with in the draft being written,
/// where Send, Save Draft and the outbox carry their bytes.
fn add_attachments(draft: &mut crate::compose::Draft, files: Vec<PickedFile>) {
    for (filename, data, mime_type) in files {
        draft
            .attachments
            .push(crate::compose::OutgoingAttachment {
                filename,
                mime_type,
                data: data.into(),
                content_id: None,
            });
    }
}

/// What a file picked for an attachment says it is, by its extension:
/// the common kinds, and the octet stream for the rest. GTK asks gio;
/// this map is the shell's stand-in.
fn mime_for(path: &std::path::Path) -> String {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "pdf" => "application/pdf",
        "txt" | "md" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "ics" => "text/calendar",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "json" => "application/json",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
    .to_string()
}

/// What a body button does to the text: wrap the selection in markers,
/// or add a Markdown prefix to its lines. GTK's composer styles the text
/// itself; a plain body carries the Markdown that becomes those styles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyFormat {
    Bold,
    Italic,
    Monospace,
    Bullet,
    Numbered,
    Quote,
}

/// `text` with `open` and `close` around the selected bytes, or the empty
/// pair at the cursor when nothing is selected.
fn wrap_selection(text: &str, range: std::ops::Range<usize>, open: &str, close: &str) -> String {
    let start = range.start.min(text.len());
    let end = range.end.min(text.len());
    format!(
        "{}{}{}{}{}",
        &text[..start],
        open,
        &text[start..end],
        close,
        &text[end..]
    )
}

/// `text` with the Markdown prefix toggled on the lines the selection
/// touches, as GTK changes the blocks under the cursor.
fn prefix_lines(text: &str, range: std::ops::Range<usize>, prefix: crate::compose::LinePrefix) -> String {
    let start = text[..range.start.min(text.len())]
        .rfind('\n')
        .map_or(0, |at| at + 1);
    let end = text[range.end.min(text.len())..]
        .find('\n')
        .map_or(text.len(), |at| range.end.min(text.len()) + at);
    format!(
        "{}{}{}",
        &text[..start],
        crate::compose::toggle_prefix(&text[start..end], prefix),
        &text[end..]
    )
}

/// Where the desktop puts downloads: what the save dialogs start from,
/// as GTK's do.
fn downloads_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join("Downloads"))
}

/// Opens `bytes`, read from an `.eml` file, as a message of its own in a
/// window titled with its subject, or with `fallback` when it has none.
pub fn open_loose_window(
    bytes: &[u8],
    fallback: Option<String>,
    bridge: Arc<Bridge>,
    shell: Option<WeakEntity<MailShell>>,
    path: std::path::PathBuf,
    cx: &mut gpui_kit::App,
) -> anyhow::Result<()> {
    let parsed = crate::open_thread::loose::parse(bytes);
    let title = match parsed.summary.subject.trim().is_empty() {
        true => fallback.unwrap_or_else(|| gettext("Message")),
        false => parsed.summary.subject.clone(),
    };
    let options = gpui_kit::WindowOptions {
        titlebar: Some(gpui_kit::TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let raw = Arc::new(bytes.to_vec());
    // The size the window opens at is the one the shell draws with, so
    // the two agree from the first frame; with no shell, the setting the
    // app opened with stands.
    let owner = shell.as_ref().and_then(|shell| shell.upgrade());
    let text_size = owner
        .as_ref()
        .map_or_else(|| bridge.text_size(), |shell| shell.read(cx).text_size);
    gpui_kit::open_window(options, cx, move |_, cx| {
        cx.new(|cx| {
            // A change the shell makes to the reading size redraws this
            // window too, as GTK's loose windows follow the setting.
            if let Some(owner) = owner {
                cx.observe(
                    &owner,
                    |this: &mut LooseView, owner: Entity<MailShell>, cx: &mut Context<LooseView>| {
                        let size = owner.read(cx).text_size;
                        if this.text_size != size {
                            this.text_size = size;
                            cx.notify();
                        }
                    },
                )
                .detach();
            }
            LooseView {
                summary: parsed.summary.clone(),
                body: parsed.body.clone(),
                files: parsed.files.clone(),
                toast: None,
                raw: Arc::clone(&raw),
                bridge: Arc::clone(&bridge),
                shell: shell.clone(),
                path: path.clone(),
                text_size,
            }
        })
    })
    .map(|_| ())
}

/// A message read from an `.eml` file: its headers and body, with the
/// files it names, and no mailbox actions, since no store or server has
/// it.
struct LooseView {
    summary: mailrs_mime::Summary,
    body: mailrs_domain::MessageBody,
    /// The bytes of the files the body names, in the attachments' order:
    /// nothing serves them later, so the file's own content is kept.
    files: Vec<Vec<u8>>,
    toast: Option<String>,
    /// The file's bytes, for a reply that quotes it and a forward that
    /// carries its files.
    raw: Arc<Vec<u8>>,
    bridge: Arc<Bridge>,
    /// The main window, where a reply's composer opens; nothing when the
    /// shell has no window to put it in.
    shell: Option<WeakEntity<MailShell>>,
    /// The reading text size the body draws at, kept level with the
    /// shell's own so a change there reaches this window.
    text_size: crate::settings::TextSize,
    path: std::path::PathBuf,
}

impl Render for LooseView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let from = self
            .summary
            .from
            .as_ref()
            .map(|address| match &address.name {
                Some(name) if !name.trim().is_empty() => {
                    format!("{name} <{}>", address.email)
                }
                _ => address.email.clone(),
            })
            .unwrap_or_default();
        let to: Vec<String> = self
            .summary
            .to
            .iter()
            .map(|address| address.email.clone())
            .collect();
        let date = self
            .summary
            .date
            .and_then(chrono::DateTime::from_timestamp_millis)
            .map(|at| at.with_timezone(&chrono::Local).format("%c").to_string())
            .unwrap_or_default();
        let text = self
            .body
            .text
            .clone()
            .or_else(|| self.body.html.as_deref().map(crate::compose::html_to_text))
            .unwrap_or_default();
        let mut lines = div().v_flex().gap_1().id("loose-headers");
        for (at, (name, value)) in [
            (gettext("From"), from),
            (gettext("To"), to.join(", ")),
            (gettext("Subject"), self.summary.subject.clone()),
            (gettext("Date"), date),
        ]
        .into_iter()
        .enumerate()
        {
            if !value.trim().is_empty() {
                lines = lines.child(
                    div()
                        .h_flex()
                        .gap_2()
                        .child(UiLabel::new(name).id(format!("loose-name-{at}")))
                        .child(UiLabel::new(value).id(format!("loose-value-{at}"))),
                );
            }
        }
        // A reply opens the main window's composer: a message from a
        // file has nowhere else to be answered.
        let weak = cx.entity().downgrade();
        let mut actions = div().h_flex().gap_2().id("loose-actions");
        for (kind, label, id) in [
            (crate::compose::ReplyKind::Reply, gettext("Reply"), "loose-reply"),
            (
                crate::compose::ReplyKind::ReplyAll,
                gettext("Reply All"),
                "loose-reply-all",
            ),
            (
                crate::compose::ReplyKind::Forward,
                gettext("Forward"),
                "loose-forward",
            ),
        ] {
            let (weak, bridge, raw, path, shell) = (
                weak.clone(),
                Arc::clone(&self.bridge),
                Arc::clone(&self.raw),
                self.path.clone(),
                self.shell.clone(),
            );
            actions = actions.child(Button::new(id).label(label).on_click(
                move |_, _, cx| {
                    let (weak, bridge, raw, path, shell) = (
                        weak.clone(),
                        Arc::clone(&bridge),
                        Arc::clone(&raw),
                        path.clone(),
                        shell.clone(),
                    );
                    let _ = weak.update(cx, move |_this, cx| {
                        cx.spawn(async move |this, cx| {
                            let draft = bridge
                                .loose_reply_draft(raw.as_ref().clone(), path, kind)
                                .await;
                            let _ = this.update(cx, move |this, cx| {
                                match draft {
                                    Ok(Some(draft)) => match shell.clone() {
                                        Some(shell) => {
                                            let title = draft.subject.clone();
                                            let _ = shell.update(cx, move |shell, cx| {
                                                shell.open_draft(draft, title, cx);
                                            });
                                        }
                                        None => {
                                            this.toast = Some(gettext(
                                                "Add an account to reply or forward",
                                            ));
                                        }
                                    },
                                    Ok(None) => {
                                        this.toast = Some(gettext(
                                            "Add an account to reply or forward",
                                        ));
                                    }
                                    Err(err) => this.toast = Some(err.to_string()),
                                }
                                cx.notify();
                            });
                        })
                        .detach();
                    });
                },
            ));
        }
        let mut page = div()
            .v_flex()
            .gap_2()
            .id("loose-message")
            .child(actions)
            .child(lines);
        page = page.child(
            UiLabel::new(text)
                .id("loose-body")
                // The reading size scales the body, as it scales the
                // reader's plain bodies.
                .text_size(rems(1.02 * self.text_size.zoom() as f32)),
        );
        let weak = cx.entity().downgrade();
        for (at, file) in self.body.attachments.iter().enumerate() {
            let mut row = div().h_flex().items_center().gap_2().child(
                UiLabel::new(format!(
                    "{} · {}",
                    file.filename,
                    crate::format::human_size(file.size)
                ))
                .id(format!("loose-file-{}", file.part_id)),
            );
            if let Some(data) = self.files.get(at).cloned() {
                let (weak, name) = (weak.clone(), file.filename.clone());
                row = row.child(
                    Button::new(format!("loose-save-{at}"))
                        .ghost()
                        .compact()
                        .label(gettext("Save As…"))
                        .on_click(move |_, _, cx| {
                            let (weak, name, data) =
                                (weak.clone(), name.clone(), data.clone());
                            let _ = weak.update(cx, move |_this, cx| {
                                cx.spawn(async move |this, cx| {
                                    let shown =
                                        crate::ui::window::attachment_name(&name);
                                    let mut dialog =
                                        rfd::AsyncFileDialog::new().set_file_name(&shown);
                                    if let Some(downloads) = downloads_dir() {
                                        dialog = dialog.set_directory(downloads);
                                    }
                                    let Some(path) = dialog
                                        .save_file()
                                        .await
                                        .map(|file| file.path().to_path_buf())
                                    else {
                                        return;
                                    };
                                    let written = std::fs::write(path, data);
                                    let _ = this.update(cx, |this, cx| {
                                        this.toast = Some(match written {
                                            Ok(()) => fill(
                                                &gettext("Saved {file}"),
                                                &[("file", &shown)],
                                            ),
                                            Err(err) => fill(
                                                &gettext("Could not save {file}: {reason}"),
                                                &[("file", &shown), ("reason", &err.to_string())],
                                            ),
                                        });
                                        cx.notify();
                                    });
                                })
                                .detach();
                            });
                        }),
                );
            }
            page = page.child(row);
        }
        let mut page_with_toast = div().v_flex().size_full().bg(colors.background);
        if let Some(toast) = &self.toast {
            page_with_toast = page_with_toast.child(
                div().p_2().child(UiLabel::new(toast.clone()).id("loose-toast")),
            );
        }
        page_with_toast.child(
                div()
                    .id("loose-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .p_4()
                    .child(page),
            )
    }
}

/// One attachment's picture in a window of its own, with GTK Quick
/// Look's two buttons.
struct PictureView {
    path: std::path::PathBuf,
    name: String,
    target: mailrs_domain::Target,
    attachment_id: String,
    shell: WeakEntity<MailShell>,
}

impl Render for PictureView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (weak, target, attachment_id, name) = (
            self.shell.clone(),
            self.target.clone(),
            self.attachment_id.clone(),
            self.name.clone(),
        );
        let save = Button::new("picture-save")
            .label(gettext("Save As…"))
            .on_click(move |_, _, cx| {
                let (target, attachment_id, name) = (
                    target.clone(),
                    attachment_id.clone(),
                    name.clone(),
                );
                let _ = weak.update(cx, move |this, cx| {
                    this.save_attachment(target, attachment_id, name, cx);
                });
            });
        let opened = self.path.to_string_lossy().into_owned();
        let open = Button::new("picture-open")
            .label(gettext("Open in Another Program"))
            .on_click(move |_, _, _| open_external(&opened));
        let colors = cx.theme().colors;
        div()
            .v_flex()
            .size_full()
            .bg(colors.background)
            .child(
                div()
                    .h_flex()
                    .gap_2()
                    .items_center()
                    .p_2()
                    .child(UiLabel::new(self.name.clone()).id("picture-title"))
                    .child(open)
                    .child(save),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .items_center()
                    .justify_center()
                    .child(
                        img(self.path.clone())
                            .object_fit(gpui_kit::ObjectFit::Contain)
                            .max_w_full()
                            .max_h_full(),
                    ),
            )
    }
}

/// A message's bytes in a window of their own: monospace, scrolled, and
/// read-only, the way GTK's source window shows them.
struct SourceView {
    text: gpui::SharedString,
}

impl Render for SourceView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        div()
            .id("message-source")
            .size_full()
            .p_3()
            .overflow_y_scroll()
            .font_family("monospace")
            .text_size(rems(0.85))
            .text_color(colors.foreground)
            .child(self.text.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t0() -> std::time::Instant {
        std::time::Instant::now()
    }

    #[::core::prelude::v1::test]
    fn place_blocks_moves_the_wanted_order_one_step_at_a_time() {
        let emails = |list: &[&str]| -> Vec<String> {
            list.iter().map(|email| email.to_string()).collect()
        };
        let mut order = emails(&["a", "b", "c"]);
        let mut asked: Vec<(String, isize)> = Vec::new();
        let moved = place_blocks(&mut order, &emails(&["c", "a", "b"]), |_, email, step| {
            asked.push((email.to_string(), step));
        });
        assert!(moved);
        assert_eq!(order, emails(&["c", "a", "b"]));
        assert_eq!(asked, [("c".to_string(), -1), ("c".to_string(), -1)]);
        let mut order = emails(&["a", "b"]);
        let moved = place_blocks(&mut order, &emails(&["a", "b"]), |_, _, _| unreachable!());
        assert!(!moved);
    }

    /// The writer meant this message encrypted and it cannot be: Send
    /// asks, and the message goes only when Send Readable answers.
    #[::core::prelude::v1::test]
    fn a_message_going_out_readable_is_asked_about_before_it_is_sent() {
        use crate::compose::{Asking, Draft, Gate, SendWhen, gate};
        let mut draft = Draft::new(
            1,
            mailrs_domain::Address {
                name: None,
                email: "dana@example.org".into(),
            },
        );
        draft.to = vec![mailrs_domain::Address {
            name: None,
            email: "ann@example.org".into(),
        }];
        draft.subject = "Menu".into();
        draft.markdown = "Meet at six.".into();
        let now = 1_757_000_000_000;
        let asking = |secret| Asking {
            secret,
            attachments: true,
        };
        let asked = gate(&draft, SendWhen::Now, now, asking(true));
        assert_eq!(asked, Gate::ConfirmReadable);
        assert!(
            matches!(
                after_gate(asked, draft.clone()),
                AfterGate::AskReadable(_)
            ),
            "the question holds the message"
        );
        // Send Readable clears the wish, and the same message goes.
        let answered = gate(&draft, SendWhen::Now, now, asking(false));
        assert_eq!(answered, Gate::Send);
        assert!(
            matches!(after_gate(answered, draft), AfterGate::Send(_)),
            "the question is what stands between the message and the outbox"
        );
    }

    /// A message nothing on this computer can encrypt to leaves Encrypt
    /// off and says which recipient has no key.
    #[::core::prelude::v1::test]
    fn encrypt_is_off_with_the_engines_sentence_when_a_recipient_has_no_key() {
        let mut protection = ProtectionChoices::opening(
            &protection_draft(),
            true,
            &crate::settings::Settings::default(),
        );
        assert!(!protection.encrypt);
        protection.show_keys(
            &crate::protection::Held {
                pgp: Some(vec![
                    protection_key("ann@example.org", true),
                    protection_key("bob@example.org", false),
                ]),
                smime: None,
            },
            false,
        );
        assert!(!protection.encrypt_available);
        assert!(!protection.encrypt);
        assert_eq!(
            protection.encrypt_note,
            fill(
                &gettext("gpg holds no key for {addresses}."),
                &[("addresses", "bob@example.org")]
            )
        );
        let mut draft = protection_draft();
        protection.write(&mut draft);
        assert!(!draft.encrypt);
    }

    /// With a key for every recipient and the setting on, Encrypt opens
    /// on; a choice of the writer's own is left alone.
    #[::core::prelude::v1::test]
    fn encrypt_opens_on_when_a_key_is_held_for_every_recipient() {
        let settings = crate::settings::Settings {
            encrypt_when_possible: true,
            ..Default::default()
        };
        let mut protection = ProtectionChoices::opening(&protection_draft(), true, &settings);
        assert!(!protection.encrypt);
        protection.show_keys(
            &crate::protection::Held {
                pgp: Some(vec![
                    protection_key("ann@example.org", true),
                    protection_key("bob@example.org", true),
                ]),
                smime: None,
            },
            false,
        );
        assert!(protection.encrypt_available);
        assert!(protection.encrypt);
        assert_eq!(
            protection.encrypt_note,
            crate::protection::encrypting_with(crate::protection::Standard::Pgp)
        );
        let mut draft = protection_draft();
        protection.write(&mut draft);
        assert!(draft.encrypt);
        assert_eq!(draft.standard, crate::protection::Standard::Pgp);
        // A choice of the writer's own is not overruled by the setting.
        protection.chose_encrypt(false);
        protection.show_keys(
            &crate::protection::Held {
                pgp: Some(vec![protection_key("ann@example.org", true)]),
                smime: None,
            },
            false,
        );
        assert!(!protection.encrypt);
    }

    /// Sign and Request Read Receipt are the writer's alone: they open
    /// from the settings and the draft, and write into it as set.
    #[::core::prelude::v1::test]
    fn sign_and_receipt_are_written_into_the_draft() {
        let mut draft = protection_draft();
        draft.receipt = true;
        let settings = crate::settings::Settings {
            sign_by_default: true,
            ..Default::default()
        };
        let mut protection = ProtectionChoices::opening(&draft, true, &settings);
        assert!(protection.sign);
        assert!(protection.receipt);
        protection.sign = false;
        protection.receipt = false;
        protection.write(&mut draft);
        assert!(!draft.sign);
        assert!(!draft.receipt);
        // Without an engine neither item is offered, whatever the draft
        // arrived with.
        let signed = crate::compose::Draft {
            sign: true,
            ..protection_draft()
        };
        let protection = ProtectionChoices::opening(&signed, false, &settings);
        assert!(!protection.sign);
        protection.write(&mut draft);
        assert!(!draft.sign);
    }

    fn protection_draft() -> crate::compose::Draft {
        let mut draft = crate::compose::Draft::new(
            1,
            mailrs_domain::Address {
                name: None,
                email: "dana@example.org".into(),
            },
        );
        draft.to = vec![
            mailrs_domain::Address {
                name: None,
                email: "ann@example.org".into(),
            },
            mailrs_domain::Address {
                name: None,
                email: "bob@example.org".into(),
            },
        ];
        draft
    }

    fn protection_key(address: &str, held: bool) -> mailrs_pgp::Recipient {
        mailrs_pgp::Recipient {
            address: address.to_string(),
            key: held.then(|| mailrs_pgp::Key {
                fingerprint: "F".repeat(40),
                user_id: format!("<{address}>"),
                trust: mailrs_pgp::Trust::Unknown,
            }),
        }
    }

    #[::core::prelude::v1::test]
    fn the_dock_badge_counts_every_inbox() {
        let mut counts = Counts::default();
        counts
            .mailboxes
            .insert(Mailbox::Unified(Standard::Inbox), 7);
        counts.mailboxes.insert(
            Mailbox::Standard { account_id: 1, which: Standard::Inbox },
            4,
        );
        counts.mailboxes.insert(
            Mailbox::Standard { account_id: 2, which: Standard::Inbox },
            3,
        );
        assert_eq!(dock_total(&counts), 7);
        counts.mailboxes.insert(Mailbox::Unified(Standard::Inbox), 0);
        assert_eq!(dock_total(&counts), 7);
        assert_eq!(dock_total(&Counts::default()), 0);
    }

    #[::core::prelude::v1::test]
    fn the_tray_lists_mail_accounts_with_the_sidebar_counts() {
        let account = |id, provider| mailrs_domain::Account {
            id,
            email: format!("{id}@example.org"),
            state: mailrs_domain::AccountState::Ok,
            provider,
            provider_name: None,
        };
        let accounts = [
            account(1, mailrs_domain::Provider::Imap),
            account(2, mailrs_domain::Provider::CalDav),
            account(3, mailrs_domain::Provider::Gmail),
        ];
        let mut counts = Counts::default();
        counts
            .mailboxes
            .insert(Mailbox::Unified(Standard::Inbox), 7);
        counts.mailboxes.insert(
            Mailbox::Standard { account_id: 1, which: Standard::Inbox },
            4,
        );
        counts.mailboxes.insert(
            Mailbox::Standard { account_id: 2, which: Standard::Inbox },
            9,
        );
        let (total, rows) = tray_unread(&counts, &accounts);
        assert_eq!(total, 7);
        let rows: Vec<(AccountId, String, i64)> =
            rows.into_iter().map(|row| (row.id, row.email, row.unread)).collect();
        assert_eq!(
            rows,
            [
                (1, "1@example.org".to_string(), 4),
                (3, "3@example.org".to_string(), 0),
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn denied_words_name_the_permission_gtk_asks_for() {
        use crate::permission::{Occasion, Permission};
        let denied = |words: &str| denied_permission(&anyhow::anyhow!(words.to_string()));
        assert_eq!(
            denied("the account has not given permission to change its settings"),
            Some((Permission::Settings, Occasion::Needed))
        );
        assert_eq!(
            denied("the account has not given permission to read its rules"),
            Some((Permission::Settings, Occasion::Needed))
        );
        assert_eq!(
            denied("the account has not given permission to change its rules"),
            Some((Permission::Settings, Occasion::Needed))
        );
        assert_eq!(
            denied("the account has not given permission to read its settings"),
            Some((Permission::Settings, Occasion::Needed))
        );
        assert_eq!(
            denied("the account has not granted contacts access"),
            Some((Permission::Contacts, Occasion::Needed))
        );
        assert_eq!(
            denied("the account has not given permission to change its calendar"),
            Some((Permission::Calendar, Occasion::Needed))
        );
        assert_eq!(
            denied("the account has not given permission to write its calendar"),
            Some((Permission::Calendar, Occasion::Needed))
        );
        assert_eq!(
            denied("the account has not given permission to keep contacts"),
            Some((Permission::ChangeContacts, Occasion::Needed))
        );
        assert_eq!(denied("that account is not connected"), None);
        assert_eq!(denied("the account is gone"), None);
    }

    #[::core::prelude::v1::test]
    fn a_pull_needs_both_distance_and_time_and_fires_once() {
        let mut pull = Pull::default();
        let start = t0();
        assert!(!pull.scroll(true, 0.0, 70.0, start));
        assert!(!pull.scroll(true, 0.0, 70.0, start + Duration::from_millis(100)));
        assert!(pull.fraction() > 0.99);
        // Far enough, but too fast to be deliberate.
        assert!(!pull.scroll(true, 0.0, 1.0, start + Duration::from_millis(100)));
        assert!(pull.scroll(true, 0.0, 1.0, start + Duration::from_millis(400)));
        // Fires once per gesture.
        assert!(!pull.scroll(true, 0.0, 10.0, start + Duration::from_millis(500)));
    }

    #[::core::prelude::v1::test]
    fn a_reversal_or_leaving_the_top_restarts_the_pull() {
        let mut pull = Pull::default();
        let start = t0();
        assert!(!pull.scroll(true, 0.0, 100.0, start));
        assert!(pull.fraction() > 0.0);
        // Scrolling back up resets the distance.
        assert!(!pull.scroll(true, 0.0, -10.0, start + Duration::from_millis(400)));
        assert_eq!(pull.fraction(), 0.0);
        // So does leaving the top.
        assert!(!pull.scroll(true, 0.0, 100.0, start + Duration::from_millis(400)));
        assert!(!pull.scroll(false, 0.0, 100.0, start + Duration::from_millis(800)));
        assert_eq!(pull.fraction(), 0.0);
    }

    fn thread(account_id: AccountId, id: &str) -> mailrs_domain::Target {
        mailrs_domain::Target::thread(account_id, id)
    }

    fn folder(account_id: Option<AccountId>, folder: Folder) -> Mailbox {
        Mailbox::Folder { account_id, folder }
    }

    fn label(account_id: AccountId, id: &str) -> Mailbox {
        Mailbox::Label {
            account_id,
            label_id: id.to_string(),
            name: id.to_string(),
        }
    }

    #[::core::prelude::v1::test]
    fn a_drop_on_the_mailbox_the_mail_is_already_in_says_so() {
        let inbox = Mailbox::Unified(Standard::Inbox);
        assert_eq!(
            drop_decision(&[thread(1, "t1")], &inbox, &inbox, &|_| false, false),
            DropStep::Refuse(gettext("The mail is already there"))
        );
        let account_inbox = Mailbox::Standard {
            account_id: 1,
            which: Standard::Inbox,
        };
        assert_eq!(
            drop_decision(
                &[thread(1, "t1")],
                &account_inbox,
                &account_inbox,
                &|_| false,
                false
            ),
            DropStep::Refuse(gettext("The mail is already there"))
        );
    }

    #[::core::prelude::v1::test]
    fn a_drop_on_another_account_needs_its_server_to_take_the_copy() {
        let inbox = Mailbox::Unified(Standard::Inbox);
        let elsewhere = Mailbox::Standard {
            account_id: 2,
            which: Standard::Inbox,
        };
        assert_eq!(
            drop_decision(&[thread(1, "t1")], &inbox, &elsewhere, &|_| false, false),
            DropStep::Refuse(gettext("Mail cannot go there")),
            "Microsoft's server takes no copy"
        );
        assert_eq!(
            drop_decision(&[thread(1, "t1")], &inbox, &elsewhere, &|_| false, true),
            DropStep::Act(
                MailAction::MoveTo {
                    at: Box::new(elsewhere.clone()),
                },
                Some(moved_to(&elsewhere.title())),
            )
        );
        // Only a folder, a label or the Inbox of one account receives a
        // copy; the Sent folder has nowhere to file it.
        let sent = Mailbox::Standard {
            account_id: 2,
            which: Standard::Sent,
        };
        assert_eq!(
            drop_decision(&[thread(1, "t1")], &inbox, &sent, &|_| false, true),
            DropStep::Refuse(gettext("Mail cannot go there"))
        );
    }

    #[::core::prelude::v1::test]
    fn a_drop_on_a_folder_accounts_label_moves_the_mail_there() {
        let inbox = Mailbox::Standard {
            account_id: 1,
            which: Standard::Inbox,
        };
        let receipts = label(1, "Receipts");
        assert_eq!(
            drop_decision(&[thread(1, "t1")], &inbox, &receipts, &|_| true, false),
            DropStep::Act(
                MailAction::Triage(TriageAction::MoveTo("Receipts".into())),
                Some(moved_to(&receipts.title())),
            )
        );
        // A label account gains the label instead.
        assert_eq!(
            drop_decision(&[thread(1, "t1")], &inbox, &receipts, &|_| false, false),
            DropStep::Act(
                MailAction::Triage(TriageAction::Relabel {
                    add: vec![mailrs_domain::MailSet::Mailbox("Receipts".into())],
                    remove: vec![mailrs_domain::MailSet::Role(
                        mailrs_domain::Role::Inbox
                    )],
                }),
                Some(moved_to(&receipts.title())),
            )
        );
    }

    #[::core::prelude::v1::test]
    fn a_drop_on_archive_archives_and_a_flag_row_flags() {
        let inbox = Mailbox::Unified(Standard::Inbox);
        let archive = folder(None, Folder::Archive);
        assert_eq!(
            drop_decision(&[thread(1, "t1")], &inbox, &archive, &|_| false, false),
            DropStep::Act(MailAction::Triage(TriageAction::Archive), None)
        );
        let red = Mailbox::Flag(FlagColor::Red);
        assert_eq!(
            drop_decision(&[thread(1, "t1")], &inbox, &red, &|_| false, false),
            DropStep::Act(MailAction::Flag(Some(FlagColor::Red)), None)
        );
    }

    #[::core::prelude::v1::test]
    fn a_drop_that_carries_nothing_does_nothing() {
        let inbox = Mailbox::Unified(Standard::Inbox);
        assert_eq!(
            drop_decision(&[], &inbox, &folder(None, Folder::Archive), &|_| false, false),
            DropStep::Nothing
        );
    }

    #[::core::prelude::v1::test]
    fn a_label_row_takes_mail_and_carries_a_label() {
        let receipts = label(1, "Receipts");
        assert!(takes_dropped_mail(&receipts));
        assert_eq!(label_of(&receipts), Some((1, "Receipts")));
        assert_eq!(label_of(&folder(None, Folder::Archive)), None);
    }

    #[::core::prelude::v1::test]
    fn a_hold_rings_once_and_another_rows_beat_takes_its_place() {
        let mut holds = MailHolds::default();
        let ticket = holds.arrived(1);
        assert!(holds.rang(1, ticket));
        assert!(!holds.rang(1, ticket), "a beat rings once");
        let first = holds.arrived(1);
        let second = holds.arrived(2);
        assert!(!holds.rang(1, first), "another row's beat takes over");
        assert!(holds.rang(2, second));
        let ticket = holds.arrived(3);
        holds.left(4);
        assert!(holds.rang(3, ticket), "another row leaving calls off nothing");
        let ticket = holds.arrived(5);
        holds.left(5);
        assert!(!holds.rang(5, ticket), "moving on calls the beat off");
        let ticket = holds.arrived(6);
        holds.left_all();
        assert!(!holds.rang(6, ticket), "a drop calls every beat off");
    }

    fn row(account_id: AccountId, id: &str, at: i64) -> ThreadSummary {
        ThreadSummary {
            account_id,
            id: id.to_string(),
            last_message_at: at,
            ..ThreadSummary::default()
        }
    }

    #[::core::prelude::v1::test]
    fn a_splice_keeps_order_and_leaves_unnamed_rows_alone() {
        let mut rows = vec![row(1, "c", 30), row(1, "b", 20), row(1, "a", 10)];
        splice_into(
            &mut rows,
            &[(1, "b".to_string())],
            vec![row(1, "b", 25), row(1, "d", 5)],
        );
        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, vec!["c", "b", "a", "d"]);
    }

    #[::core::prelude::v1::test]
    fn held_rows_stay_out_of_a_refresh() {
        let held: std::collections::BTreeSet<(AccountId, String)> =
            [(1, "b".to_string())].into_iter().collect();
        let rows = without_inflight(vec![row(1, "a", 10), row(1, "b", 20)], &held);
        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, vec!["a"]);
    }

    #[::core::prelude::v1::test]
    fn selection_state_names_any_unread_and_all_starred() {
        let mut fresh = row(1, "c", 30);
        fresh.unread = true;
        let mut flagged = row(1, "b", 20);
        flagged.starred = true;
        let rows = vec![fresh, flagged, row(1, "a", 10)];
        let both: std::collections::BTreeSet<(AccountId, String)> =
            [(1, "b".to_string()), (1, "c".to_string())]
                .into_iter()
                .collect();
        let state = selection_state(&rows, &both);
        assert!(state.any_unread);
        assert!(!state.all_starred);
        let one: std::collections::BTreeSet<(AccountId, String)> =
            [(1, "b".to_string())].into_iter().collect();
        let state = selection_state(&rows, &one);
        assert!(!state.any_unread);
        assert!(state.all_starred);
    }

    #[::core::prelude::v1::test]
    fn message_menu_offers_filing_marks_and_copies() {
        let message = message_menu::Message {
            id: "m1".to_string(),
            unread: true,
            flagged: false,
            answerable: true,
            sender: Some("ana@example.com".to_string()),
            from: Some("Ana".to_string()),
            alone: true,
            loose: false,
        };
        let offers = crate::offered::offers_for(None);
        let shown: Vec<Item> =
            message_menu::groups(&message, &Mailbox::Unified(Standard::Inbox), offers)
                .into_iter()
                .flatten()
                .filter(|item| supported(*item))
                .collect();
        assert_eq!(
            shown,
            vec![
                Item::Reply,
                Item::ReplyAll,
                Item::Forward,
                Item::Archive,
                Item::Trash,
                Item::MarkRead,
                Item::Flag,
                Item::FlagColor,
                Item::Label,
                Item::Export,
                Item::CopyAddress,
                Item::CopyMailId,
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn the_junk_button_reads_not_junk_in_the_junk_mailbox() {
        let junk = Mailbox::Folder {
            account_id: None,
            folder: Folder::Junk,
        };
        let inbox = Mailbox::Unified(Standard::Inbox);
        assert!(junk.folder() == Some(Folder::Junk));
        assert!(inbox.folder() != Some(Folder::Junk));
    }

    #[::core::prelude::v1::test]
    fn label_names_show_slashes_as_chevrons() {
        assert_eq!(shown_label_name("Work"), "Work");
        assert_eq!(shown_label_name("Work/Clients"), "Work \u{203a} Clients");
    }

    #[::core::prelude::v1::test]
    fn the_label_picker_reads_like_gtk_for_each_shape() {
        use crate::offered::Filing;
        let offers = |_: AccountId| crate::offered::offers_for(None);
        assert_eq!(
            Filing::picker(&[], &[1], offers),
            Filing::of([crate::offered::offers_for(None)])
        );
        assert_eq!(Filing::of([offers(1)]), Filing::Labels);
        assert_eq!(
            Filing::picker(&[1, 2], &[1, 2], offers),
            Filing::across([offers(1), offers(2)])
        );
    }

    #[::core::prelude::v1::test]
    fn each_unsubscribe_header_reads_as_its_way_out() {
        use mailrs_sync::unsubscribe::choose_with_body;
        use mailrs_sync::Unsubscribe;
        assert!(matches!(
            choose_with_body(Some("<https://news.example/u/9>"), true, None),
            Some(Unsubscribe::OneClick(_))
        ));
        assert!(matches!(
            choose_with_body(Some("<mailto:leave@news.example?subject=bye>"), false, None),
            Some(Unsubscribe::Email { .. })
        ));
        assert!(matches!(
            choose_with_body(Some("<https://news.example/u/9>"), false, None),
            Some(Unsubscribe::Page(_))
        ));
        assert!(choose_with_body(None, false, None).is_none());
        assert!(matches!(
            choose_with_body(
                None,
                false,
                Some("<p><a href=\"https://news.example/leave\">Unsubscribe</a></p>")
            ),
            Some(Unsubscribe::BodyLink(_))
        ));
    }

    #[::core::prelude::v1::test]
    fn the_card_tone_says_out_loud_what_its_colour_shows() {
        use crate::protection::Tone;
        assert_eq!(tone_name(Tone::Good), "Checked");
        assert_eq!(tone_name(Tone::Bad), "Warning");
        assert_eq!(tone_name(Tone::Unchecked), "Not checked");
    }

    #[::core::prelude::v1::test]
    fn only_wrapped_or_inline_armored_bodies_reach_an_engine() {
        use crate::protection::Engine;
        use mailrs_domain::{MessageBody, Protection};
        let plain = MessageBody {
            text: Some("hello".to_string()),
            ..MessageBody::default()
        };
        assert_eq!(crate::protection::engine(&plain), None);
        let signed = MessageBody {
            protection: Some(Protection::Signed),
            ..MessageBody::default()
        };
        assert!(matches!(
            crate::protection::engine(&signed),
            Some(Engine::Pgp(_))
        ));
        let smime = MessageBody {
            protection: Some(Protection::SmimeSigned),
            ..MessageBody::default()
        };
        assert!(matches!(
            crate::protection::engine(&smime),
            Some(Engine::Smime(_))
        ));
        let inline = MessageBody {
            text: Some("-----BEGIN PGP SIGNED MESSAGE-----\n\nx\n-----BEGIN PGP SIGNATURE-----\ny\n-----END PGP SIGNATURE-----".to_string()),
            ..MessageBody::default()
        };
        assert!(matches!(
            crate::protection::engine(&inline),
            Some(Engine::Pgp(_))
        ));
    }

    #[::core::prelude::v1::test]
    fn the_answers_read_as_the_cards_buttons() {
        use mailrs_domain::invitation::Answer;
        assert_eq!(Answer::Yes.label(), "Yes");
        assert_eq!(Answer::Maybe.label(), "Maybe");
        assert_eq!(Answer::No.label(), "No");
        assert_eq!(Answer::Yes.said(), "Going");
        assert_eq!(Answer::No.said(), "Not going");
    }

    #[::core::prelude::v1::test]
    fn the_strip_titles_an_event_by_its_summary() {
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:abc-1\r\nSUMMARY:Sprint planning\r\nDTSTART:20261120T090000Z\r\nDTEND:20261120T100000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let invitation = mailrs_domain::invitation::read(ics).expect("an event");
        assert_eq!(invitation.uid, "abc-1");
        assert_eq!(invitation.summary, "Sprint planning");
        assert!(invitation.when.is_some());
    }

    #[::core::prelude::v1::test]
    fn trash_offers_delete_forever_where_the_server_erases() {
        let message = message_menu::Message {
            id: "m1".to_string(),
            unread: false,
            flagged: false,
            answerable: true,
            sender: None,
            from: None,
            alone: true,
            loose: false,
        };
        let offers = mailrs_sync::Offers { delete_forever: true, ..crate::offered::offers_for(None) };
        let trash = Mailbox::Folder {
            account_id: None,
            folder: mailrs_domain::Folder::Trash,
        };
        assert!(message_menu::groups(&message, &trash, offers)
            .into_iter()
            .flatten()
            .any(|item| item == Item::DeleteForever && supported(item)));
        let inbox = Mailbox::Standard {
            account_id: 1,
            which: Standard::Inbox,
        };
        assert!(message_menu::groups(&message, &inbox, offers)
            .into_iter()
            .flatten()
            .all(|item| item != Item::DeleteForever));
    }

    #[::core::prelude::v1::test]
    fn the_erase_question_names_what_it_deletes() {
        let accounts = vec![
            Account {
                id: 1,
                email: "a@gmail.example".to_string(),
                state: mailrs_domain::AccountState::Ok,
                provider: mailrs_domain::Provider::Gmail,
                provider_name: None,
            },
            Account {
                id: 2,
                email: "b@fastmail.example".to_string(),
                state: mailrs_domain::AccountState::Ok,
                provider: mailrs_domain::Provider::Imap,
                provider_name: Some("Fastmail".to_string()),
            },
        ];
        let offers = |id: AccountId| match id {
            1 => mailrs_sync::Offers { delete_forever: true, ..crate::offered::offers_for(None) },
            _ => mailrs_sync::Offers { delete_forever: false, ..crate::offered::offers_for(None) },
        };
        let target = |id: AccountId| mailrs_domain::Target { account_id: id, thread_id: "t".to_string(), message_id: Some("m".to_string()) };
        let one = erase_question(&[target(1)], false, &accounts, offers);
        assert_eq!(one.heading, "Delete This Message Forever?");
        assert!(one.body.contains("Gmail"), "{}", one.body);
        assert_eq!(one.verb, "Delete Forever");
        let two = erase_question(&[target(1), target(2)], false, &accounts, offers);
        assert!(two.body.contains("stays in the Trash"), "{}", two.body);
    }

    #[cfg(target_os = "macos")]
    #[::core::prelude::v1::test]
    fn a_page_script_carries_the_fold_words_and_no_placeholder() {
        let script = page_scripts();
        assert!(script.contains("Show trimmed content"), "{script}");
        assert!(!script.contains("%NAME%"));
        assert!(script.contains("pm-trimmed"));
        assert!(script.contains("window.ipc.postMessage"));
    }

    /// A row's picture is typed from the bytes the account sent, so a
    /// sample that declares a JPEG and hands back a PNG still draws,
    /// and a file that is no picture keeps its row as it was.
    #[::core::prelude::v1::test]
    fn a_rows_picture_comes_from_the_bytes_and_only_pictures_have_one() {
        assert_eq!(picture_signature(b"\x89PNG\r\n\x1a\nrest"), Some(ImageFormat::Png));
        assert_eq!(picture_signature(b"\xff\xd8\xffrest"), Some(ImageFormat::Jpeg));
        assert_eq!(picture_signature(b"GIF89a"), Some(ImageFormat::Gif));
        assert_eq!(picture_signature(b"not a picture"), None);

        let picture = picture_from(b"\x89PNG\r\n\x1a\nrest".to_vec(), "image/jpeg")
            .expect("a JPEG declaration does not stop a PNG");
        assert_eq!(picture.format, ImageFormat::Png);
        assert!(
            picture_from(b"plain text".to_vec(), "application/pdf").is_none(),
            "no MIME type makes a text file draw"
        );

        let attached = |mime: &str, size: i64| mailrs_domain::Attachment {
            part_id: "2".to_string(),
            filename: "ridge.jpg".to_string(),
            mime_type: mime.to_string(),
            size,
            attachment_id: Some("ridge-att".to_string()),
            content_id: None,
        };
        assert!(picture_row(&attached("image/jpeg", THUMBNAIL_LIMIT)));
        assert!(!picture_row(&attached("image/jpeg", THUMBNAIL_LIMIT + 1)));
        assert!(!picture_row(&attached("application/pdf", 1_024)));
    }

    #[::core::prelude::v1::test]
    fn details_leave_out_what_the_headers_do_not_say() {
        let body = ReaderBody {
            from: "Ann Lee".into(),
            sender: Some("ann@example.com".into()),
            to: vec!["me@example.com".into()],
            subject: "Invoice".into(),
            date: "3 Dec 2026".into(),
            ..ReaderBody::default()
        };
        let rows = details_rows(&body);
        let has = |name: &str| rows.iter().any(|(key, _)| key == name);
        assert!(has("from") && has("to") && has("date") && has("subject"));
        assert!(!has("cc") && !has("delivered-to") && !has("security"));
        let from = rows.iter().find(|(key, _)| key == "from").map(|(_, v)| v.clone()).unwrap();
        assert_eq!(from, "Ann Lee <ann@example.com>");

        // A delivery address the To line already names is not repeated; one
        // that only the headers name explains a blind copy or a list.
        let body = ReaderBody {
            to: vec!["me@example.com".into()],
            provenance: mailrs_domain::Provenance {
                delivered_to: Some(vec!["me@example.com".into(), "list@example.com".into()]),
                encrypted: Some(false),
                ..Default::default()
            },
            ..ReaderBody::default()
        };
        let rows = details_rows(&body);
        let delivered = rows.iter().find(|(key, _)| key == "delivered-to").map(|(_, v)| v.clone());
        assert_eq!(delivered.as_deref(), Some("list@example.com"));
        let security = rows.iter().find(|(key, _)| key == "security").map(|(_, v)| v.clone());
        assert_eq!(security.as_deref(), Some("Not encrypted in transit"));
    }

    #[::core::prelude::v1::test]
    fn a_link_that_hides_its_site_asks_first() {
        // A username in the address can spell a domain the link is not on.
        let warned = link_warning("https://paypal.com@evil.example/").expect("a warning");
        assert_eq!(warned.site, "evil.example");
        assert!(warned.reason.contains("username"), "{}", warned.reason);
        // Hidden or direction-changing characters get their own reason.
        assert!(link_warning("https://example.com/\u{202e}gpj").is_some());
        // A plain address asks nothing.
        assert!(link_warning("https://example.com/invoice").is_none());
        assert!(link_warning("mailto:ann@example.com").is_none());
    }

    #[::core::prelude::v1::test]
    fn only_a_link_the_desktop_answers_leaves_the_reader() {
        assert_eq!(
            external_target("https://example.com/a?b=1"),
            Some("https://example.com/a?b=1")
        );
        assert_eq!(external_target("http://example.com"), Some("http://example.com"));
        assert_eq!(external_target("mailto:ann@example.com"), Some("mailto:ann@example.com"));
        // An action inside the reader, and a scheme with no one behind it,
        // stay put.
        assert_eq!(external_target("mailrs:contact/ann@example.com"), None);
        assert_eq!(external_target("mailrs-cid:1/m/0/logo"), None);
        assert_eq!(external_target("javascript:alert(1)"), None);
        assert_eq!(external_target("about:blank"), None);
    }

    #[::core::prelude::v1::test]
    fn a_due_reminder_posts_the_gtk_words_and_buttons() {
        use crate::event_reminders::notice::{self, Button};
        use crate::event_reminders::plan;
        use mailrs_domain::calendar::{
            Access, Calendar, Event, Occurrence, Reminder, ReminderMethod,
        };
        use mailrs_store::event_reminders::{Key, Logged};
        use std::sync::Arc;

        const MIN: mailrs_domain::EpochMillis = 60_000;
        const HOUR: mailrs_domain::EpochMillis = 60 * MIN;
        // Wednesday 23 September 2026, 14:00 in Lisbon.
        const TWO_PM: mailrs_domain::EpochMillis = 1_790_168_400_000;

        mailrs_domain::translate::set_date_locale("en_US");
        let event = Event {
            calendar: "work".into(),
            id: "review".into(),
            title: "Design review".into(),
            start: TWO_PM,
            end: TWO_PM + HOUR,
            zone: "Europe/Lisbon".into(),
            conference: Some("https://meet.google.com/abc-defg-hij".into()),
            ..Event::default()
        };
        let occurrence = Occurrence {
            account_id: 1,
            event: Arc::new(event),
            start: TWO_PM,
            end: TWO_PM + HOUR,
        };
        let calendar = Calendar {
            id: "work".into(),
            name: "Work".into(),
            color: "#e8660c".into(),
            access: Access::Owner,
            zone: "Europe/Lisbon".into(),
            primary: true,
            shown: true,
            hidden: false,
            reminders: vec![Reminder {
                minutes: 10,
                method: ReminderMethod::Notification,
            }],
            all_day_reminders: None,
        };
        let calendars = std::collections::HashMap::from([((1, "work".to_string()), calendar)]);
        let log: std::collections::HashMap<Key, Logged> = std::collections::HashMap::new();
        let now = TWO_PM - 10 * MIN;
        let plan = plan::plan(std::slice::from_ref(&occurrence), &calendars, &log, now, true);
        assert_eq!(plan.post.len(), 1, "the reminder's time has come");
        let shown = notice::notice(&plan.post[0], now, &chrono_tz::Europe::Lisbon);
        assert_eq!(shown.title, "Design review");
        assert_eq!(shown.body, "In 10 minutes, 14:00 to 15:00");
        assert_eq!(shown.buttons, vec![Button::Join, Button::Snooze]);
        assert_eq!(shown.id, plan::notification_id(&plan.post[0].key));
        assert_eq!(shown.target, notice::target(&plan.post[0].key));
    }

    #[::core::prelude::v1::test]
    fn an_update_moves_from_offer_to_install_to_restart_or_a_log() {
        use crate::update::version::{Method, Release, Version};
        let version = Version::parse("0.2.0").unwrap();
        let updater = Updater::new(Method::Deb);
        updater.set(State::Available(Release {
            version,
            page: String::new(),
            assets: Vec::new(),
        }));
        let entry = update_entry(&updater.state());
        assert_eq!(entry.label, "Install Update 0.2.0");
        assert!(entry.enabled);
        assert_eq!(entry.status, "Penguin Mail 0.2.0 is available");
        assert_eq!(entry.log, None);

        updater.set(State::Installing(version));
        let entry = update_entry(&updater.state());
        assert_eq!(entry.label, "Installing Update…");
        assert!(!entry.enabled);
        assert_eq!(entry.status, "Installing Penguin Mail 0.2.0");

        updater.set(State::Installed(version));
        let entry = update_entry(&updater.state());
        assert_eq!(entry.label, "Restart to Update");
        assert!(entry.enabled);
        assert_eq!(entry.status, "Restart to finish updating");

        let log = std::path::PathBuf::from("/tmp/install.log");
        updater.set(State::Failed {
            version,
            log: log.clone(),
        });
        let entry = update_entry(&updater.state());
        assert_eq!(entry.label, "Show Update Log");
        assert!(entry.enabled);
        assert_eq!(entry.status, "The update to 0.2.0 failed");
        assert_eq!(entry.log, Some(log));
    }

    #[::core::prelude::v1::test]
    fn the_tray_names_only_a_release_on_offer() {
        use crate::update::version::{Release, Version};
        let version = Version::parse("0.2.0").unwrap();
        assert_eq!(
            offered_version(&State::Available(Release {
                version,
                page: String::new(),
                assets: Vec::new(),
            })),
            Some("0.2.0".to_string())
        );
        for state in [
            State::Idle,
            State::Checking,
            State::Current,
            State::Unreachable,
            State::Installing(version),
            State::Installed(version),
            State::Failed {
                version,
                log: std::path::PathBuf::from("/tmp/install.log"),
            },
        ] {
            assert_eq!(offered_version(&state), None, "{state:?}");
        }
    }

    #[::core::prelude::v1::test]
    fn a_restart_waits_for_sync_and_asks_under_a_composer() {
        let blockers = |syncing, sending, composing| Blockers {
            syncing,
            sending,
            composing,
        };
        assert_eq!(
            restart_decision(blockers(false, false, false), false),
            Restart::Now
        );
        assert_eq!(
            restart_decision(blockers(true, false, false), false),
            Restart::Later
        );
        assert_eq!(
            restart_decision(blockers(false, true, false), false),
            Restart::Later
        );
        assert_eq!(
            restart_decision(blockers(false, false, true), false),
            Restart::Ask
        );
        assert_eq!(
            restart_decision(blockers(false, false, true), true),
            Restart::Later
        );
    }

    #[::core::prelude::v1::test]
    fn an_update_unpacks_under_the_cache_folder() {
        let version = crate::update::version::Version::parse("0.2.0").unwrap();
        assert!(update_work_dir(version).ends_with("penguin-mail/update/0.2.0"));
    }

    /// A file picked for the draft joins its attachments, and the sender's
    /// Add to Dictionary writes the word where the next composer reads it.
    #[::core::prelude::v1::test]
    fn a_chosen_file_joins_the_open_draft() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let path = folder.path().join("notes.txt");
        std::fs::write(&path, b"the minutes").expect("a file to attach");
        let mut draft = crate::compose::Draft::new(
            0,
            mailrs_domain::Address {
                name: None,
                email: "dana@example.org".into(),
            },
        );
        add_attachments(&mut draft, read_picked_files(&[path]));
        assert_eq!(draft.attachments.len(), 1, "the picked file joins the draft");
        let file = &draft.attachments[0];
        assert_eq!(file.filename, "notes.txt");
        assert_eq!(file.mime_type, "text/plain");
        assert_eq!(&file.data[..], b"the minutes");
        // A file that cannot be read adds nothing, as GTK's picker skips it.
        let gone = folder.path().join("gone.txt");
        add_attachments(&mut draft, read_picked_files(&[gone]));
        assert_eq!(draft.attachments.len(), 1);
    }

    #[::core::prelude::v1::test]
    fn a_kept_word_lands_in_the_settings_file() {
        let _demo = super::super::DEMO_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let bridge = std::sync::Arc::new(Bridge::open(true).expect("the demo opens"));
        let dictionaries = std::rc::Rc::new(crate::ui::composer::spell::Dictionaries::load(
            &[],
            &[],
        ));
        let spelling = ComposerSpelling {
            dictionaries: std::rc::Rc::clone(&dictionaries),
            bridge: std::sync::Arc::clone(&bridge),
        };
        spelling.keep("Zebra");
        spelling.keep("apple");
        spelling.keep("Zebra");
        assert!(
            dictionaries.accepts("zebra"),
            "the word is accepted at once"
        );
        // The file, not just the process: Settings::open reads it back.
        assert_eq!(
            bridge.settings().spell_words,
            ["apple".to_string(), "zebra".to_string()]
        );
    }
}

