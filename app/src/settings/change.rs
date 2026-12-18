//! Named changes to the preferences, and what each one makes the window redo.
//!
//! A change is a value, not a closure, so the same change can come from a
//! switch in Preferences or a keyboard shortcut and land the same way every
//! time. Applying one reports its [`Effects`]: the
//! parts of the window that now show something stale. Nothing here touches
//! GTK, so the rules live under unit tests.

use mailrs_domain::{Category, FlagColor, SmartMailbox};
use mailrs_sync::HiddenAddress;

use super::{
    Choice, ColorScheme, ComposeFormat, MarkRead, PreviewLines,
    ReadReceipts, RemoteImages, Settings, TextSize, UndoSend,
};

/// One named change to the preferences.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Threading(bool),
    PullToRefresh(bool),
    MarkRead(MarkRead),
    FollowSelectionDirection(bool),
    RemoteImages(RemoteImages),
    TextSize(TextSize),
    PreviewLines(PreviewLines),
    BoldUnread(bool),
    BoldSenders(bool),
    ShowAvatars(bool),
    Toolbar(Option<Vec<super::ToolbarSlot>>),
    Sidebar(super::SidebarLayout),
    #[cfg_attr(
        not(target_os = "linux"),
        expect(dead_code, reason = "only the Linux preferences page builds it")
    )]
    SoftwareRendering(bool),
    /// Moves one step up or down the text sizes; `0` goes back to the default.
    #[allow(dead_code)] // constructed only by the tests below; the preferences page sends none of these
    StepTextSize(i32),
    ColorScheme(ColorScheme),
    /// The locale the interface speaks; empty follows the desktop.
    Language(String),
    Notifications(bool),
    NotificationPreviews(bool),
    NotificationMessagePreview(bool),
    #[allow(dead_code)] // constructed only by the tests below; the preferences page sends none of these
    NotificationBoldSubject(bool),
    NotificationPreviewLength(super::NotificationPreviewLength),
    NotifyVipsOnly(bool),
    /// Puts one button on new-mail notifications, or takes it off.
    NotificationButton {
        button: crate::notify::Button,
        show: bool,
    },
    /// Notifications before calendar events.
    EventReminders(bool),
    UndoSend(UndoSend),
    /// The address new messages come from; `None` means the first account.
    DefaultAccount(Option<String>),
    AccountDefaults(super::AccountDefaults),
    InboxCategories(bool),
    DefaultCategory(Category),
    SuggestFollowUps(bool),
    CheckForUpdates(bool),
    /// The updater asked GitHub at this time, in Unix seconds.
    UpdateChecked(i64),
    /// The release version the updater last put a notification up for.
    UpdateAnnounced(String),
    /// What a new message starts as.
    ComposeFormat(ComposeFormat),
    /// Ask before a message that promises a file goes without one.
    CheckAttachments(bool),
    /// Offer the read receipts senders ask for, or never ask.
    ReadReceipts(ReadReceipts),
    /// Open the composer with Sign on.
    SignByDefault(bool),
    /// Turn Encrypt on whenever gpg holds a key for every recipient.
    EncryptWhenPossible(bool),
    /// Read one account's Google contacts, or stop and forget them.
    AccountContacts {
        email: String,
        on: bool,
    },
    /// The space the window shows, remembered for the next start.
    Space(super::Space),
    #[allow(dead_code)] // constructed only by the tests below; the preferences page sends none of these
    MailColumnWidth {
        column: super::MailColumn,
        width: i32,
    },
    /// The grid the calendar shows.
    CalendarView(super::CalendarView),
    #[allow(dead_code)] // constructed only by the tests below; the preferences page sends none of these
    ShowDeclinedEvents(bool),
    /// The hours and days meetings usually run in.
    WorkingHours(mailrs_domain::calendar::hours::WorkingHours),
    /// Which day the calendar's grids start the week on.
    WeekStart(mailrs_domain::calendar::week::WeekStart),
    CalendarClock(super::CalendarClock),
    /// The account a new event went on.
    LastCalendarAccount(String),
    /// Folds an account's calendars under its heading in the calendar
    /// sidebar, or opens them again.
    CalendarAccountFolded {
        email: String,
        folded: bool,
    },
    /// Folds the old one switch for every account into the per-account
    /// list: all of `emails` when it was on.
    #[allow(dead_code)] // constructed only by the tests below; the preferences page sends none of these
    AllContacts(Vec<String>),
    /// The colour the flag button reaches for next.
    #[allow(dead_code)] // constructed only by the tests below; the preferences page sends none of these
    FlagColor(FlagColor),
    /// An account's signature. Blank text removes it.
    #[allow(dead_code)] // constructed only by the tests below; the preferences page sends none of these
    Signature {
        email: String,
        text: String,
    },
    /// A sender's signature choice and its saved Markdown.
    SenderSignature {
        email: String,
        mode: super::SignatureMode,
        text: String,
    },
    /// Adds the address when it is not a VIP yet, removes it when it is.
    ToggleVip {
        email: String,
        name: String,
    },
    /// Adds or removes a VIP, whatever it was before.
    #[allow(dead_code)] // constructed only by the tests below; the preferences page sends none of these
    SetVip {
        email: String,
        name: String,
        add: bool,
    },
    /// Saves a smart mailbox, replacing the one that has its id.
    SaveSmartMailbox(Box<SmartMailbox>),
    DeleteSmartMailbox(String),
    /// Moves a smart mailbox one place up (`-1`) or down (`1`).
    MoveSmartMailbox {
        id: String,
        step: isize,
    },
    /// Keeps a Hide My Email address, replacing the one with the same
    /// address.
    #[allow(dead_code)] // constructed only by the tests below; the preferences page sends none of these
    SaveHiddenAddress(HiddenAddress),
    /// Forgets the Hide My Email address with this address.
    #[allow(dead_code)] // constructed only by the tests below; the preferences page sends none of these
    ForgetHiddenAddress(String),
    /// Moves an account one place up or down among `emails`.
    MoveAccount {
        emails: Vec<String>,
        email: String,
        step: isize,
    },
    /// Inserts an account before or after another in the live account list.
    ReorderAccount {
        emails: Vec<String>,
        email: String,
        target: String,
        after: bool,
    },
    /// The name the sidebar shows for an account. Blank goes back to the
    /// address.
    AccountName {
        email: String,
        name: String,
    },
    AccountColor {
        email: String,
        index: usize,
    },
    /// A send-as address the owner configured for an SMTP account.
    SaveSender {
        account: String,
        was: Option<String>,
        sender: crate::compose::SendAsAddress,
    },
    RemoveSender {
        account: String,
        email: String,
    },
    /// Every address an account may send as, as Gmail just reported them.
    SendAsAddresses {
        account: String,
        addresses: Vec<crate::compose::SendAsAddress>,
        /// When Gmail answered, in milliseconds since the epoch.
        at: i64,
    },
    /// An account the app already had signed in to Google again. Its
    /// send-as addresses are asked for at once rather than at the next
    /// daily check, and the old list stays until Gmail answers.
    #[allow(dead_code)] // constructed only by the tests below; the preferences page sends none of these
    SignedInAgain {
        account: String,
    },
    /// The send-as address an account just sent from.
    LastSender {
        account: String,
        email: String,
    },
    /// The person took an account's storage banner down while it was full
    /// (`Some(true)`) or nearly full, or its level changed (`None`).
    StorageDismissed {
        account: String,
        full: Option<bool>,
    },
    /// The dictionaries to check an account's mail against. Empty follows
    /// the desktop's locale.
    SpellLanguages {
        account: String,
        languages: Vec<String>,
    },
    /// Keeps a word Add to Dictionary accepted.
    KeepWord(String),
}


