//! App preferences, kept in `~/.config/penguin-mail/settings.toml`. Sync options
//! stay in `config.toml`, which the command-line tool reads too.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use mailrs_domain::Category;
use mailrs_domain::calendar::week::WeekStart;
use mailrs_domain::translate::{fill_plural, gettext};
use serde::{Deserialize, Serialize};

mod accounts;
mod change;
mod file;
mod sidebar;
mod signatures;
mod toolbar;

pub use accounts::{AccountChoice, AccountDefaults, AccountUse, accounts_for, preferred_calendar};
pub use change::{Change, Effect, Effects};
pub use file::{Opened, Saver};
pub(crate) use sidebar::reorder_siblings;
pub use sidebar::{FavoriteMailbox, SidebarLayout};
pub use signatures::SignatureMode;
pub use toolbar::Slot as ToolbarSlot;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Group replies into conversations instead of listing each message.
    pub threading: bool,
    pub pull_to_refresh: bool,
    pub mark_read: MarkRead,
    pub follow_selection_direction: bool,
    pub remote_images: RemoteImages,
    pub text_size: TextSize,
    pub preview_lines: PreviewLines,
    pub bold_unread: bool,
    pub bold_senders: bool,
    pub show_avatars: bool,
    /// None keeps the default toolbar; an empty list hides all optional buttons.
    pub toolbar: Option<Vec<ToolbarSlot>>,
    /// Visible sidebar rows and favorites.
    pub sidebar: SidebarLayout,
    /// Draw messages on the CPU rather than through the GPU, for a
    /// computer whose graphics driver leaves them blank. Read once at
    /// startup, before the web engine starts.
    pub software_rendering: bool,
    pub color_scheme: ColorScheme,
    /// The locale the interface speaks, such as `pt_PT`. Empty follows the
    /// desktop. Read once at startup, since GTK reads its own locale then
    /// and never again.
    pub language: String,
    pub notifications: bool,
    /// Show sender and subject in notifications, not just a count.
    pub notification_previews: bool,
    /// Include a short extract below the subject in mail notifications.
    pub notification_message_preview: bool,
    pub notification_bold_subject: bool,
    pub notification_preview_length: NotificationPreviewLength,
    /// The general default account; each task can follow it or keep its context.
    pub default_account: Option<String>,
    /// Per-task choices, preserving context unless the person overrides it.
    pub account_defaults: AccountDefaults,
    /// Markdown signature per account address.
    pub signatures: BTreeMap<String, String>,
    /// Whether a sender uses the account signature, its own, or none.
    pub signature_modes: BTreeMap<String, SignatureMode>,
    /// How long Undo stays available after Send.
    pub undo_send: UndoSend,
    /// The colour a new flag gets: the last one chosen.
    pub flag_color: mailrs_domain::FlagColor,
    /// Very important people: lower-case address to display name.
    pub vips: BTreeMap<String, String>,
    /// Notify only about mail from VIPs.
    pub notify_vips_only: bool,
    /// The buttons a new-mail notification carries, in the order it shows
    /// them. Empty leaves a notification with nothing but its body to click.
    pub notification_buttons: Vec<crate::notify::Button>,
    /// Put up a notification before calendar events, at the times each
    /// event or its calendar sets.
    pub event_reminders: bool,
    pub smart_mailboxes: Vec<mailrs_domain::SmartMailbox>,
    /// Account addresses in sidebar order; accounts not listed follow.
    pub account_order: Vec<String>,
    /// A colour from the palette per account address.
    pub account_colors: BTreeMap<String, usize>,
    /// A name shown instead of the address in the sidebar.
    pub account_names: BTreeMap<String, String>,
    /// Plus addresses made with Hide My Email, oldest first.
    pub hidden_addresses: Vec<mailrs_sync::hidden::HiddenAddress>,
    /// Split inboxes into Primary, Updates, Promotions, and Social, from
    /// Gmail's category labels.
    pub inbox_categories: bool,
    /// The category the window opens on. All shows the whole inbox, which
    /// is what a mail client does when nobody has asked it to hide
    /// anything.
    pub default_category: Category,
    /// Show Follow Up for sent mail nobody has answered.
    pub suggest_follow_ups: bool,
    /// Dictionary languages per account address, such as `["en_US",
    /// "pt_PT"]`. Empty follows the desktop's locale.
    pub spell_languages: BTreeMap<String, Vec<String>>,
    /// Words Add to Dictionary kept, lower case.
    pub spell_words: Vec<String>,
    /// The send-as address each account last sent from, so the composer
    /// opens where the writer left it.
    pub last_sender: BTreeMap<String, String>,
    /// The storage banners the person took down, by the account's address:
    /// whether the account was full then. One stays down until the
    /// account's level changes.
    pub storage_dismissed: BTreeMap<String, bool>,
    /// Send-as addresses keyed by the account's own address. Gmail refreshes
    /// its list in the background; SMTP accounts keep the owner's choices.
    pub send_as: BTreeMap<String, Vec<crate::compose::SendAsAddress>>,
    /// When Gmail last reported each account's send-as addresses, in
    /// milliseconds since the epoch, keyed as `send_as` is. The app asks
    /// again once a day, so a restart does not cost a call per account.
    pub send_as_checked: BTreeMap<String, i64>,
    /// What a new message starts as: styled text, or Markdown source.
    pub compose_format: ComposeFormat,
    /// Ask before sending a message that promises a file and carries none.
    pub check_attachments: bool,
    /// Whether a message that asks for a read receipt shows the card that
    /// offers to send one. Never ask leaves every such request unanswered.
    pub read_receipts: ReadReceipts,
    /// Open the composer with Sign on. It does nothing without a gpg.
    pub sign_by_default: bool,
    /// Turn Encrypt on as soon as gpg holds a key for every recipient.
    pub encrypt_when_possible: bool,
    /// Ask GitHub once a day whether a newer release is out.
    pub check_for_updates: bool,
    /// When the last timed check ran, in seconds since the Unix epoch. The
    /// app restarts itself after its window closes, so without this it
    /// would check on every start.
    pub last_update_check: Option<i64>,
    /// The newest release already announced in a notification, so each one
    /// is announced once.
    pub announced_update: Option<String>,
    /// Which space the window opened on last: mail or the calendar.
    pub space: Space,
    /// Preferred pane widths in pixels; absent keeps the responsive defaults.
    pub mailbox_width: Option<i32>,
    pub message_list_width: Option<i32>,
    /// The view the calendar shows: a day, a week, a month or the agenda.
    pub calendar_view: CalendarView,
    /// Show events the person said No to, faded and struck through,
    /// rather than leaving them out.
    pub show_declined_events: bool,
    /// The hours meetings usually run in, and the days they run on: the
    /// Day and Week grid shades what falls outside them, Month shades a
    /// day that is not one of them. Defaults to 09:00 to 18:00, Monday to Friday.
    pub working_hours: mailrs_domain::calendar::hours::WorkingHours,
    /// Which day the Week grid, the Month grid and the mini month start
    /// on: the locale's own first weekday, or a fixed weekday. Defaults
    /// to Automatic.
    pub week_start: WeekStart,
    /// How calendar times are displayed; Automatic follows the system clock.
    pub calendar_clock: CalendarClock,
    /// The address of the account the last new event went on. A new
    /// event goes on that account's primary calendar.
    pub last_calendar_account: Option<String>,
    /// The accounts, by lower-case address, whose calendars the calendar
    /// sidebar keeps folded under their heading.
    pub folded_calendar_accounts: Vec<String>,
    /// Before contacts were chosen per account, one switch for all of them.
    /// True folds into `contact_accounts` as every account the first time
    /// the accounts load, and goes back to false.
    pub contacts: bool,
    /// The accounts whose Google contacts Penguin Mail reads, for names,
    /// photos, and recipient suggestions, by lower-case address. Each is off
    /// until the owner turns it on, because each asks Google for more
    /// access.
    pub contact_accounts: Vec<String>,
}










