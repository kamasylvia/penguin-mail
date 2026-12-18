//! The calendar sidebar's rules: what each account's row says, the mini
//! month's day shapes, and the calendar list's changes. The GTK widget
//! and the GPUI shell draw what these decide.

use std::collections::{HashMap, HashSet};

use chrono::{Datelike, Days, NaiveDate};
use mailrs_domain::calendar::Calendar;
use mailrs_domain::calendar::list;
use mailrs_domain::translate::{date_locale, fill, gettext};
use mailrs_domain::{Account, AccountId, AccountState, Provider};
use mailrs_store::services::Miss;
use mailrs_sync::{Missing, Offers, Withheld};

use super::range::{Range, ViewKind};

/// How far an account's calendars reach into the sidebar, worked out
/// from what its provider offers and what its own consent withheld.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalendarReach {
    /// Every calendar the account offers.
    Calendars(Vec<Calendar>),
    /// The primary calendar only: the person granted `calendar.events`
    /// but not the list scope.
    PrimaryOnly(Vec<Calendar>),
    /// The person left the calendar scope unticked, or has never been
    /// asked: no calendars, a line saying so, and Grant Access.
    Withheld,
    /// The provider keeps no calendar Penguin Mail can reach, with the
    /// reason from `offered::reason`.
    NotOffered(String),
    /// A Gmail account that holds no calendar token yet, or whose token
    /// Google refused: a line saying so and Connect.
    NotConnected,
}

/// One account's row in the calendar list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarAccount {
    pub id: AccountId,
    pub address: String,
    pub reach: CalendarReach,
    /// The calendars the person took off the list, which the "Hidden
    /// Calendars" menu at its foot offers to put back.
    pub hidden: Vec<Calendar>,
    /// Whether the account lets the list change (`Offers::calendar_list`).
    /// When it does not, the rows keep Hide from the List and lose Color,
    /// Rename, Delete and Unsubscribe, and Add Calendar skips the account.
    pub changeable: bool,
    /// Whether the account subscribes to calendars by address and adds
    /// holiday calendars (`Offers::subscriptions`). When it does not, Add
    /// Calendar offers only New Calendar and the rows lose Unsubscribe.
    pub subscribes: bool,
    pub provider: Provider,
    pub state: AccountState,
}

impl SidebarAccount {
    /// The account holds calendars and no mail. The mail sidebar has no
    /// heading for it, so its heading here carries Sign In Again and
    /// Remove Account.
    pub fn calendar_only(&self) -> bool {
        !self.provider.serves_mail()
    }

    /// A calendar account whose server stopped taking its password: the
    /// calendars the copy still holds stay listed, with a line saying so
    /// and Sign In Again under them. A mail account in that state is asked
    /// in the mail window.
    pub(crate) fn needs_sign_in(&self) -> bool {
        self.calendar_only() && self.state == AccountState::NeedsReauth
    }
}

/// The sidebar's rows from each account's provider offers, its own
/// consent, and the calendars the local copy actually holds for it. An
/// account not yet started passes `Offers::EVERYTHING`/`Withheld::NONE`
/// (`offered::offers_for`/`withheld_for`), so it reads as `Calendars`
/// until a read says otherwise, as every other feature treats an
/// account before it starts.
pub fn sidebar_accounts(
    accounts: &[(Account, Offers, Withheld, Vec<Calendar>)],
    missed: impl Fn(AccountId) -> Option<Miss>,
) -> Vec<SidebarAccount> {
    accounts
        .iter()
        .map(|(account, offers, withheld, calendars)| {
            let reach = if crate::offered::calendar_link(account, *offers).shows_connect() {
                CalendarReach::NotConnected
            } else if !offers.calendar {
                CalendarReach::NotOffered(crate::offered::reason(
                    account,
                    Missing::Calendar,
                    missed(account.id),
                ))
            } else if withheld.calendar {
                CalendarReach::Withheld
            } else if withheld.calendar_list {
                CalendarReach::PrimaryOnly(calendars.clone())
            } else {
                CalendarReach::Calendars(calendars.clone())
            };
            SidebarAccount {
                id: account.id,
                address: account.email.clone(),
                reach,
                hidden: Vec::new(),
                changeable: offers.calendar_list,
                subscribes: offers.subscriptions,
                provider: account.provider,
                state: account.state,
            }
        })
        .collect()
}

/// Moves each calendar in `unlisted`, by account, from the list to the
/// account's hidden calendars. The list stays in its own order.
pub fn take_off_the_list(
    mut rows: Vec<SidebarAccount>,
    unlisted: &HashMap<AccountId, HashSet<String>>,
) -> Vec<SidebarAccount> {
    for row in &mut rows {
        let Some(ids) = unlisted.get(&row.id) else {
            continue;
        };
        if let CalendarReach::Calendars(list) | CalendarReach::PrimaryOnly(list) = &mut row.reach {
            let (hidden, kept) = std::mem::take(list)
                .into_iter()
                .partition(|calendar| ids.contains(&calendar.id));
            *list = kept;
            row.hidden = hidden;
        }
    }
    rows
}