impl Change {
    /// Makes the change and reports what the window has to redo.
    pub fn apply(self, settings: &mut Settings) -> Effects {
        let before = settings.clone();
        self.apply_to(settings);
        Effects::between(&before, settings)
    }

    /// Makes the change without working out its effects.
    pub fn apply_to(self, settings: &mut Settings) {
        match self {
            Change::MailColumnWidth { column, width } => {
                let width = Some(column.clamp(width));
                match column {
                    super::MailColumn::Mailboxes => settings.mailbox_width = width,
                    super::MailColumn::Messages => settings.message_list_width = width,
                }
            }
            Change::Threading(on) => settings.threading = on,
            Change::PullToRefresh(on) => settings.pull_to_refresh = on,
            Change::MarkRead(when) => settings.mark_read = when,
            Change::FollowSelectionDirection(on) => settings.follow_selection_direction = on,
            Change::RemoteImages(when) => settings.remote_images = when,
            Change::TextSize(size) => settings.text_size = size,
            Change::PreviewLines(lines) => settings.preview_lines = lines,
            Change::BoldUnread(on) => settings.bold_unread = on,
            Change::BoldSenders(on) => settings.bold_senders = on,
            Change::ShowAvatars(on) => settings.show_avatars = on,
            Change::Toolbar(slots) => {
                settings.toolbar = slots.map(|s| crate::ui::toolbar::layout(Some(&s)))
            }
            Change::Sidebar(layout) => settings.sidebar = layout,
            Change::SoftwareRendering(on) => settings.software_rendering = on,
            Change::StepTextSize(step) => {
                settings.text_size = if step == 0 {
                    TextSize::Normal
                } else {
                    let last = TextSize::ALL.len() as i32 - 1;
                    let next = (settings.text_size.index() as i32 + step).clamp(0, last);
                    TextSize::from_index(next as u32)
                };
            }
            Change::ColorScheme(scheme) => settings.color_scheme = scheme,
            Change::Language(code) => settings.language = code,
            Change::Notifications(on) => settings.notifications = on,
            Change::NotificationPreviews(on) => settings.notification_previews = on,
            Change::NotificationMessagePreview(on) => settings.notification_message_preview = on,
            Change::NotificationBoldSubject(on) => settings.notification_bold_subject = on,
            Change::NotificationPreviewLength(length) => {
                settings.notification_preview_length = length
            }
            Change::NotifyVipsOnly(on) => settings.notify_vips_only = on,
            Change::NotificationButton { button, show } => {
                settings.show_notification_button(button, show)
            }
            Change::EventReminders(on) => settings.event_reminders = on,
            Change::UndoSend(delay) => settings.undo_send = delay,
            Change::DefaultAccount(email) => settings.default_account = email,
            Change::AccountDefaults(defaults) => settings.account_defaults = defaults,
            Change::InboxCategories(on) => settings.inbox_categories = on,
            Change::DefaultCategory(category) => settings.default_category = category,
            Change::SuggestFollowUps(on) => settings.suggest_follow_ups = on,
            Change::CheckForUpdates(on) => settings.check_for_updates = on,
            Change::UpdateChecked(at) => settings.last_update_check = Some(at),
            Change::UpdateAnnounced(version) => settings.announced_update = Some(version),
            Change::ComposeFormat(format) => settings.compose_format = format,
            Change::CheckAttachments(on) => settings.check_attachments = on,
            Change::ReadReceipts(when) => settings.read_receipts = when,
            Change::SignByDefault(on) => settings.sign_by_default = on,
            Change::EncryptWhenPossible(on) => settings.encrypt_when_possible = on,
            Change::AccountContacts { email, on } => {
                let email = email.to_lowercase();
                settings.contact_accounts.retain(|e| *e != email);
                if on {
                    settings.contact_accounts.push(email);
                }
            }
            Change::AllContacts(emails) => {
                if std::mem::take(&mut settings.contacts) {
                    for email in emails {
                        let email = email.to_lowercase();
                        if !settings.contact_accounts.contains(&email) {
                            settings.contact_accounts.push(email);
                        }
                    }
                }
            }
            Change::FlagColor(color) => settings.flag_color = color,
            Change::Space(space) => settings.space = space,
            Change::CalendarView(view) => settings.calendar_view = view,
            Change::ShowDeclinedEvents(on) => settings.show_declined_events = on,
            Change::WorkingHours(hours) => settings.working_hours = hours,
            Change::WeekStart(week_start) => settings.week_start = week_start,
            Change::CalendarClock(clock) => settings.calendar_clock = clock,
            Change::LastCalendarAccount(email) => settings.last_calendar_account = Some(email),
            Change::CalendarAccountFolded { email, folded } => {
                let email = email.to_lowercase();
                settings.folded_calendar_accounts.retain(|e| *e != email);
                if folded {
                    settings.folded_calendar_accounts.push(email);
                }
            }
            Change::Signature { email, text } => settings.set_signature(&email, &text),
            Change::SenderSignature { email, mode, text } => {
                settings.signature_modes.insert(email.to_lowercase(), mode);
                settings
                    .signatures
                    .insert(email.to_lowercase(), text.trim_end().to_string());
            }
            Change::ToggleVip { email, name } => {
                settings.toggle_vip(&email, &name);
            }
            Change::SetVip { email, name, add } => {
                // Toggling is the one way in and out of the VIP list. Taking
                // an address out first lets adding it again give it a new name.
                if settings.is_vip(email.trim()) {
                    settings.toggle_vip(&email, &name);
                }
                if add {
                    settings.toggle_vip(&email, &name);
                }
            }
            Change::SaveSmartMailbox(mailbox) => {
                let mailbox = *mailbox;
                match settings
                    .smart_mailboxes
                    .iter_mut()
                    .find(|m| m.id == mailbox.id)
                {
                    Some(slot) => *slot = mailbox,
                    None => settings.smart_mailboxes.push(mailbox),
                }
            }
            Change::DeleteSmartMailbox(id) => settings.smart_mailboxes.retain(|m| m.id != id),
            Change::SaveHiddenAddress(hidden) => {
                match settings
                    .hidden_addresses
                    .iter_mut()
                    .find(|h| h.address == hidden.address)
                {
                    Some(slot) => *slot = hidden,
                    None => settings.hidden_addresses.push(hidden),
                }
            }
            Change::ForgetHiddenAddress(address) => {
                settings.hidden_addresses.retain(|h| h.address != address)
            }
            Change::MoveSmartMailbox { id, step } => settings.move_smart(&id, step),
            Change::MoveAccount {
                emails,
                email,
                step,
            } => {
                let refs: Vec<&str> = emails.iter().map(String::as_str).collect();
                settings.move_account(&refs, &email, step);
            }
            Change::ReorderAccount {
                emails,
                email,
                target,
                after,
            } => {
                let refs: Vec<&str> = emails.iter().map(String::as_str).collect();
                settings.reorder_account(&refs, &email, &target, after);
            }
            Change::AccountName { email, name } => {
                if name.trim().is_empty() {
                    settings.account_names.remove(&email);
                } else {
                    settings.account_names.insert(email, name);
                }
            }
            Change::AccountColor { email, index } => {
                settings.account_colors.insert(email, index);
            }
            Change::SaveSender {
                account,
                was,
                sender,
            } => {
                settings.save_sender(&account, was.as_deref(), sender);
            }
            Change::RemoveSender { account, email } => settings.remove_sender(&account, &email),
            Change::SendAsAddresses {
                account,
                addresses,
                at,
            } => {
                let key = account.to_lowercase();
                settings.send_as_checked.insert(key.clone(), at);
                settings.send_as.insert(key, addresses);
            }
            Change::SignedInAgain { account } => {
                settings.send_as_checked.remove(&account.to_lowercase());
            }
            Change::LastSender { account, email } => {
                settings.last_sender.insert(account.to_lowercase(), email);
            }
            Change::StorageDismissed { account, full } => match full {
                Some(full) => {
                    settings
                        .storage_dismissed
                        .insert(account.to_lowercase(), full);
                }
                None => {
                    settings.storage_dismissed.remove(&account.to_lowercase());
                }
            },
            Change::SpellLanguages { account, languages } => {
                let key = account.to_lowercase();
                if languages.is_empty() {
                    settings.spell_languages.remove(&key);
                } else {
                    settings.spell_languages.insert(key, languages);
                }
            }
            Change::KeepWord(word) => {
                let word = word.trim().to_lowercase();
                if !word.is_empty() && !settings.spell_words.contains(&word) {
                    settings.spell_words.push(word);
                    settings.spell_words.sort();
                }
            }
        }
    }
}