impl Default for Settings {
    fn default() -> Self {
        Settings {
            threading: true,
            pull_to_refresh: false,
            mark_read: MarkRead::Immediately,
            follow_selection_direction: true,
            remote_images: RemoteImages::Ask,
            text_size: TextSize::Normal,
            preview_lines: PreviewLines::Two,
            bold_unread: true,
            bold_senders: false,
            show_avatars: true,
            toolbar: None,
            sidebar: SidebarLayout::default(),
            software_rendering: false,
            color_scheme: ColorScheme::System,
            language: String::new(),
            notifications: true,
            notification_previews: true,
            notification_message_preview: false,
            notification_bold_subject: false,
            notification_preview_length: NotificationPreviewLength::Medium,
            default_account: None,
            account_defaults: AccountDefaults::default(),
            signatures: BTreeMap::new(),
            signature_modes: BTreeMap::new(),
            undo_send: UndoSend::Ten,
            flag_color: mailrs_domain::FlagColor::Red,
            vips: BTreeMap::new(),
            notify_vips_only: false,
            notification_buttons: crate::notify::Button::DEFAULT.to_vec(),
            event_reminders: true,
            smart_mailboxes: Vec::new(),
            account_order: Vec::new(),
            account_colors: BTreeMap::new(),
            account_names: BTreeMap::new(),
            hidden_addresses: Vec::new(),
            inbox_categories: true,
            default_category: Category::All,
            suggest_follow_ups: true,
            spell_languages: BTreeMap::new(),
            spell_words: Vec::new(),
            last_sender: BTreeMap::new(),
            storage_dismissed: BTreeMap::new(),
            send_as: BTreeMap::new(),
            send_as_checked: BTreeMap::new(),
            compose_format: ComposeFormat::Rich,
            check_attachments: true,
            read_receipts: ReadReceipts::Ask,
            sign_by_default: false,
            encrypt_when_possible: false,
            contacts: false,
            contact_accounts: Vec::new(),
            check_for_updates: true,
            last_update_check: None,
            announced_update: None,
            space: Space::Mail,
            mailbox_width: None,
            message_list_width: None,
            calendar_view: CalendarView::Week,
            show_declined_events: false,
            working_hours: mailrs_domain::calendar::hours::WorkingHours::default(),
            week_start: WeekStart::default(),
            calendar_clock: CalendarClock::default(),
            last_calendar_account: None,
            folded_calendar_accounts: Vec::new(),
        }
    }
}

/// The two columns whose dividers remember the width the person chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailColumn {
    Mailboxes,
    Messages,
}

impl MailColumn {
    pub fn limits(self) -> (i32, i32) {
        match self {
            Self::Mailboxes => (180, 480),
            Self::Messages => (300, 720),
        }
    }

    pub fn clamp(self, width: i32) -> i32 {
        let (least, most) = self.limits();
        width.clamp(least, most)
    }
}

/// How the composer holds a message while it is being written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ComposeFormat {
    /// Bold shows as bold: the formatting bar styles the text itself.
    Rich,
    /// The writer types Markdown and sees its marks.
    Markdown,
}

impl Choice for ComposeFormat {
    const ALL: &'static [Self] = &[ComposeFormat::Rich, ComposeFormat::Markdown];
    fn label(self) -> String {
        match self {
            ComposeFormat::Rich => gettext("Rich text"),
            ComposeFormat::Markdown => gettext("Markdown"),
        }
    }
}

