//! The pure part of the calendar's quick-create popover: its type
//! labels, the title it offers, the calendar choices and the scroll and
//! span arithmetic the GTK widget uses.

use mailrs_domain::AccountId;
use mailrs_domain::calendar::Calendar;
use mailrs_domain::translate::{fill, gettext};

use super::draft::{self, TypeChoice};

/// The name the type switch gives each toggle, and back.
pub(crate) fn toggle_name(choice: TypeChoice) -> &'static str {
    match choice {
        TypeChoice::Event => "event",
        TypeChoice::Focus => "focus",
        TypeChoice::OutOfOffice => "away",
    }
}

pub(crate) fn toggle_choice(name: &str) -> TypeChoice {
    match name {
        "focus" => TypeChoice::Focus,
        "away" => TypeChoice::OutOfOffice,
        _ => TypeChoice::Event,
    }
}

/// The type switch's words for `choice`, a button's, so in title case.
pub fn type_label(choice: TypeChoice) -> String {
    match choice {
        TypeChoice::Event => gettext("Event"),
        TypeChoice::Focus => gettext("Focus Time"),
        TypeChoice::OutOfOffice => gettext("Out of Office"),
    }
}

/// The title the field shows after the type changes from `from` to `to`:
/// the new type's own name when the field is empty or still holds the
/// old type's, else `None`, keeping what the person typed.
pub fn retitled(text: &str, from: TypeChoice, to: TypeChoice) -> Option<String> {
    (text.trim().is_empty() || text == draft::type_title(from)).then(|| draft::type_title(to))
}

/// The lines the calendar button and its list show for each choice: its
/// name, and under it the account's address once the choices span more
/// than one account, where two may share a name such as "Personal".
pub fn choice_lines(choices: &[(AccountId, String, Calendar)]) -> Vec<(String, Option<String>)> {
    let several = choices
        .iter()
        .any(|(a, _, _)| Some(a) != choices.first().map(|(a, _, _)| a));
    choices
        .iter()
        .map(|(_, address, calendar)| (calendar.name.clone(), several.then(|| address.clone())))
        .collect()
}

/// A choice as a screen reader says it: the name, then the account
/// where the list shows one.
pub fn spoken_choice(name: &str, account: Option<&str>) -> String {
    match account {
        Some(account) => fill(
            &gettext("{name}, {account}"),
            &[("name", name), ("account", account)],
        ),
        None => name.to_string(),
    }
}
/// The scroll that shows a slot from `top` to `bottom` in a view `page`
/// tall scrolled to `value`, over content `upper` tall: `value` itself
/// when the slot already shows, else the slot in the middle of the view,
/// within the content's ends.
pub fn reveal(top: f64, bottom: f64, value: f64, page: f64, upper: f64) -> f64 {
    if top >= value && bottom <= value + page {
        return value;
    }
    let middle = (top + bottom) / 2.0 - page / 2.0;
    middle.min(upper - page).max(0.0)
}
/// The part of a span from `y`, `height` tall, that falls inside a view
/// `page` tall, at least one pixel, so the popover's arrow points at
/// what shows.
pub fn clamp_span(y: f64, height: f64, page: f64) -> (f64, f64) {
    let top = y.clamp(0.0, (page - 1.0).max(0.0));
    let bottom = (y + height).min(page).max(top + 1.0);
    (top, bottom - top)
}