/// One part of the window that a settings change leaves stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Effect {
    /// The list groups mail differently, so list the mailbox again.
    ListShape,
    /// Whether a touchpad pull checks for mail.
    PullToRefresh,
    /// The sidebar's accounts: their order, names, colours, smart
    /// mailboxes, and VIPs.
    Accounts,
    /// Rows carry an account's colour, so draw them again.
    RowColors,
    /// Preview length and unread weight, without fetching the list again.
    RowAppearance,
    /// A smart mailbox's conditions, which the one on screen holds a copy of.
    SmartMailboxes,
    /// Who counts as a VIP, which the open conversation marks.
    Vips,
    /// Whether Follow Up belongs in the sidebar.
    FollowUps,
    /// Whether the inbox splits into categories.
    Categories,
    /// How large the conversation's text is.
    TextSize,
    /// Whether contacts supply names and photos, which rows and the open
    /// conversation show.
    Contacts,
    /// Light or dark.
    Theme,
    /// The interface's language, which only a restart can change: GTK and
    /// gettext both read the locale as the process starts. The window says
    /// so and offers a restart rather than translating half of itself.
    Language,
    /// The week start or time format, which an open calendar redraws for at once.
    Calendar,
    Toolbar,
}

impl Effect {
    /// In the order the window applies them: accounts first, because the
    /// rows and the smart mailbox on screen read what it sets.
    pub const ALL: [Effect; 15] = [
        Effect::ListShape,
        Effect::PullToRefresh,
        Effect::Accounts,
        Effect::RowColors,
        Effect::RowAppearance,
        Effect::SmartMailboxes,
        Effect::Vips,
        Effect::FollowUps,
        Effect::Categories,
        Effect::TextSize,
        Effect::Contacts,
        Effect::Theme,
        Effect::Language,
        Effect::Calendar,
        Effect::Toolbar,
    ];
}