/// Whether an account keeps its heading in the list: not once every
/// calendar it has is off the list, since the heading would stand over
/// nothing. Hidden Calendars still brings them back. A calendar account
/// keeps its heading all the same: Sign In Again and Remove Account are
/// nowhere else.
pub fn shows_heading(account: &SidebarAccount) -> bool {
    account.calendar_only()
        || !matches!(&account.reach, CalendarReach::Calendars(list) if list.is_empty() && !account.hidden.is_empty())
}

/// Whether `change` alters what the next-event card at the foot of the
/// mail sidebar shows: which calendars count, or their colour. A choice
/// that opens a dialog changes nothing yet.
pub fn redraws_next_event(change: &ListChange) -> bool {
    matches!(
        change,
        ListChange::Shown { .. } | ListChange::Listed { .. } | ListChange::Color { .. }
    )
}

/// One item of a calendar row's menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowItem {
    Hide,
    Color,
    Rename,
    Delete,
    Unsubscribe,
}

/// What a calendar row's menu offers: hiding and a colour for every
/// calendar, and renaming and deleting for one the account owns
/// ([`list::allows`]), and unsubscribing for one it does not own.
/// Whether the account granted the permission for
/// them is asked when the person picks one, so an item that needs it
/// says why rather than going missing.
pub fn row_menu(calendar: &Calendar, changeable: bool, subscribes: bool) -> Vec<RowItem> {
    let mut items = vec![RowItem::Hide];
    if !changeable {
        return items;
    }
    let allows = list::allows(calendar);
    items.push(RowItem::Color);
    if allows.rename {
        items.push(RowItem::Rename);
    }
    if allows.delete {
        items.push(RowItem::Delete);
    }
    if allows.unsubscribe && subscribes {
        items.push(RowItem::Unsubscribe);
    }
    items
}

/// The accounts Add Calendar offers, with their addresses: every one
/// whose calendars the sidebar lists.
pub fn adding_accounts(rows: &[SidebarAccount]) -> Vec<(AccountId, String)> {
    rows.iter()
        .filter(|row| row.changeable)
        .filter(|row| {
            matches!(
                row.reach,
                CalendarReach::Calendars(_) | CalendarReach::PrimaryOnly(_)
            )
        })
        .map(|row| (row.id, row.address.clone()))
        .collect()
}

/// How many calendars every account together took off the list.
pub fn hidden_count(rows: &[SidebarAccount]) -> usize {
    rows.iter().map(|row| row.hidden.len()).sum()
}

/// The first and last day the grid shows, for the mini month's band: a
/// week's seven days. A single day gets no band, since the selected day
/// already marks it, and nor does a month, which the mini month itself
/// already shows; a band over all of it said nothing.
pub fn in_view(kind: ViewKind, day: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
    match kind {
        ViewKind::Day | ViewKind::Agenda | ViewKind::Month => None,
        ViewKind::Week => {
            let range = Range::around(kind, day);
            Some((
                range.first,
                range.first + Days::new(u64::from(range.days) - 1),
            ))
        }
    }
}

/// How one mini month day looks. `today` fills it with the accent,
/// `selected` rings it, and a day `in_view` sits on the faint band, which
/// rounds off at `band_start` and `band_end`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DayLook {
    pub today: bool,
    pub selected: bool,
    pub outside: bool,
    pub in_view: bool,
    pub band_start: bool,
    pub band_end: bool,
}

/// How `date`, in `column` of the mini month (0 to 6), looks while the
/// month starting on `month` shows, the view sits on `selected`, and the
/// grid shows `band` ([`in_view`]). The band rounds off where the range
/// starts or ends and at each row's edges.
pub fn day_look(
    date: NaiveDate,
    column: usize,
    today: NaiveDate,
    selected: NaiveDate,
    month: NaiveDate,
    band: Option<(NaiveDate, NaiveDate)>,
) -> DayLook {
    let in_view = band.is_some_and(|(first, last)| (first..=last).contains(&date));
    DayLook {
        today: date == today,
        selected: date == selected,
        outside: date.month() != month.month() || date.year() != month.year(),
        in_view,
        band_start: in_view && (column == 0 || band.is_some_and(|(first, _)| first == date)),
        band_end: in_view && (column == 6 || band.is_some_and(|(_, last)| last == date)),
    }
}

/// The day button's own classes for `look`.
pub fn day_classes(look: DayLook) -> Vec<&'static str> {
    let mut classes = vec!["flat"];
    if look.today {
        classes.push("today");
    }
    if look.selected {
        classes.push("selected");
    }
    if look.outside {
        classes.push("outside");
    }
    classes
}

