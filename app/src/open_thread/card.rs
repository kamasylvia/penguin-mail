//! One invitation as its card shows it, and the calendars a file's
//! events can go on. GTK draws the card; the thread run fills these in.
//! Both windows read the same types.

use mailrs_domain::invitation::{Answer, Invitation};
use mailrs_domain::{AccountId, Address, EpochMillis};
use mailrs_domain::translate::{fill, gettext};
use mailrs_sync::{Change, Spot};

/// The line above the card: what this message does to an event the user
/// already has, or that the organizer called it off.
pub fn news_line(
    change: Option<Change>,
    invitation: &Invitation,
    now: chrono::DateTime<chrono::Local>,
) -> Option<String> {
    match change {
        Some(Change::Moved { was, all_day }) => Some(fill(
            &gettext("This meeting moved from {when}"),
            &[("when", &crate::format::event_moved_from(was, all_day, now))],
        )),
        Some(Change::Updated) => Some(gettext("The organizer changed this meeting")),
        Some(Change::Cancelled) => Some(gettext("The organizer canceled this meeting")),
        None if invitation.cancelled() => Some(gettext("This meeting is canceled")),
        None => None,
    }
}

/// A calendar the card offers to add a file's events to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddTo {
    pub account_id: AccountId,
    /// The provider's id for the calendar.
    pub calendar: String,
    /// What the picker says: the calendar's name, with the account's
    /// address after it when the person has more than one.
    pub label: String,
    /// The account's own calendar, which the picker starts on.
    pub primary: bool,
}

/// The calendars of one account a file's events can go on: the ones it
/// can write to, its own first. `account` is added to each label when
/// the person has several accounts.
pub fn targets_of(
    account_id: AccountId,
    calendars: Vec<mailrs_domain::calendar::Calendar>,
    account: Option<&str>,
) -> Vec<AddTo> {
    let mut found: Vec<AddTo> = calendars
        .into_iter()
        .filter(|calendar| calendar.access.can_write())
        .map(|calendar| AddTo {
            account_id,
            label: match account {
                Some(account) => fill(
                    &gettext("{calendar} ({account})"),
                    &[("calendar", &calendar.name), ("account", account)],
                ),
                None => calendar.name.clone(),
            },
            primary: calendar.primary,
            calendar: calendar.id,
        })
        .collect();
    found.sort_by_key(|target| !target.primary);
    found
}

/// Which time to propose to the organizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proposal {
    /// One of the times the card offered, worked out from the one the
    /// organizer asked for.
    At(EpochMillis),
    /// Whatever the user picks from a calendar.
    Pick,
}

/// One invitation as the card shows it.
#[derive(Clone)]
pub struct Showing {
    /// The message that carries the invitation, which the card sits in.
    pub message_id: String,
    pub invitation: Invitation,
    /// The other events of the same file, for a card that adds them.
    pub also: Vec<Invitation>,
    pub change: Option<Change>,
    /// The answer the user already sent, if any. It wins over the guest
    /// list the organizer sent, which was written before the user answered.
    pub answer: Option<Answer>,
    /// The addresses of the account the message arrived in, so the card can
    /// find the user among the guests and call them "You".
    pub me: Vec<String>,
    /// Where the event sits in the calendar's copy on this computer, once
    /// the thread run has looked. `None` until then, and for an event the
    /// copy lacks.
    pub on_calendar: Option<Spot>,
}

impl Showing {
    /// The address an answer goes out as: the one the invitation reached,
    /// under the name the organizer put on the guest list, so a reply
    /// matches the guest it answers for. An invitation that lists none of
    /// the account's addresses answers as the account itself.
    pub fn answering_as(&self) -> Option<Address> {
        let guest = self.invitation.me(&self.me);
        Some(Address {
            name: guest.and_then(|guest| guest.who.name.clone()),
            email: match guest {
                Some(guest) => guest.who.email.clone(),
                None => self.me.first()?.clone(),
            },
        })
    }
}