/// The effects of one change: what the window redraws, each at most once
/// and in [`Effect::ALL`] order, and what the app does to the address books
/// on this computer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Effects {
    shown: Vec<Effect>,
    address_books: AddressBooks,
}

/// What a change to the contact switches asks of the address books kept on
/// this computer. It follows from the settings alone, so Preferences, the
/// startup fold of the old switch, and any later caller of
/// [`Change::AccountContacts`] read and forget the same way.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddressBooks {
    /// An account started reading its contacts: read the address books now,
    /// and ask Google for access where an account lacks it.
    pub read: bool,
    /// The accounts, by lower-case address, that stopped reading contacts.
    /// Their stored contacts and photos go.
    pub forget: Vec<String>,
}

impl AddressBooks {
    fn between(before: &Settings, after: &Settings) -> AddressBooks {
        let started = after
            .contact_accounts
            .iter()
            .any(|email| !before.contact_accounts.contains(email));
        // The fold turns the old switch off as it turns each account on, and
        // it read every account's book even when the list already held them.
        let folded = before.contacts && !after.contacts;
        AddressBooks {
            read: started || folded,
            forget: before
                .contact_accounts
                .iter()
                .filter(|email| !after.contact_accounts.contains(email))
                .cloned()
                .collect(),
        }
    }
}