/// The classes of the cell behind a day button, which draws the band.
pub fn band_classes(look: DayLook) -> Vec<&'static str> {
    let mut classes = vec!["mini-day"];
    if look.in_view {
        classes.push("in-view");
    }
    if look.band_start {
        classes.push("band-start");
    }
    if look.band_end {
        classes.push("band-end");
    }
    classes
}

/// The accounts whose invitations "Waiting for your answer" lists: those
/// whose provider offers a calendar the person has not withheld. The
/// copy keeps an account's events after it withdraws the calendar
/// permission, and a card for one of them would lead to an event the
/// person cannot answer here.
pub fn waiting_accounts(accounts: &[(Account, Offers, Withheld)]) -> Vec<AccountId> {
    accounts
        .iter()
        .filter(|(_, offers, withheld)| offers.calendar && !withheld.calendar)
        .map(|(account, _, _)| account.id)
        .collect()
}

/// The first day, on or before `day`, of the week
/// [`crate::locale_time::week_start_weekday`] starts: the mini month's
/// own copy of `range::week_start_of` (private there).
pub(crate) fn week_start_of(day: NaiveDate) -> NaiveDate {
    mailrs_domain::calendar::week::week_start_on_or_before(
        day,
        crate::locale_time::week_start_weekday(),
    )
}

/// The 1st of the month `step` months from the one `month` falls in, for
/// the mini month's arrows. Counted from the month shown, not from the
/// grid's first cell, which sits in the month before whenever the 1st is
/// not a Monday.
pub(crate) fn adjacent_month(month: NaiveDate, step: i32) -> NaiveDate {
    let first = month.with_day(1).unwrap_or(month);
    let moved = match step >= 0 {
        true => first.checked_add_months(chrono::Months::new(step.unsigned_abs())),
        false => first.checked_sub_months(chrono::Months::new(step.unsigned_abs())),
    };
    moved.unwrap_or(first)
}

/// How many weeks the mini month shows for the month starting on
/// `first`: only those holding one of its days, as the mockup draws
/// September 2026 in five rows.
pub(crate) fn weeks_shown(first: NaiveDate) -> usize {
    let last = adjacent_month(first, 1) - Days::new(1);
    let days = (last - week_start_of(first)).num_days() as usize + 1;
    days.div_ceil(7)
}

/// "M", "T", "W", … for the mini month's weekday row, starting on
/// [`crate::locale_time::week_start_weekday`], from a known Monday so
/// the locale's own weekday names decide the letter.
pub(crate) fn weekday_initials() -> Vec<String> {
    let monday = NaiveDate::from_ymd_opt(2024, 1, 1).expect("2024-01-01 is a Monday");
    mailrs_domain::calendar::week::week_columns(crate::locale_time::week_start_weekday())
        .into_iter()
        .map(|day| {
            (monday + Days::new(u64::from(day.num_days_from_monday())))
                .format_localized(&gettext("%a"), date_locale())
                .to_string()
                .chars()
                .next()
                .map(|c| c.to_string())
                .unwrap_or_default()
        })
        .collect()
}
/// What Add Calendar adds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddKind {
    /// A new calendar the account owns.
    New,
    /// A calendar someone publishes at an address.
    Subscribe,
    /// A public holiday calendar.
    Holidays,
}

/// What the person chose in the calendar list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListChange {
    /// Ticked or unticked a calendar's check.
    Shown {
        account: AccountId,
        calendar: String,
        shown: bool,
    },
    /// Took a calendar off the list, or put it back.
    Listed {
        account: AccountId,
        calendar: String,
        listed: bool,
    },
    /// Gave a calendar a colour of its own, or `None` for the provider's.
    Color {
        account: AccountId,
        calendar: String,
        color: Option<String>,
    },
    /// Folded an account's calendars under its heading, or opened them.
    Folded { address: String, folded: bool },
    /// Asked to rename a calendar, which opens a dialog.
    Rename {
        account: AccountId,
        calendar: String,
    },
    /// Asked to delete a calendar, which asks first.
    Delete {
        account: AccountId,
        calendar: String,
    },
    /// Asked to unsubscribe from a calendar, which asks first.
    Unsubscribe {
        account: AccountId,
        calendar: String,
    },
    /// Asked to add a calendar to an account, which opens a dialog.
    Add { account: AccountId, kind: AddKind },
}
/// What a screen reader hears after a calendar's name: its account's
/// address, and for one the account only reads, that it does. One string
/// with the address in it, so a translator can place it.
pub fn calendar_detail(address: &str, writable: bool) -> String {
    match writable {
        true => address.to_string(),
        false => fill(
            &gettext("{address}. You can only read this calendar"),
            &[("address", address)],
        ),
    }
}

/// What Add Calendar offers an account: a new calendar, and a
/// subscription and the holiday calendars where the provider takes them.
pub fn add_items(subscribes: bool) -> Vec<AddKind> {
    match subscribes {
        true => vec![AddKind::New, AddKind::Subscribe, AddKind::Holidays],
        false => vec![AddKind::New],
    }
}
