//! The unsubscribe dialog's words and plain data, shared by the GTK
//! dialog and the GPUI shell.

use mailrs_domain::translate::{fill, fill_plural, gettext};

use crate::unsubscribe_page::{Outcome, Prepared, Step};

/// One list on the dialog, and what leaving it will do.
pub struct ListLine {
    /// The sender as a person reads it, "Trail Notes".
    pub name: String,
    pub way: Way,
}

/// The way out of one list, as far as it is known.
pub enum Way {
    /// The page is still being read. The line carries a spinner until
    /// one of the others arrives to take its place.
    Reading,
    /// The sender promised RFC 8058, and one request is the whole of it.
    OneClick,
    /// A request goes out as mail from `from` to `to`, with the subject
    /// and body the list asked for. The dialog shows all of it, since the
    /// list chose every word but `from`.
    Mail {
        from: String,
        to: String,
        subject: String,
        body: String,
    },
    /// The page was read and decided on.
    Page(Prepared),
}

pub(crate) fn anyone_reading(ways: &[Way]) -> bool {
    ways.iter().any(|way| matches!(way, Way::Reading))
}

/// The question at the top. One list is named; several are counted.
pub(crate) fn heading(lines: &[ListLine]) -> String {
    match lines {
        [only] => fill(
            &gettext("Unsubscribe from {sender}?"),
            &[("sender", &only.name)],
        ),
        many => fill_plural(
            "Unsubscribe from {count} list?",
            "Unsubscribe from {count} lists?",
            many.len(),
            &[("count", &many.len().to_string())],
        ),
    }
}

/// The line under the question, for a dialog that will load a page.
/// Loading one is an act the sender can see, which is worth saying
/// before it happens rather than after.
pub(crate) fn body(lines: &[ListLine]) -> Option<String> {
    let page = lines
        .iter()
        .any(|line| matches!(line.way, Way::Reading | Way::Page(_)));
    page.then(|| gettext("Loading a page tells the sender you acted, as opening it yourself does."))
}

/// What one line says will happen, under the list's name.
pub fn line_text(way: &Way) -> String {
    match way {
        Way::Reading => gettext("Reading the page…"),
        Way::OneClick => gettext("ask the sender to take you off the list"),
        Way::Mail { from, .. } => fill(
            &gettext("send this request from {address}"),
            &[("address", &mask(from))],
        ),
        Way::Page(prepared) => page_text(prepared),
    }
}

/// The mail a request line sends, as the dialog shows it under the line.
/// The address it goes to is shown whole, since it is the one thing the
/// person has to check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestText {
    /// "To: leave@news.example"
    pub to: String,
    /// "Subject: unsubscribe"
    pub subject: String,
    /// The body as the plain text that goes out.
    pub body: String,
}

/// The mail `way` sends, or `None` for the ways that send no mail.
pub fn request_text(way: &Way) -> Option<RequestText> {
    let Way::Mail {
        to, subject, body, ..
    } = way
    else {
        return None;
    };
    Some(RequestText {
        to: fill(&gettext("To: {address}"), &[("address", to)]),
        subject: fill(&gettext("Subject: {subject}"), &[("subject", subject)]),
        body: body.clone(),
    })
}

/// What a page that has been read will have done to it. A page the rules
/// and the model both gave up on is the one the person finishes
/// themselves, in their own browser, as they did before any of this.
pub fn page_text(prepared: &Prepared) -> String {
    let plan = match &prepared.step {
        Step::AlreadyOff => return gettext("nothing: the page says you are off the list already"),
        Step::Browser(_) => return gettext("open the page in the browser"),
        Step::Submit(plan) => plan,
    };
    let button = &prepared.button;
    let site = site(&prepared.url);
    let address = mask(&prepared.address);
    let values = [
        ("button", button.as_str()),
        ("site", site.as_str()),
        ("address", address.as_str()),
    ];
    match (!plan.fill.is_empty(), !plan.tick.is_empty()) {
        (true, true) => fill(
            &gettext("press “{button}” on {site} with {address}, all emails"),
            &values,
        ),
        (true, false) => fill(
            &gettext("press “{button}” on {site} with {address}"),
            &values,
        ),
        (false, true) => fill(&gettext("press “{button}” on {site}, all emails"), &values),
        (false, false) => fill(&gettext("press “{button}” on {site}"), &values),
    }
}

/// The toast after the window's Unsubscribe has run, naming the list the
/// person just read on the dialog.
pub fn summary(name: &str, outcome: &Outcome) -> String {
    match outcome {
        Outcome::Done => fill(&gettext("Unsubscribed from {sender}"), &[("sender", name)]),
        Outcome::Unclear(_) => gettext("Sent, but the page did not say it worked"),
        Outcome::OpenInBrowser(_) => gettext("The page needs you to finish it"),
        Outcome::Failed(why) => fill(
            &gettext("Could not unsubscribe from {sender}: {reason}"),
            &[("sender", name), ("reason", why)],
        ),
    }
}

/// An address with all but its first letter hidden, "d…@gmail.com". The
/// dialog says which address goes into a page, and the whole of it
/// belongs on screen no more than a password does.
pub fn mask(address: &str) -> String {
    let Some((who, domain)) = address.split_once('@') else {
        return address.to_string();
    };
    let mut letters = who.chars();
    match letters.next() {
        Some(first) if letters.next().is_some() => format!("{first}…@{domain}"),
        _ => address.to_string(),
    }
}

/// The site a page belongs to, "news.shop.com". The scheme, the path and
/// the token an unsubscribe link carries say nothing a person reading a
/// dialog wants.
pub(crate) fn site(url: &str) -> String {
    let rest = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let host = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
    let host = match host.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => host,
    };
    host.strip_prefix("www.").unwrap_or(host).to_string()
}

/// The address a newsletter was sent to: the first of `to_and_cc` the
/// account may send mail as, and the account's own address when none of
/// them is. It is the only text Penguin Mail types into a page, so it
/// has to be one of the person's own addresses rather than whatever the
/// message happens to name.
pub fn sent_to(to_and_cc: &[String], send_as: &[String], account: &str) -> String {
    to_and_cc
        .iter()
        .find(|address| {
            send_as
                .iter()
                .any(|mine| mine.eq_ignore_ascii_case(address))
        })
        .cloned()
        .unwrap_or_else(|| account.to_string())
}