impl Effects {
    /// Nothing on screen has to change.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.shown.is_empty()
    }

    pub fn has(&self, effect: Effect) -> bool {
        self.shown.contains(&effect)
    }

    #[cfg(test)]
    pub fn iter(&self) -> impl Iterator<Item = Effect> + '_ {
        self.shown.iter().copied()
    }

    #[cfg(test)]
    pub fn address_books(&self) -> &AddressBooks {
        &self.address_books
    }

    /// What changed between two sets of preferences.
    ///
    /// Every field is named below, so a new preference will not compile
    /// until someone says whether the window has to react to it.
    pub fn between(before: &Settings, after: &Settings) -> Effects {
        let Settings {
            threading,
            pull_to_refresh,
            mark_read,
            follow_selection_direction,
            remote_images,
            text_size,
            preview_lines,
            bold_unread,
            bold_senders,
            show_avatars,
            toolbar,
            sidebar,
            software_rendering,
            color_scheme,
            language,
            notifications,
            notification_previews,
            default_account,
            account_defaults,
            signatures,
            signature_modes,
            undo_send,
            flag_color,
            vips,
            notify_vips_only,
            notification_buttons,
            notification_message_preview,
            notification_bold_subject,
            notification_preview_length,
            event_reminders,
            smart_mailboxes,
            account_order,
            account_colors,
            account_names,
            hidden_addresses,
            inbox_categories,
            default_category,
            suggest_follow_ups,
            spell_languages,
            spell_words,
            last_sender,
            storage_dismissed,
            send_as,
            send_as_checked,
            compose_format,
            check_attachments,
            read_receipts,
            sign_by_default,
            encrypt_when_possible,
            contacts,
            contact_accounts,
            check_for_updates,
            last_update_check,
            announced_update,
            space,
            mailbox_width,
            message_list_width,
            calendar_view,
            show_declined_events,
            working_hours,
            week_start,
            calendar_clock,
            last_calendar_account,
            folded_calendar_accounts,
        } = after;
        // These leave the window as it is. The flag colour, the delay before
        // Send commits, and the rest are read when they are needed, so
        // changing one saves the file and stops there.
        let _quiet = (
            mark_read,
            follow_selection_direction,
            remote_images,
            // Read once, before the web engine starts: a change here
            // takes effect at the next start.
            software_rendering,
            notifications,
            notification_previews,
            default_account,
            account_defaults,
            signatures,
            signature_modes,
            undo_send,
            flag_color,
            notify_vips_only,
            notification_buttons,
            notification_message_preview,
            notification_bold_subject,
            notification_preview_length,
            // The reminder scheduler reads this on each check, at most a
            // minute away.
            event_reminders,
            hidden_addresses,
            // The composer reads these when it opens, so a refreshed alias
            // list or a newly kept word changes nothing already on screen.
            spell_languages,
            spell_words,
            last_sender,
            // The window rebuilds its banners itself after a dismissal.
            storage_dismissed,
            send_as,
            send_as_checked,
            compose_format,
            check_attachments,
            // The run reads this as each message opens.
            read_receipts,
            sign_by_default,
            encrypt_when_possible,
            // The updater reads these when its timer fires.
            check_for_updates,
            last_update_check,
            announced_update,
            // The calendar changes its own view as the person picks one,
            // and the setting only remembers the pick for the next start.
            space,
            mailbox_width,
            message_list_width,
            calendar_view,
            show_declined_events,
            // The grid and the free-time tool read this as they need it,
            // so changing it saves the file and stops there too.
            working_hours,
            // The New Event button remembers this by itself, for the
            // next new event; nothing on screen reads it.
            last_calendar_account,
            // The calendar sidebar folds the account itself as the
            // person clicks its heading.
            folded_calendar_accounts,
        );
        let smart_changed = *smart_mailboxes != before.smart_mailboxes;
        let colors_changed = *account_colors != before.account_colors;
        let vips_changed = *vips != before.vips;
        // Walking Effect::ALL keeps the order the window relies on.
        let shown = Effect::ALL
            .into_iter()
            .filter(|effect| match effect {
                Effect::ListShape => *threading != before.threading,
                Effect::PullToRefresh => *pull_to_refresh != before.pull_to_refresh,
                Effect::Accounts => {
                    smart_changed
                        || colors_changed
                        || vips_changed
                        || *sidebar != before.sidebar
                        || *account_order != before.account_order
                        || *account_names != before.account_names
                }
                Effect::RowColors => colors_changed,
                Effect::RowAppearance => {
                    *preview_lines != before.preview_lines
                        || *bold_unread != before.bold_unread
                        || *bold_senders != before.bold_senders
                        || *show_avatars != before.show_avatars
                }
                Effect::SmartMailboxes => smart_changed,
                Effect::Vips => vips_changed,
                Effect::FollowUps => *suggest_follow_ups != before.suggest_follow_ups,
                // The bar itself, and which of its tabs the window opens
                // on: both are the category strip redrawing.
                Effect::Categories => {
                    *inbox_categories != before.inbox_categories
                        || *default_category != before.default_category
                }
                Effect::Toolbar => *toolbar != before.toolbar,
                Effect::TextSize => *text_size != before.text_size,
                Effect::Contacts => {
                    *contacts != before.contacts || *contact_accounts != before.contact_accounts
                }
                Effect::Theme => *color_scheme != before.color_scheme,
                Effect::Language => *language != before.language,
                Effect::Calendar => {
                    *week_start != before.week_start || *calendar_clock != before.calendar_clock
                }
            })
            .collect();
        Effects {
            shown,
            address_books: AddressBooks::between(before, after),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn message_list_preferences_round_trip_and_only_redraw_rows() {
        use super::{Change, Effect, Effects};
        use crate::settings::{PreviewLines, Settings};
        let before: Settings = toml::from_str("").unwrap();
        assert_eq!(before.preview_lines, PreviewLines::Two);
        assert!(before.bold_unread);
        assert!(!before.bold_senders);
        assert!(before.show_avatars);
        for lines in [PreviewLines::None, PreviewLines::One] {
            let mut after = before.clone();
            Change::PreviewLines(lines).apply_to(&mut after);
            Change::BoldUnread(false).apply_to(&mut after);
            let saved: Settings = toml::from_str(&toml::to_string(&after).unwrap()).unwrap();
            assert_eq!(saved.preview_lines, lines);
            assert!(!saved.bold_unread);
            assert_eq!(
                Effects::between(&before, &saved).iter().collect::<Vec<_>>(),
                vec![Effect::RowAppearance]
            );
        }
    }

    #[test]
    fn sender_appearance_changes_persist_and_only_redraw_rows() {
        use super::{Change, Effect, Effects};
        use crate::settings::Settings;
        let before = Settings::default();
        for change in [Change::BoldSenders(true), Change::ShowAvatars(false)] {
            let mut after = before.clone();
            change.apply_to(&mut after);
            let saved: Settings = toml::from_str(&toml::to_string(&after).unwrap()).unwrap();
            assert_eq!(saved, after);
            assert_eq!(
                Effects::between(&before, &saved).iter().collect::<Vec<_>>(),
                vec![Effect::RowAppearance]
            );
        }
    }

    #[test]
    fn column_widths_are_bounded_and_round_trip_without_refreshing_mail() {
        use crate::settings::{MailColumn, Settings};
        let mut settings = Settings::default();
        assert_eq!(settings.mailbox_width, None);
        assert_eq!(settings.message_list_width, None);
        for (column, width) in [
            (MailColumn::Mailboxes, i32::MIN),
            (MailColumn::Messages, i32::MAX),
        ] {
            let effects = super::Change::MailColumnWidth { column, width }.apply(&mut settings);
            assert!(effects.is_empty());
        }
        assert_eq!(
            settings.mailbox_width,
            Some(MailColumn::Mailboxes.limits().0)
        );
        assert_eq!(
            settings.message_list_width,
            Some(MailColumn::Messages.limits().1)
        );
        let saved = toml::to_string(&settings).unwrap();
        let loaded: Settings = toml::from_str(&saved).unwrap();
        assert_eq!(loaded, settings);
    }

    use super::*;
    use mailrs_domain::smart::{Condition, Field};

    fn effects(change: Change) -> Effects {
        change.apply(&mut Settings::default())
    }


    fn effects_from(settings: &Settings, change: Change) -> Effects {
        let mut after = settings.clone();
        change.apply(&mut after)
    }

    fn smart(id: &str, name: &str) -> SmartMailbox {
        SmartMailbox {
            trash_sent_without_asking: false,
            unread_count: Default::default(),
            id: id.into(),
            name: name.into(),
            account: None,
            match_all: true,
            conditions: vec![Condition {
                field: Field::From,
                value: "ann".into(),
            }],
        }
    }

    #[test]
    fn read_receipts_are_asked_about_until_turned_off() {
        let mut settings: Settings = toml::from_str("threading = true\n").unwrap();
        assert_eq!(
            settings.read_receipts,
            ReadReceipts::Ask,
            "an older file asks"
        );
        let effects = Change::ReadReceipts(ReadReceipts::Never).apply(&mut settings);
        assert_eq!(settings.read_receipts, ReadReceipts::Never);
        assert!(effects.is_empty(), "the next message opened reads it");
    }

    #[test]
    fn a_storage_banner_taken_down_stays_down_across_runs() {
        let mut settings: Settings = toml::from_str("threading = true\n").unwrap();
        assert!(
            settings.storage_dismissed.is_empty(),
            "an older file has none"
        );
        Change::StorageDismissed {
            account: "Dana@Home.example".into(),
            full: Some(false),
        }
        .apply(&mut settings);
        let saved = toml::to_string(&settings).unwrap();
        let read: Settings = toml::from_str(&saved).unwrap();
        assert_eq!(
            read.storage_dismissed.get("dana@home.example"),
            Some(&false)
        );
        Change::StorageDismissed {
            account: "dana@home.example".into(),
            full: None,
        }
        .apply(&mut settings);
        assert!(settings.storage_dismissed.is_empty());
    }

    #[test]
    fn changing_the_calendar_clock_redraws_once_and_saves_the_choice() {
        let mut settings = Settings::default();
        for clock in [
            super::super::CalendarClock::Hour12,
            super::super::CalendarClock::Hour24,
            super::super::CalendarClock::Automatic,
        ] {
            let change = Change::CalendarClock(clock);
            assert_eq!(
                change
                    .clone()
                    .apply(&mut settings)
                    .iter()
                    .collect::<Vec<_>>(),
                vec![Effect::Calendar]
            );
            assert_eq!(settings.calendar_clock, clock);
            assert!(change.apply(&mut settings).is_empty());
            let saved = toml::to_string(&settings).unwrap();
            assert_eq!(
                toml::from_str::<Settings>(&saved).unwrap().calendar_clock,
                clock
            );
        }
    }

    #[test]
    fn a_change_that_alters_nothing_has_no_effects() {
        let settings = Settings::default();
        assert!(effects_from(&settings, Change::Threading(settings.threading)).is_empty());
        assert!(Effects::between(&settings, &settings).is_empty());
    }

    #[test]
    fn reading_and_display_changes_name_their_effects() {
        assert!(effects(Change::Threading(false)).has(Effect::ListShape));
        assert!(effects(Change::InboxCategories(false)).has(Effect::Categories));
        assert!(effects(Change::SuggestFollowUps(false)).has(Effect::FollowUps));
        assert!(effects(Change::TextSize(TextSize::Large)).has(Effect::TextSize));
        assert!(effects(Change::ColorScheme(ColorScheme::Dark)).has(Effect::Theme));
        assert!(
            effects(Change::WeekStart(
                mailrs_domain::calendar::week::WeekStart::Monday
            ))
            .has(Effect::Calendar)
        );
    }

    #[test]
    fn the_account_a_new_event_went_on_is_remembered_quietly() {
        let mut settings = Settings::default();
        let effects = Change::LastCalendarAccount("me@work.pt".into()).apply(&mut settings);
        assert_eq!(
            settings.last_calendar_account.as_deref(),
            Some("me@work.pt")
        );
        assert!(effects.is_empty());
    }

    #[test]
    fn a_folded_calendar_account_is_remembered_by_address() {
        let mut settings = Settings::default();
        Change::CalendarAccountFolded {
            email: "Dana@Example.com".into(),
            folded: true,
        }
        .apply_to(&mut settings);
        assert_eq!(
            settings.folded_calendar_accounts,
            vec!["dana@example.com".to_string()]
        );
        Change::CalendarAccountFolded {
            email: "dana@example.com".into(),
            folded: false,
        }
        .apply_to(&mut settings);
        assert!(settings.folded_calendar_accounts.is_empty());
    }

    #[test]
    fn folding_the_same_account_twice_keeps_one_entry() {
        let mut settings = Settings::default();
        for _ in 0..2 {
            Change::CalendarAccountFolded {
                email: "dana@example.com".into(),
                folded: true,
            }
            .apply_to(&mut settings);
        }
        assert_eq!(settings.folded_calendar_accounts.len(), 1);
    }

    #[test]
    fn pull_to_refresh_defaults_off_and_changes_without_reloading_mail() {
        let mut settings: Settings = serde_json::from_str("{}").unwrap();
        assert!(!settings.pull_to_refresh);
        let effects = Change::PullToRefresh(true).apply(&mut settings);
        assert_eq!(
            effects.iter().collect::<Vec<_>>(),
            vec![Effect::PullToRefresh]
        );
        let saved: Settings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert!(saved.pull_to_refresh);
    }

    #[test]
    fn small_preferences_need_no_reload() {
        // The list the module's comment calls quiet, checked one by one.
        let quiet = [
            Change::MarkRead(MarkRead::Manually),
            Change::FollowSelectionDirection(false),
            Change::RemoteImages(RemoteImages::Always),
            Change::Notifications(false),
            Change::NotificationPreviews(false),
            Change::NotificationMessagePreview(true),
            Change::NotificationBoldSubject(true),
            Change::NotificationPreviewLength(super::super::NotificationPreviewLength::Long),
            Change::NotifyVipsOnly(true),
            Change::UndoSend(UndoSend::Thirty),
            Change::DefaultAccount(Some("ann@example.com".into())),
            Change::FlagColor(FlagColor::Blue),
            Change::Signature {
                email: "ann@example.com".into(),
                text: "Ann".into(),
            },
            Change::UpdateChecked(1_700_000_000),
            Change::UpdateAnnounced("0.2.0".into()),
            Change::Space(crate::settings::Space::Calendar),
            Change::CalendarView(crate::settings::CalendarView::Day),
            Change::ShowDeclinedEvents(true),
            Change::LastCalendarAccount("me@work.pt".into()),
            Change::CalendarAccountFolded {
                email: "me@work.pt".into(),
                folded: true,
            },
        ];
        for change in quiet {
            let named = format!("{change:?}");
            assert!(
                effects(change).is_empty(),
                "{named} should leave the window alone"
            );
        }
    }

    #[test]
    fn text_size_steps_stop_at_the_ends() {
        let mut settings = Settings::default();
        Change::StepTextSize(1).apply_to(&mut settings);
        assert_eq!(settings.text_size, TextSize::Large);
        for _ in 0..5 {
            Change::StepTextSize(1).apply_to(&mut settings);
        }
        assert_eq!(settings.text_size, TextSize::Larger);
        for _ in 0..9 {
            Change::StepTextSize(-1).apply_to(&mut settings);
        }
        assert_eq!(settings.text_size, TextSize::Small);
        assert!(effects_from(&settings, Change::StepTextSize(0)).has(Effect::TextSize));
    }

    #[test]
    fn both_vip_paths_store_the_same_key_and_name() {
        let mut toggled = Settings::default();
        let mut set = Settings::default();
        let effects = Change::ToggleVip {
            email: " Ann@Example.com ".into(),
            name: "  ".into(),
        }
        .apply(&mut toggled);
        Change::SetVip {
            email: " Ann@Example.com ".into(),
            name: "  ".into(),
            add: true,
        }
        .apply(&mut set);
        assert_eq!(toggled.vips, set.vips);
        assert_eq!(toggled.vips["ann@example.com"], "Ann@Example.com");
        assert!(effects.has(Effect::Vips));
        assert!(effects.has(Effect::Accounts), "the sidebar lists VIPs");

        // Adding twice keeps one entry and takes the newer name.
        let again = Change::SetVip {
            email: "ANN@example.com".into(),
            name: "Ann Lee".into(),
            add: true,
        }
        .apply(&mut set);
        assert_eq!(set.vips.len(), 1);
        assert_eq!(set.vips["ann@example.com"], "Ann Lee");
        assert!(again.has(Effect::Vips));
        // Adding the same name again, or removing someone who is not there,
        // changes nothing.
        assert!(
            Change::SetVip {
                email: "ann@example.com".into(),
                name: "Ann Lee".into(),
                add: true,
            }
            .apply(&mut set)
            .is_empty()
        );
        assert!(
            Change::SetVip {
                email: "nobody@example.com".into(),
                name: String::new(),
                add: false,
            }
            .apply(&mut set)
            .is_empty()
        );
        let removed = Change::SetVip {
            email: "Ann@Example.com".into(),
            name: String::new(),
            add: false,
        }
        .apply(&mut set);
        assert!(set.vips.is_empty());
        assert!(removed.has(Effect::Vips));
    }

    #[test]
    fn smart_mailboxes_save_move_and_go() {
        let mut settings = Settings::default();
        let saved =
            Change::SaveSmartMailbox(Box::new(smart("s1", "From Ann"))).apply(&mut settings);
        assert!(saved.has(Effect::Accounts) && saved.has(Effect::SmartMailboxes));
        Change::SaveSmartMailbox(Box::new(smart("s2", "From Bo"))).apply(&mut settings);
        // Saving an id again replaces it instead of adding a second one.
        Change::SaveSmartMailbox(Box::new(smart("s1", "From Ann Lee"))).apply(&mut settings);
        assert_eq!(settings.smart_mailboxes.len(), 2);
        assert_eq!(settings.smart_mailboxes[0].name, "From Ann Lee");
        Change::MoveSmartMailbox {
            id: "s1".into(),
            step: 1,
        }
        .apply(&mut settings);
        assert_eq!(settings.smart_mailboxes[0].id, "s2");
        Change::DeleteSmartMailbox("s2".into()).apply(&mut settings);
        assert_eq!(settings.smart_mailboxes.len(), 1);
    }

    #[test]
    fn hidden_addresses_are_kept_replaced_and_forgotten_quietly() {
        let hidden = |address: &str, active: bool| HiddenAddress {
            account: "dana@example.com".into(),
            address: address.into(),
            note: String::new(),
            created: 1,
            active,
            label_filter: Some("f1".into()),
            trash_filter: None,
        };
        let kite = "dana+kite.fern482@example.com";
        let mut settings = Settings::default();
        let saved = Change::SaveHiddenAddress(hidden(kite, true)).apply(&mut settings);
        assert_eq!(saved, Effects::default(), "nothing on screen lists them");
        Change::SaveHiddenAddress(hidden("dana+moss.olive017@example.com", true))
            .apply(&mut settings);
        // Saving an address again replaces it rather than adding a second.
        Change::SaveHiddenAddress(hidden(kite, false)).apply(&mut settings);
        assert_eq!(settings.hidden_addresses.len(), 2);
        assert!(!settings.hidden_addresses[0].active);
        Change::ForgetHiddenAddress(kite.into()).apply(&mut settings);
        assert_eq!(settings.hidden_addresses.len(), 1);
        assert_ne!(settings.hidden_addresses[0].address, kite);
    }

    #[test]
    fn account_changes_redraw_the_sidebar_and_the_rows() {
        let mut settings = Settings::default();
        let colored = Change::AccountColor {
            email: "ann@example.com".into(),
            index: 3,
        }
        .apply(&mut settings);
        assert!(colored.has(Effect::Accounts) && colored.has(Effect::RowColors));
        let named = Change::AccountName {
            email: "ann@example.com".into(),
            name: "Ann".into(),
        }
        .apply(&mut settings);
        assert!(named.has(Effect::Accounts) && !named.has(Effect::RowColors));
        Change::AccountName {
            email: "ann@example.com".into(),
            name: "   ".into(),
        }
        .apply(&mut settings);
        assert!(settings.account_names.is_empty());
        Change::MoveAccount {
            emails: vec!["a@x.com".into(), "b@x.com".into()],
            email: "b@x.com".into(),
            step: -1,
        }
        .apply(&mut settings);
        assert_eq!(settings.account_order, ["b@x.com", "a@x.com"]);
    }

    #[test]
    fn effects_come_in_one_order_without_repeats() {
        let mut before = Settings::default();
        Change::SaveSmartMailbox(Box::new(smart("s1", "From Ann"))).apply(&mut before);
        let mut after = before.clone();
        after.threading = !before.threading;
        after.pull_to_refresh = !before.pull_to_refresh;
        after.smart_mailboxes[0].name = "Renamed".into();
        after.account_colors.insert("ann@example.com".into(), 2);
        after.vips.insert("bo@example.com".into(), "Bo".into());
        after.suggest_follow_ups = !before.suggest_follow_ups;
        after.inbox_categories = !before.inbox_categories;
        after.text_size = TextSize::Small;
        after.bold_unread = false;
        after.contact_accounts = vec!["ann@example.com".into()];
        after.color_scheme = ColorScheme::Dark;
        after.language = "pt_PT".into();
        after.week_start = mailrs_domain::calendar::week::WeekStart::Monday;
        after.toolbar = Some(vec![]);
        let effects = Effects::between(&before, &after);
        assert_eq!(effects.iter().collect::<Vec<_>>(), Effect::ALL);
    }

    #[test]
    fn contacts_turn_on_and_off_one_account_at_a_time() {
        let mut settings = Settings::default();
        let on = |email: &str, on| Change::AccountContacts {
            email: email.into(),
            on,
        };
        assert!(
            on("Ann@Example.com", true)
                .apply(&mut settings)
                .has(Effect::Contacts)
        );
        on("bo@example.com", true).apply(&mut settings);
        on("ann@example.com", true).apply(&mut settings);
        assert_eq!(
            settings.contact_accounts,
            ["bo@example.com", "ann@example.com"]
        );
        assert!(settings.reads_contacts("ANN@example.com"));
        on("ann@example.com", false).apply(&mut settings);
        assert!(!settings.reads_contacts("ann@example.com"));
        assert!(settings.reads_contacts("bo@example.com"));
    }

    #[test]
    fn switching_contacts_reads_or_forgets_that_accounts_book() {
        let mut settings = Settings::default();
        let on = |email: &str, on| Change::AccountContacts {
            email: email.into(),
            on,
        };
        let started = on("Ann@Example.com", true).apply(&mut settings);
        assert_eq!(
            started.address_books(),
            &AddressBooks {
                read: true,
                forget: vec![],
            }
        );
        on("bo@example.com", true).apply(&mut settings);
        let stopped = on("ANN@example.com", false).apply(&mut settings);
        assert_eq!(
            stopped.address_books(),
            &AddressBooks {
                read: false,
                forget: vec!["ann@example.com".into()],
            }
        );
        // A switch that is already where it goes asks nothing of the books.
        assert_eq!(
            on("bo@example.com", true).apply(&mut settings),
            Effects::default()
        );
        // Nothing but the contact switches touches them.
        assert_eq!(
            Change::Threading(false)
                .apply(&mut settings)
                .address_books(),
            &AddressBooks::default()
        );
    }

    #[test]
    fn the_old_switch_for_every_account_folds_in_once() {
        let emails = || vec!["ann@example.com".to_string(), "bo@example.com".to_string()];
        let mut settings = Settings {
            contacts: true,
            ..Settings::default()
        };
        let folded = Change::AllContacts(emails()).apply(&mut settings);
        assert!(!settings.contacts);
        assert_eq!(settings.contact_accounts, emails());
        assert!(folded.address_books().read, "the fold reads every book");
        // Off afterwards stays off: the fold does not run twice.
        Change::AccountContacts {
            email: "bo@example.com".into(),
            on: false,
        }
        .apply(&mut settings);
        assert!(
            Change::AllContacts(emails())
                .apply(&mut settings)
                .address_books()
                .forget
                .is_empty()
        );
        assert!(!settings.reads_contacts("bo@example.com"));
    }

    #[test]
    fn the_fold_reads_the_books_even_when_the_list_holds_every_account() {
        let mut settings = Settings {
            contacts: true,
            contact_accounts: vec!["ann@example.com".into()],
            ..Settings::default()
        };
        let folded = Change::AllContacts(vec!["ann@example.com".into()]).apply(&mut settings);
        assert!(folded.address_books().read);
    }

    #[test]
    fn every_effect_has_a_change_that_causes_it() {
        // A window arm nothing can reach is dead code; this catches it.
        let changes = [
            Change::Toolbar(Some(vec![])),
            Change::Threading(false),
            Change::PullToRefresh(true),
            Change::BoldUnread(false),
            Change::AccountName {
                email: "ann@example.com".into(),
                name: "Ann".into(),
            },
            Change::AccountColor {
                email: "ann@example.com".into(),
                index: 1,
            },
            Change::SaveSmartMailbox(Box::new(smart("s1", "From Ann"))),
            Change::ToggleVip {
                email: "ann@example.com".into(),
                name: "Ann".into(),
            },
            Change::SuggestFollowUps(false),
            Change::InboxCategories(false),
            Change::StepTextSize(1),
            Change::AccountContacts {
                email: "ann@example.com".into(),
                on: true,
            },
            Change::ColorScheme(ColorScheme::Light),
            Change::Language("pt_PT".into()),
            Change::WeekStart(mailrs_domain::calendar::week::WeekStart::Monday),
        ];
        let mut seen: Vec<Effect> = Vec::new();
        for change in changes {
            for effect in effects(change).iter() {
                if !seen.contains(&effect) {
                    seen.push(effect);
                }
            }
        }
        seen.sort();
        assert_eq!(seen, Effect::ALL);
    }

    #[test]
    fn turning_event_reminders_off_changes_nothing_on_screen() {
        let mut settings = Settings::default();
        let effects = Change::EventReminders(false).apply(&mut settings);
        assert!(!settings.event_reminders);
        assert!(
            effects.is_empty(),
            "the scheduler reads the switch on its next check"
        );
    }

}