/// The inbox category a fresh window opens on. The name is the one the
/// category bar shows, so it reads the same in both places.
impl Choice for Category {
    const ALL: &'static [Self] = &Category::ALL;
    fn label(self) -> String {
        self.name()
    }
}

/// The "Week Starts On" row in Preferences.
impl Choice for WeekStart {
    const ALL: &'static [Self] = &[WeekStart::Automatic, WeekStart::Monday, WeekStart::Sunday];
    fn label(self) -> String {
        match self {
            WeekStart::Automatic => gettext("Automatic"),
            WeekStart::Monday => gettext("Monday"),
            WeekStart::Sunday => gettext("Sunday"),
        }
    }
}

/// The calendar's clock preference, independent of the interface language.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CalendarClock {
    #[default]
    Automatic,
    Hour12,
    Hour24,
}

impl Choice for CalendarClock {
    const ALL: &'static [Self] = &[Self::Automatic, Self::Hour12, Self::Hour24];

    fn label(self) -> String {
        match self {
            Self::Automatic => gettext("Automatic"),
            Self::Hour12 => gettext("12-hour (AM/PM)"),
            Self::Hour24 => gettext("24-hour"),
        }
    }
}

/// A preference with a fixed set of choices, shown as a combo row.
pub trait Choice: Sized + Copy + PartialEq + 'static {
    const ALL: &'static [Self];
    fn label(self) -> String;

    fn index(self) -> u32 {
        Self::ALL.iter().position(|c| *c == self).unwrap_or(0) as u32
    }

    fn from_index(index: u32) -> Self {
        Self::ALL
            .get(index as usize)
            .copied()
            .unwrap_or(Self::ALL[0])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MarkRead {
    Immediately,
    AfterDelay,
    Manually,
}

impl Choice for MarkRead {
    const ALL: &'static [Self] = &[
        MarkRead::Immediately,
        MarkRead::AfterDelay,
        MarkRead::Manually,
    ];
    fn label(self) -> String {
        match self {
            MarkRead::Immediately => gettext("When opened"),
            MarkRead::AfterDelay => gettext("After 2 seconds"),
            MarkRead::Manually => gettext("Only when I choose"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RemoteImages {
    Ask,
    Always,
}

impl Choice for RemoteImages {
    const ALL: &'static [Self] = &[RemoteImages::Ask, RemoteImages::Always];
    fn label(self) -> String {
        match self {
            RemoteImages::Ask => gettext("Ask each time"),
            RemoteImages::Always => gettext("Always load"),
        }
    }
}

/// Whether to offer the read receipts senders ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReadReceipts {
    Ask,
    Never,
}

impl Choice for ReadReceipts {
    const ALL: &'static [Self] = &[ReadReceipts::Ask, ReadReceipts::Never];
    fn label(self) -> String {
        match self {
            ReadReceipts::Ask => gettext("Ask each time"),
            ReadReceipts::Never => gettext("Never ask"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PreviewLines {
    None,
    One,
    Two,
}

impl PreviewLines {
    pub fn count(self) -> i32 {
        match self {
            Self::None => 0,
            Self::One => 1,
            Self::Two => 2,
        }
    }
}

impl Choice for PreviewLines {
    const ALL: &'static [Self] = &[Self::None, Self::One, Self::Two];
    fn label(self) -> String {
        match self {
            Self::None => gettext("No Preview"),
            Self::One => gettext("1 Line"),
            Self::Two => gettext("2 Lines"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotificationPreviewLength {
    Short,
    Medium,
    Long,
}

impl NotificationPreviewLength {
    pub fn characters(self) -> usize {
        match self {
            Self::Short => 80,
            Self::Medium => 140,
            Self::Long => 280,
        }
    }
}

impl Choice for NotificationPreviewLength {
    const ALL: &'static [Self] = &[Self::Short, Self::Medium, Self::Long];
    fn label(self) -> String {
        match self {
            Self::Short => gettext("Short (80 Characters)"),
            Self::Medium => gettext("Medium (140 Characters)"),
            Self::Long => gettext("Long (280 Characters)"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TextSize {
    Small,
    Normal,
    Large,
    Larger,
}

impl TextSize {
    pub fn zoom(self) -> f64 {
        match self {
            TextSize::Small => 0.9,
            TextSize::Normal => 1.0,
            TextSize::Large => 1.15,
            TextSize::Larger => 1.3,
        }
    }
}

impl Choice for TextSize {
    const ALL: &'static [Self] = &[
        TextSize::Small,
        TextSize::Normal,
        TextSize::Large,
        TextSize::Larger,
    ];
    fn label(self) -> String {
        match self {
            TextSize::Small => gettext("Small"),
            TextSize::Normal => gettext("Default"),
            TextSize::Large => gettext("Large"),
            TextSize::Larger => gettext("Larger"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UndoSend {
    Off,
    Five,
    Ten,
    Twenty,
    Thirty,
}

impl UndoSend {
    pub fn seconds(self) -> u32 {
        match self {
            UndoSend::Off => 0,
            UndoSend::Five => 5,
            UndoSend::Ten => 10,
            UndoSend::Twenty => 20,
            UndoSend::Thirty => 30,
        }
    }
}

impl Choice for UndoSend {
    const ALL: &'static [Self] = &[
        UndoSend::Off,
        UndoSend::Five,
        UndoSend::Ten,
        UndoSend::Twenty,
        UndoSend::Thirty,
    ];
    fn label(self) -> String {
        match self {
            UndoSend::Off => gettext("Off"),
            UndoSend::Five => gettext("5 seconds"),
            UndoSend::Ten => gettext("10 seconds"),
            UndoSend::Twenty => gettext("20 seconds"),
            UndoSend::Thirty => gettext("30 seconds"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColorScheme {
    System,
    Light,
    Dark,
}

impl Choice for ColorScheme {
    const ALL: &'static [Self] = &[ColorScheme::System, ColorScheme::Light, ColorScheme::Dark];
    fn label(self) -> String {
        match self {
            ColorScheme::System => gettext("Follow system"),
            ColorScheme::Light => gettext("Light"),
            ColorScheme::Dark => gettext("Dark"),
        }
    }
}

/// What the window shows beside the sidebar: the mail or the calendar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Space {
    #[default]
    Mail,
    Calendar,
}

/// Which grid the calendar page shows. Lives here, not in `ui`, because
/// settings imports nothing from it; `ui::calendar::range` uses this type
/// as its `ViewKind`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CalendarView {
    Day,
    #[default]
    Week,
    Month,
    /// The upcoming days as a list, which a narrow window shows for Week
    /// and Month as well.
    Agenda,
}

/// How often each account checks Gmail, in seconds. These say "every so
/// often" the way an event's repeat rule does, and share its words.
pub fn poll_choices() -> Vec<(i64, String)> {
    let seconds = |count: usize| {
        fill_plural(
            "Every second",
            "Every {count} seconds",
            count,
            &[("count", &count.to_string())],
        )
    };
    let minutes = |count: usize| {
        fill_plural(
            "Every minute",
            "Every {count} minutes",
            count,
            &[("count", &count.to_string())],
        )
    };
    vec![
        (30, seconds(30)),
        (60, minutes(1)),
        (300, minutes(5)),
        (900, minutes(15)),
    ]
}

/// How many days of mail stay on this computer, the last choice all of it.
pub fn window_choices() -> Vec<(i64, String)> {
    vec![
        (14, gettext("2 weeks")),
        (30, gettext("30 days")),
        (90, gettext("90 days")),
        (365, gettext("1 year")),
        (730, gettext("2 years")),
        (1825, gettext("5 years")),
        (mailrs_sync::ALL_MAIL, gettext("All mail")),
    ]
}

/// The index of the window choice closest to `days`. All mail reaches
/// further than any count of days, so a short count is not taken for it.
pub fn nearest_window(choices: &[(i64, String)], days: i64) -> u32 {
    let reach = |days: i64| mailrs_sync::window_reach(days).unwrap_or(i64::MAX);
    let wanted = reach(days);
    choices
        .iter()
        .enumerate()
        .min_by_key(|(_, (choice, _))| reach(*choice).abs_diff(wanted))
        .map_or(0, |(i, _)| i as u32)
}

/// The line under the window row: what all mail costs, or what any other
/// window keeps besides the days it names.
pub fn window_note(days: i64) -> String {
    match mailrs_sync::window_reach(days) {
        None => gettext(
            "Every message stays on this computer. A large account takes a lot of disk space and memory, and its older mail downloads in the background.",
        ),
        Some(_) => gettext("Everything in your inbox stays too, and older mail remains searchable"),
    }
}

/// Body cache limit in megabytes.
pub fn cache_choices() -> Vec<(i64, String)> {
    vec![
        (256, gettext("256 MB")),
        (1024, gettext("1 GB")),
        (4096, gettext("4 GB")),
    ]
}

/// The index of the choice closest to `value`.
pub fn nearest<T: Copy + Into<i64>>(choices: &[(T, String)], value: T) -> u32 {
    let value: i64 = value.into();
    choices
        .iter()
        .enumerate()
        .min_by_key(|(_, (c, _))| ((*c).into() - value).abs())
        .map_or(0, |(i, _)| i as u32)
}

/// A day, in the milliseconds the settings keep times in.
pub const DAY_MILLIS: i64 = 24 * 60 * 60 * 1000;


impl Settings {
    /// Whether Penguin Mail reads this account's Google contacts.
    pub fn reads_contacts(&self, email: &str) -> bool {
        let email = email.to_lowercase();
        self.contact_accounts.contains(&email)
    }


    /// Reads the file, falling back to defaults when it is missing or
    /// invalid, and leaves the file as it is. The app opens it with
    /// [`Settings::open`] instead, which keeps a broken file safe.
    pub fn load(path: &Path) -> Settings {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                Self::retired_ai_keys(&text);
                toml::from_str(&text).unwrap_or_else(|err| {
                    tracing::warn!(path = %path.display(), error = %err, "ignoring unreadable settings");
                    Settings::default()
                })
            }
            Err(_) => Settings::default(),
        }
    }

/// Logs once when the file still holds the retired AI settings. The
/// deserializer ignores unknown keys, so old files load; this names why
/// their AI lines no longer do anything.
pub(crate) fn retired_ai_keys(text: &str) {
    static LOGGED: std::sync::Once = std::sync::Once::new();
    let Ok(table) = toml::from_str::<toml::Table>(text) else {
        return;
    };
    let legacy = table.contains_key("ai")
        || table
            .keys()
            .any(|key| key.starts_with("assistant") || key == "mcp_servers" || key == "never_translate")
        || table
            .get("account_defaults")
            .and_then(|defaults| defaults.get("assistant"))
            .is_some();
    if legacy {
        LOGGED.call_once(|| {
            tracing::info!(
                "ignoring retired AI settings; third-party agents now operate mail through the MCP server"
            );
        });
    }
}

    /// Reads the file for the app: a file that does not parse moves aside
    /// so the next save cannot overwrite it, and the answer says where.
    pub fn open(path: &Path) -> Opened {
        file::open(path)
    }

    /// Writes the file whole or not at all. The app saves through a
    /// [`Saver`], which calls this off the main thread.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let text = toml::to_string(self).map_err(std::io::Error::other)?;
        file::write_atomic(path, &text)
    }

    /// `$MAILRS_SETTINGS`, else next to `config.toml`.
    pub fn default_path() -> PathBuf {
        if let Some(path) = std::env::var_os("MAILRS_SETTINGS") {
            return PathBuf::from(path);
        }
        mailrs_sync::config::config_path()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(std::env::temp_dir)
            .join("settings.toml")
    }

    pub fn signature(&self, email: &str) -> &str {
        self.signatures
            .get(&email.to_lowercase())
            .map_or("", String::as_str)
    }

    /// `emails` in the order the user chose; unlisted ones keep theirs, last.
    pub fn ordered<'a>(&self, emails: &[&'a str]) -> Vec<&'a str> {
        let mut sorted = emails.to_vec();
        sorted.sort_by_key(|e| self.account_rank(e));
        sorted
    }

    /// Moves `email` one place up (`-1`) or down (`1`) among `emails`, the
    /// accounts the list on screen shows. The others keep their places.
    pub fn move_account(&mut self, emails: &[&str], email: &str, step: isize) {
        let mut order: Vec<String> = self.ordered(emails).iter().map(|e| e.to_string()).collect();
        let Some(at) = order.iter().position(|e| e.eq_ignore_ascii_case(email)) else {
            return;
        };
        let to = at as isize + step;
        if to < 0 || to as usize >= order.len() {
            return;
        }
        order.swap(at, to as usize);
        self.place_shown(emails, order);
    }

    /// Moves smart mailbox `id` one place up or down.
    pub fn move_smart(&mut self, id: &str, step: isize) {
        let Some(at) = self.smart_mailboxes.iter().position(|m| m.id == id) else {
            return;
        };
        let to = at as isize + step;
        if to >= 0 && (to as usize) < self.smart_mailboxes.len() {
            self.smart_mailboxes.swap(at, to as usize);
        }
    }

    pub fn is_vip(&self, email: &str) -> bool {
        self.vips.contains_key(&email.to_lowercase())
    }

    /// Adds or removes a VIP. Returns whether the address is a VIP now.
    pub fn toggle_vip(&mut self, email: &str, name: &str) -> bool {
        let key = email.trim().to_lowercase();
        if self.vips.remove(&key).is_some() {
            return false;
        }
        let name = if name.trim().is_empty() {
            email.trim()
        } else {
            name.trim()
        };
        self.vips.insert(key, name.to_string());
        true
    }

    /// Puts `button` on new-mail notifications, or takes it off. The
    /// buttons stay in `Button::ALL` order however they were turned on.
    pub fn show_notification_button(&mut self, button: crate::notify::Button, show: bool) {
        self.notification_buttons = crate::notify::Button::ALL
            .into_iter()
            .filter(|b| {
                if *b == button {
                    show
                } else {
                    self.notification_buttons.contains(b)
                }
            })
            .collect();
    }


    /// Whether the account's send-as addresses are a day old or were
    /// never read.
    pub fn send_as_due(&self, account: &str, now: i64) -> bool {
        self.send_as_checked
            .get(&account.to_lowercase())
            .is_none_or(|at| now.saturating_sub(*at) >= DAY_MILLIS || *at > now)
    }

    /// The name the account sends as from its own address, as Gmail last
    /// reported it. The app shows this without asking Gmail at start.
    pub fn display_name(&self, account: &str) -> Option<String> {
        self.send_as
            .get(&account.to_lowercase())?
            .iter()
            .find(|a| a.email.eq_ignore_ascii_case(account))?
            .name
            .clone()
            .filter(|n| !n.trim().is_empty())
    }

    /// Every address `account` may send from, its own address first when
    /// Gmail reported nothing. Gmail's default comes before the rest.
    pub fn senders(&self, account: &str) -> Vec<crate::compose::SendAsAddress> {
        let stored = self.send_as.get(&account.to_lowercase());
        let mut addresses: Vec<crate::compose::SendAsAddress> = stored.cloned().unwrap_or_default();
        if !addresses
            .iter()
            .any(|a| a.email.eq_ignore_ascii_case(account))
        {
            addresses.insert(
                0,
                crate::compose::SendAsAddress {
                    email: account.to_string(),
                    default: addresses.is_empty(),
                    ..Default::default()
                },
            );
        }
        addresses.sort_by_key(|a| !a.default);
        addresses
    }

    /// Keeps locally configured addresses separate from credentials and server setup.
    pub fn save_sender(
        &mut self,
        account: &str,
        was: Option<&str>,
        mut sender: crate::compose::SendAsAddress,
    ) -> bool {
        sender.email = sender.email.trim().to_string();
        if !crate::compose::sender_address(&sender.email)
            || sender
                .name
                .as_ref()
                .is_some_and(|n| n.contains(['\r', '\n']))
            || was.is_some_and(|old| {
                old.eq_ignore_ascii_case(account) && !sender.email.eq_ignore_ascii_case(account)
            })
        {
            return false;
        }
        let mut senders = self.senders(account);
        if senders.iter().any(|a| {
            a.email.eq_ignore_ascii_case(&sender.email)
                && !was.is_some_and(|old| old.eq_ignore_ascii_case(&a.email))
        }) {
            return false;
        }
        if let Some(old) = was {
            let Some(at) = senders
                .iter()
                .position(|a| a.email.eq_ignore_ascii_case(old))
            else {
                return false;
            };
            senders.remove(at);
        }
        if let Some(old) = was.filter(|old| !old.eq_ignore_ascii_case(&sender.email)) {
            if let Some(text) = self.signatures.get(&old.to_lowercase()).cloned() {
                self.signatures
                    .entry(sender.email.to_lowercase())
                    .or_insert(text);
            }
            if let Some(mode) = self.signature_modes.get(&old.to_lowercase()).copied() {
                self.signature_modes
                    .entry(sender.email.to_lowercase())
                    .or_insert(mode);
            }
        }
        sender.name = sender
            .name
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty());
        if sender.default {
            for other in &mut senders {
                other.default = false;
            }
        }
        senders.push(sender);
        ensure_default(&mut senders, account);
        self.send_as.insert(account.to_lowercase(), senders);
        true
    }

    pub fn remove_sender(&mut self, account: &str, email: &str) {
        if account.eq_ignore_ascii_case(email) {
            return;
        }
        let mut senders = self.senders(account);
        senders.retain(|a| !a.email.eq_ignore_ascii_case(email));
        ensure_default(&mut senders, account);
        self.send_as.insert(account.to_lowercase(), senders);
    }

    pub fn set_signature(&mut self, email: &str, signature: &str) {
        let key = email.to_lowercase();
        if signature.trim().is_empty() {
            self.signatures.remove(&key);
        } else {
            self.signatures
                .insert(key, signature.trim_end().to_string());
        }
    }
}

fn ensure_default(senders: &mut [crate::compose::SendAsAddress], account: &str) {
    if !senders.iter().any(|s| s.default)
        && let Some(own) = senders
            .iter_mut()
            .find(|s| s.email.eq_ignore_ascii_case(account))
    {
        own.default = true;
    }
}

#[cfg(test)]
mod tests {
    // The category bar itself cannot be tested here: the harness gives
    // every test its own thread, GTK refuses a second init from a
    // different one, and `richbuffer` already spends this binary's one
    // GTK test. So what is tested is the setting the bar is built from.
    #[test]
    fn local_senders_keep_defaults_suffixes_and_signatures_across_restarts() {
        use crate::compose::{SendAsAddress, Suffixes};
        let mut settings = Settings::default();
        let own = "user@example.com";
        let extra = SendAsAddress {
            email: "user@second.example".into(),
            name: Some("User".into()),
            default: true,
            suffixes: Suffixes {
                plus: true,
                dot: true,
            },
            ..Default::default()
        };
        assert!(settings.save_sender(own, None, extra.clone()));
        assert_eq!(settings.senders(own)[0], extra);
        assert_eq!(
            settings.senders(own).iter().filter(|s| s.default).count(),
            1
        );
        assert!(
            !settings.save_sender(own, None, extra.clone()),
            "no duplicates"
        );
        assert!(
            !settings.save_sender(own, Some(own), extra.clone()),
            "cannot rename the account address"
        );
        settings.set_signature(&extra.email, "Second domain");
        assert_eq!(
            settings.signature_for(own, "user+Shop@second.example"),
            "Second domain"
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path), settings);
        settings.remove_sender(own, own);
        assert_eq!(settings.senders(own).len(), 2);
        settings.remove_sender(own, &extra.email);
        assert_eq!(settings.senders(own).len(), 1);
        assert!(settings.senders(own)[0].default);
        let legacy: SendAsAddress =
            serde_json::from_str(r#"{"email":"user@example.com"}"#).unwrap();
        assert!(!legacy.suffixes.enabled());
    }

    #[test]
    fn the_inbox_opens_on_everything_until_somebody_says_otherwise() {
        assert_eq!(Settings::default().default_category, Category::All);
    }

    #[test]
    fn choosing_a_category_survives_the_settings_file() {
        for category in Category::ALL {
            let mut settings = Settings::default();
            Change::DefaultCategory(category).apply(&mut settings);
            let written = serde_json::to_string(&settings).expect("settings serialise");
            let read: Settings = serde_json::from_str(&written).expect("and come back");
            assert_eq!(read.default_category, category, "{category:?}");
        }
    }

    #[test]
    fn a_file_from_before_the_calendar_opens_on_mail_and_the_week() {
        let read: Settings = toml::from_str("threading = false\n").expect("an old file reads");
        assert_eq!(
            (read.space, read.calendar_view, read.show_declined_events),
            (Space::Mail, CalendarView::Week, false)
        );
    }

    #[test]
    fn a_file_that_remembers_the_gnome_offer_reads_and_forgets_it() {
        // The event card no longer offers GNOME Online Accounts, so the
        // accounts it asked about need no remembering.
        let old = "threading = false\noffered_to_gnome = [\"dana@example.com\"]\n";
        let read: Settings = toml::from_str(old).expect("an old file reads");
        assert!(!read.threading);
        let written = toml::to_string(&read).expect("settings serialise");
        assert!(!written.contains("offered_to_gnome"), "{written}");
    }

    #[test]
    fn the_calendar_choices_survive_the_settings_file() {
        let mut settings = Settings::default();
        Change::Space(Space::Calendar).apply(&mut settings);
        Change::CalendarView(CalendarView::Agenda).apply(&mut settings);
        Change::ShowDeclinedEvents(true).apply(&mut settings);
        let written = toml::to_string(&settings).expect("settings serialise");
        assert!(written.contains("space = \"calendar\""), "{written}");
        let read: Settings = toml::from_str(&written).expect("and come back");
        assert_eq!(
            (read.space, read.calendar_view, read.show_declined_events),
            (Space::Calendar, CalendarView::Agenda, true)
        );
    }

    #[test]
    fn the_categories_redraw_when_the_one_they_open_on_changes() {
        let before = Settings::default();
        let mut after = before.clone();
        after.default_category = Category::Promotions;
        assert!(Effects::between(&before, &after).has(Effect::Categories));
    }

    use super::*;

    #[test]
    fn a_missing_file_gives_defaults() {
        let settings = Settings::load(Path::new("/nonexistent/settings.toml"));
        assert_eq!(settings, Settings::default());
        assert!(settings.threading);
    }

    #[test]
    fn settings_round_trip_and_tolerate_missing_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let mut settings = Settings {
            threading: false,
            text_size: TextSize::Large,
            follow_selection_direction: false,
            calendar_clock: CalendarClock::Hour12,
            ..Settings::default()
        };
        settings.set_signature("Me@Example.com", "Dana\n\n");
        settings.save(&path).unwrap();
        let loaded = Settings::load(&path);
        assert_eq!(loaded, settings);
        assert_eq!(loaded.signature("me@example.com"), "Dana");
        std::fs::write(&path, "threading = false\nmark_read = \"after-delay\"\n").unwrap();
        let partial = Settings::load(&path);
        assert!(!partial.threading);
        assert_eq!(partial.mark_read, MarkRead::AfterDelay);
        assert!(partial.follow_selection_direction);
        assert!(partial.notifications, "missing keys take their defaults");
        assert_eq!(partial.calendar_clock, CalendarClock::Automatic);
    }

    #[test]
    fn notification_message_preview_is_opt_in_and_survives_restart() {
        let mut settings: Settings = serde_json::from_str("{}").unwrap();
        assert!(!settings.notification_message_preview);
        assert!(!settings.notification_bold_subject);
        assert_eq!(
            settings.notification_preview_length,
            NotificationPreviewLength::Medium
        );
        Change::NotificationMessagePreview(true).apply(&mut settings);
        Change::NotificationBoldSubject(true).apply(&mut settings);
        Change::NotificationPreviewLength(NotificationPreviewLength::Long).apply(&mut settings);
        let saved = serde_json::to_string(&settings).unwrap();
        let restored: Settings = serde_json::from_str(&saved).unwrap();
        assert!(restored.notification_message_preview);
        assert!(restored.notification_bold_subject);
        assert_eq!(
            restored.notification_preview_length,
            NotificationPreviewLength::Long
        );
    }

    #[test]
    fn event_reminders_are_on_unless_the_file_says_otherwise() {
        assert!(Settings::default().event_reminders);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, "threading = false\n").unwrap();
        assert!(
            Settings::load(&path).event_reminders,
            "a file from before this change"
        );
        std::fs::write(&path, "event_reminders = false\n").unwrap();
        assert!(!Settings::load(&path).event_reminders);
    }

    #[test]
    fn retired_ai_keys_load_quietly_and_change_nothing() {
        let settings: Settings = toml::from_str(
            "assistant_allowed_tools = [\"x\"]\nnever_translate = [\"pt\"]\n[ai]\nprovider = \"local\"\n[account_defaults]\nassistant = \"default\"\n",
        )
        .unwrap();
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn send_as_is_asked_again_only_once_a_day() {
        let mut settings = Settings::default();
        let now = 100 * DAY_MILLIS;
        assert!(settings.send_as_due("Me@example.com", now));
        Change::SendAsAddresses {
            account: "Me@example.com".into(),
            addresses: vec![crate::compose::SendAsAddress {
                email: "me@example.com".into(),
                name: Some("Dana Reis".into()),
                default: true,
                ..Default::default()
            }],
            at: now - DAY_MILLIS / 2,
        }
        .apply_to(&mut settings);
        assert!(!settings.send_as_due("me@example.com", now));
        assert!(settings.send_as_due("me@example.com", now + DAY_MILLIS));
        assert_eq!(
            settings.display_name("ME@example.com").as_deref(),
            Some("Dana Reis")
        );
        assert_eq!(settings.display_name("you@example.com"), None);
    }

    #[test]
    fn signing_in_again_asks_for_send_as_at_once_and_keeps_the_old_list_meanwhile() {
        let mut settings = Settings::default();
        let now = 100 * DAY_MILLIS;
        Change::SendAsAddresses {
            account: "me@example.com".into(),
            addresses: vec![crate::compose::SendAsAddress {
                email: "me@example.com".into(),
                name: Some("Dana Reis".into()),
                default: true,
                ..Default::default()
            }],
            at: now - 60_000,
        }
        .apply_to(&mut settings);
        assert!(!settings.send_as_due("me@example.com", now));
        Change::SignedInAgain {
            account: "Me@Example.com".into(),
        }
        .apply_to(&mut settings);
        assert!(settings.send_as_due("me@example.com", now));
        // Composers open on the old addresses until Gmail answers.
        assert_eq!(
            settings.display_name("me@example.com").as_deref(),
            Some("Dana Reis")
        );
    }

    #[test]
    fn a_broken_file_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, "threading = maybe").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
    }

    #[test]
    fn choices_map_to_and_from_rows() {
        assert_eq!(
            TextSize::from_index(TextSize::Larger.index()),
            TextSize::Larger
        );
        assert_eq!(MarkRead::from_index(99), MarkRead::Immediately);
        assert_eq!(nearest(&poll_choices(), 45), 0);
        assert_eq!(nearest(&window_choices(), 100), 2);
    }

    #[test]
    fn the_window_reaches_two_years_five_years_and_all_mail() {
        let days: Vec<i64> = window_choices().iter().map(|(days, _)| *days).collect();
        assert_eq!(days, [14, 30, 90, 365, 730, 1825, mailrs_sync::ALL_MAIL]);
        assert_eq!(window_choices()[6].1, "All mail");
    }

    #[test]
    fn a_window_value_picks_its_row_and_all_mail_is_furthest() {
        let choices = window_choices();
        assert_eq!(nearest_window(&choices, 0), 6);
        assert_eq!(
            nearest_window(&choices, -1),
            6,
            "any count below one day is all mail"
        );
        assert_eq!(
            nearest_window(&choices, 5),
            0,
            "five days is near two weeks, not all mail"
        );
        assert_eq!(nearest_window(&choices, 800), 4);
        assert_eq!(nearest_window(&choices, 100_000), 5);
    }

    #[test]
    fn all_mail_says_what_it_costs() {
        assert_eq!(
            window_note(mailrs_sync::ALL_MAIL),
            "Every message stays on this computer. A large account takes a lot of disk space and memory, and its older mail downloads in the background."
        );
        assert_eq!(
            window_note(30),
            "Everything in your inbox stays too, and older mail remains searchable"
        );
    }

    #[test]
    fn a_new_copy_shows_three_buttons_with_reply_among_them() {
        use crate::notify::Button;
        let buttons = Settings::default().notification_buttons;
        assert_eq!(buttons.len(), 3, "GNOME Shell shows no more than three");
        assert!(buttons.contains(&Button::Reply));
        assert!(!buttons.contains(&Button::Archive));
    }

    #[test]
    fn notification_buttons_keep_their_order_however_they_come_on() {
        use crate::notify::Button;
        let mut settings = Settings::default();
        for button in Button::ALL {
            settings.show_notification_button(button, false);
        }
        assert!(settings.notification_buttons.is_empty());
        settings.show_notification_button(Button::Reply, true);
        settings.show_notification_button(Button::Archive, true);
        assert_eq!(
            settings.notification_buttons,
            [Button::Archive, Button::Reply]
        );
        settings.show_notification_button(Button::Archive, true);
        assert_eq!(
            settings.notification_buttons.len(),
            2,
            "turning one on twice lists it once"
        );
    }

    #[test]
    fn accounts_move_within_the_chosen_order() {
        let mut settings = Settings::default();
        let emails = ["a@x.com", "b@x.com", "c@x.com"];
        settings.move_account(&emails, "c@x.com", -1);
        assert_eq!(settings.ordered(&emails), ["a@x.com", "c@x.com", "b@x.com"]);
        settings.move_account(&emails, "a@x.com", -1);
        assert_eq!(settings.ordered(&emails), ["a@x.com", "c@x.com", "b@x.com"]);
        // An account added later goes last.
        assert_eq!(
            settings.ordered(&["d@x.com", "b@x.com", "a@x.com", "c@x.com"]),
            ["a@x.com", "c@x.com", "b@x.com", "d@x.com"]
        );
    }

    #[test]
    fn vips_toggle_by_address_in_any_case() {
        let mut settings = Settings::default();
        assert!(settings.toggle_vip("Ann@Example.com", "Ann Lee"));
        assert!(settings.is_vip("ann@example.com"));
        assert_eq!(settings.vips["ann@example.com"], "Ann Lee");
        assert!(!settings.toggle_vip("ANN@example.com", ""));
        assert!(settings.vips.is_empty());
    }

    #[test]
    fn toolbar_choices_survive_restart_and_old_settings_keep_the_defaults() {
        use super::ToolbarSlot as Slot;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        for toolbar in [
            None,
            Some(vec![]),
            Some(vec![Slot::Print, Slot::Read, Slot::Source]),
        ] {
            let settings = Settings {
                toolbar: toolbar.clone(),
                ..Settings::default()
            };
            settings.save(&path).unwrap();
            assert_eq!(Settings::load(&path).toolbar, toolbar);
        }
        std::fs::write(&path, "threading = true\n").unwrap();
        assert_eq!(Settings::load(&path).toolbar, None);
    }

    #[test]
    fn hidden_addresses_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let settings = Settings {
            hidden_addresses: vec![mailrs_sync::hidden::HiddenAddress {
                account: "dana@gmail.com".into(),
                address: "dana+kite.fern482@gmail.com".into(),
                note: "Bike shop".into(),
                created: 1_758_000_000_000,
                active: false,
                label_filter: Some("f1".into()),
                trash_filter: Some("f2".into()),
            }],
            ..Settings::default()
        };
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path), settings);
    }

    #[test]
    fn hidden_addresses_fill_in_missing_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(
            &path,
            "[[hidden_addresses]]\naccount = \"a@x.com\"\naddress = \"a+b.c123@x.com\"\ncreated = 5\n",
        )
        .unwrap();
        let loaded = Settings::load(&path);
        let [hidden] = loaded.hidden_addresses.as_slice() else {
            panic!("one address");
        };
        assert!(hidden.active);
        assert_eq!(hidden.note, "");
        assert_eq!(hidden.label_filter, None);
        assert!(Settings::default().hidden_addresses.is_empty());
    }

    #[test]
    fn a_stored_alias_survives_a_save_and_load() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("settings.toml");
        let mut settings = Settings::default();
        settings.send_as.insert(
            "dana@example.com".into(),
            vec![
                crate::compose::SendAsAddress {
                    email: "dana@example.com".into(),
                    name: Some("Dana".into()),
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
        );
        settings
            .last_sender
            .insert("dana@example.com".into(), "sales@example.com".into());
        settings.save(&path).expect("settings save");
        assert_eq!(Settings::load(&path), settings);
    }

    #[test]
    fn an_account_always_offers_its_own_address_with_gmails_first() {
        let settings = Settings::default();
        let senders = settings.senders("dana@example.com");
        assert_eq!(senders.len(), 1);
        assert_eq!(senders[0].email, "dana@example.com");
        assert!(senders[0].default);
    }

    #[test]
    fn a_written_signature_beats_the_one_gmail_keeps() {
        let mut settings = Settings::default();
        settings.send_as.insert(
            "dana@example.com".into(),
            vec![crate::compose::SendAsAddress {
                email: "sales@example.com".into(),
                signature: "The Sales Desk".into(),
                ..Default::default()
            }],
        );
        assert_eq!(
            settings.signature_for("dana@example.com", "SALES@example.com"),
            "The Sales Desk"
        );
        settings.set_signature("sales@example.com", "Dana, Sales");
        assert_eq!(
            settings.signature_for("dana@example.com", "sales@example.com"),
            "Dana, Sales"
        );
    }

    #[test]
    fn blank_signatures_are_removed() {
        let mut settings = Settings::default();
        settings.set_signature("a@example.com", "Ann");
        settings.set_signature("a@example.com", "   ");
        assert!(settings.signatures.is_empty());
    }
}
