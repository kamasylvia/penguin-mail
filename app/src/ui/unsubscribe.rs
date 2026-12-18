//! The dialogs that ask before loading unsubscribe pages and leaving lists.
//!
//! It takes one line or twenty, so the Unsubscribe button asks the same
//! question in the same words every time. Each line names a
//! list and says what leaving it will do: a request to the sender, a
//! mail from the person's own address, or a button pressed on the
//! sender's page with the address the newsletter was sent to. Reading a
//! page takes up to twenty seconds, so a line that is still being read
//! carries a spinner and fills itself in when the read ends, and
//! Unsubscribe stays insensitive until every line has settled.
//!
//! The words are this module's, translated; [`crate::unsubscribe_page`]
//! keeps its outcomes in plain English for the log.
//! The text half is [`line_text`], [`summary`] and [`mask`], which are
//! sentences about plain data and are tested as such.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use futures::future::{Either, select};
use gtk::glib;
use mailrs_domain::translate::gettext;

#[cfg(test)]
use crate::unsubscribe_page::{Outcome, Prepared, Step};
pub(crate) use crate::shared::unsubscribe::*;


/// The width of the list when it shows a request mail. A 360-pixel phone
/// screen less the dialog's margins still holds it.
const REQUEST_WIDTH: i32 = 300;

/// The response that goes ahead. Cancel, Escape and closing the dialog
/// all answer something else, and none of them submits anything.
const GO: &str = "go";

/// Asks before any sender page is contacted. URLs remain plain text so
/// the sender cannot turn the permission question into markup or links.
pub async fn confirm_pages(parent: &impl IsA<gtk::Widget>, urls: Vec<String>) -> bool {
    let dialog = adw::AlertDialog::new(
        Some(&gettext("Load Unsubscribe Pages?")),
        Some(&gettext(
            "Loading these pages contacts their servers and runs their scripts. The sender may learn that you opened the link, and opening it may unsubscribe you. You will be asked again before a form is submitted.",
        )),
    );
    let addresses = gtk::Label::builder()
        .label(urls.join("\n\n"))
        .selectable(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.0)
        .build();
    dialog.set_extra_child(Some(&addresses));
    dialog.add_responses(&[("cancel", &gettext("Cancel")), (GO, &gettext("Load Pages"))]);
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("cancel"));
    dialog.choose_future(Some(parent)).await == GO
}

/// Asks about `lines`, filling each of them in as `updates` says what a
/// page turned out to hold. Answers the ticked lines, each with the way
/// it settled on, or nothing when the person said no.
///
/// The caller keeps whatever else it knows about a list in the same
/// order, since the index of a line is what comes back with it.
pub async fn confirm(
    parent: &impl IsA<gtk::Widget>,
    lines: Vec<ListLine>,
    updates: async_channel::Receiver<(usize, Way)>,
) -> Option<Vec<(usize, Way)>> {
    let dialog = adw::AlertDialog::new(Some(&heading(&lines)), body(&lines).as_deref());
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    let mut rows = Vec::with_capacity(lines.len());
    let ways = Rc::new(RefCell::new(Vec::with_capacity(lines.len())));
    for line in lines {
        let check = gtk::CheckButton::builder().active(true).build();
        // The row's title is the list's name, and a checkbox beside it
        // carries no words of its own, so a screen reader is told the
        // name here too.
        crate::ui::name(&check, &line.name);
        let spinner = adw::Spinner::builder()
            .visible(matches!(line.way, Way::Reading))
            .build();
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&line.name))
            .subtitle(glib::markup_escape_text(&line_text(&line.way)))
            .activatable_widget(&check)
            .build();
        row.add_prefix(&check);
        row.add_suffix(&spinner);
        list.append(&row);
        if let Some(request) = request_text(&line.way) {
            list.append(&request_row(&request));
        }
        rows.push(Line {
            check,
            row,
            spinner,
        });
        ways.borrow_mut().push(line.way);
    }
    dialog.set_extra_child(Some(&list));
    // A request shows an address whole, and at the dialog's usual width a
    // long one breaks at its hyphens. This widens it as far as a phone's
    // screen still holds.
    if ways
        .borrow()
        .iter()
        .any(|way| matches!(way, Way::Mail { .. }))
    {
        list.set_width_request(REQUEST_WIDTH);
    }
    dialog.add_responses(&[
        ("cancel", &gettext("Cancel")),
        (GO, &gettext("Unsubscribe")),
    ]);
    dialog.set_response_appearance(GO, adw::ResponseAppearance::Suggested);
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some(GO));
    dialog.set_response_enabled(GO, !anyone_reading(&ways.borrow()));

    let rows = Rc::new(rows);
    let settling = settle(dialog.clone(), Rc::clone(&rows), Rc::clone(&ways), updates);
    let answering = dialog.choose_future(Some(parent));
    futures::pin_mut!(settling, answering);
    let answer = match select(answering, settling).await {
        // The person answered while a page was still loading. The read
        // goes on until the run that started it drops the browser.
        Either::Left((answer, _)) => answer,
        Either::Right((_, answering)) => answering.await,
    };
    if answer != GO {
        return None;
    }
    let ways = std::mem::take(&mut *ways.borrow_mut());
    Some(
        ways.into_iter()
            .enumerate()
            .filter(|(at, _)| rows[*at].check.is_active())
            .collect(),
    )
}

/// The row under a request line that shows the mail word for word, laid
/// out as a mail reads: the address, the subject, then the body. Every
/// label takes its text as it is, never as markup. `mailrs_sync` keeps a
/// body only up to a thousand characters, and the dialog scrolls when that
/// makes it tall.
fn request_row(request: &RequestText) -> gtk::ListBoxRow {
    let label = |text: &str, class: &str| {
        gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .css_classes([class])
            .build()
    };
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    column.append(&label(&request.to, "body"));
    column.append(&label(&request.subject, "body"));
    let body = label(&request.body, "monospace");
    body.set_margin_top(8);
    column.append(&body);
    gtk::ListBoxRow::builder()
        .child(&column)
        .activatable(false)
        .selectable(false)
        .build()
}

/// One line's widgets, kept so that a page arriving late can fill the
/// line in.
struct Line {
    check: gtk::CheckButton,
    row: adw::ActionRow,
    spinner: adw::Spinner,
}

/// Fills lines in as their pages arrive, and lets Unsubscribe go
/// sensitive once none is left reading. It ends when whoever is reading
/// the pages has nothing more to send.
async fn settle(
    dialog: adw::AlertDialog,
    rows: Rc<Vec<Line>>,
    ways: Rc<RefCell<Vec<Way>>>,
    updates: async_channel::Receiver<(usize, Way)>,
) {
    while let Ok((at, way)) = updates.recv().await {
        let Some(line) = rows.get(at) else {
            continue;
        };
        line.row
            .set_subtitle(&glib::markup_escape_text(&line_text(&way)));
        line.spinner.set_visible(false);
        let mut ways = ways.borrow_mut();
        if let Some(held) = ways.get_mut(at) {
            *held = way;
        }
        dialog.set_response_enabled(GO, !anyone_reading(&ways));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unsubscribe_page::Plan;

    fn prepared(step: Step, button: &str) -> Prepared {
        Prepared {
            url: "https://news.shop.com/u/9f2?t=abc".to_string(),
            address: "dana@gmail.com".to_string(),
            button: button.to_string(),
            step,
        }
    }

    fn plan(fill: bool, tick: bool) -> Step {
        Step::Submit(Plan {
            form: 0,
            fill: match fill {
                true => vec![(1, "dana@gmail.com".to_string())],
                false => Vec::new(),
            },
            tick: match tick {
                true => vec![2],
                false => Vec::new(),
            },
            press: 3,
        })
    }

    #[test]
    fn a_page_line_names_the_button_the_site_and_the_address() {
        assert_eq!(
            line_text(&Way::Page(prepared(plan(true, true), "Unsubscribe"))),
            "press “Unsubscribe” on news.shop.com with d…@gmail.com, all emails"
        );
        assert_eq!(
            line_text(&Way::Page(prepared(plan(true, false), "Confirm"))),
            "press “Confirm” on news.shop.com with d…@gmail.com"
        );
        assert_eq!(
            line_text(&Way::Page(prepared(plan(false, false), "Unsubscribe"))),
            "press “Unsubscribe” on news.shop.com"
        );
    }

    #[test]
    fn a_page_nobody_could_read_says_it_goes_to_the_browser() {
        let url = "https://news.shop.com/u/9f2".to_string();
        assert_eq!(
            line_text(&Way::Page(prepared(Step::Browser(url), ""))),
            "open the page in the browser"
        );
        assert_eq!(
            line_text(&Way::Page(prepared(Step::AlreadyOff, ""))),
            "nothing: the page says you are off the list already"
        );
    }

    #[test]
    fn the_other_two_ways_out_say_what_they_do() {
        assert_eq!(
            line_text(&Way::OneClick),
            "ask the sender to take you off the list"
        );
        let mail = Way::Mail {
            from: "dana@gmail.com".to_string(),
            to: "leave@news.example".to_string(),
            subject: "Remove me".to_string(),
            body: "Please take me off.\n<b>Thanks</b>".to_string(),
        };
        assert_eq!(line_text(&mail), "send this request from d…@gmail.com");
        // The address the mail goes to is shown whole: it is the one the
        // person has to check.
        assert_eq!(
            request_text(&mail),
            Some(RequestText {
                to: "To: leave@news.example".to_string(),
                subject: "Subject: Remove me".to_string(),
                body: "Please take me off.\n<b>Thanks</b>".to_string(),
            })
        );
        assert_eq!(request_text(&Way::OneClick), None);
        assert_eq!(line_text(&Way::Reading), "Reading the page…");
    }

    #[test]
    fn an_address_keeps_its_first_letter_and_its_domain() {
        assert_eq!(mask("dana@gmail.com"), "d…@gmail.com");
        // Nothing worth hiding, and nothing to hide it behind.
        assert_eq!(mask("d@gmail.com"), "d@gmail.com");
        assert_eq!(mask("not an address"), "not an address");
    }

    #[test]
    fn a_site_is_the_host_without_the_rest_of_the_link() {
        assert_eq!(
            site("https://www.news.shop.com/u/9f2?t=abc"),
            "news.shop.com"
        );
        assert_eq!(site("http://list.example:8080/out"), "list.example");
        assert_eq!(site("https://news.shop.com"), "news.shop.com");
    }

    #[test]
    fn a_list_left_is_named() {
        assert_eq!(
            summary("Trail Notes", &Outcome::Done),
            "Unsubscribed from Trail Notes"
        );
    }

    #[test]
    fn one_list_that_did_not_work_says_which_and_why() {
        assert_eq!(
            summary(
                "Trail Notes",
                &Outcome::Failed("the page took longer than 20 seconds".into())
            ),
            "Could not unsubscribe from Trail Notes: the page took longer than 20 seconds"
        );
        assert_eq!(
            summary("Trail Notes", &Outcome::Unclear(String::new())),
            "Sent, but the page did not say it worked"
        );
    }

    #[test]
    fn the_address_a_newsletter_came_to_is_one_of_the_persons_own() {
        let mine = [
            "dana@gmail.com".to_string(),
            "dana@studio.example".to_string(),
        ];
        let sent = [
            "newsletter@shop.example".to_string(),
            "DANA@studio.example".to_string(),
        ];
        assert_eq!(
            sent_to(&sent, &mine, "dana@gmail.com"),
            "DANA@studio.example"
        );
        // A list that carries nobody's address in the open falls back to
        // the account it arrived in.
        let hidden = ["undisclosed-recipients:;".to_string()];
        assert_eq!(sent_to(&hidden, &mine, "dana@gmail.com"), "dana@gmail.com");
    }
}
