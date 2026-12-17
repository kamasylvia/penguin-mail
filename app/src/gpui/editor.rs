//! What the GPUI event editor's text fields mean: the day and time fields
//! read back into the draft's span, the Custom Repeat fields into a rule,
//! and the sentences around the Type row. No widgets here, so the rules
//! have tests; a draft's own rules stay in [`crate::ui::calendar::draft`].

use chrono::{Datelike, NaiveDate, NaiveTime, Timelike};
use chrono_tz::Tz;
use mailrs_domain::EpochMillis;
use mailrs_domain::calendar::Event;
use mailrs_domain::calendar::repeat::{Custom, Ends, Frequency, Repeat};
use mailrs_domain::translate::gettext;

use crate::ui::calendar::draft::{self, Draft, TypeChoice};

/// The editor's four day and time fields, as text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimeFields {
    /// The start's date.
    pub day: String,
    /// The start's time, unused for an all-day event.
    pub start: String,
    /// The end's date, or for an all-day event its last day.
    pub end_day: String,
    /// The end's time, unused for an all-day event.
    pub end: String,
}

/// The zone the draft's wall clock is read in.
fn zone_of(draft: &Draft) -> Tz {
    draft.zone.parse().unwrap_or_else(|_| draft::local_zone())
}

/// What the editor's day and time fields show for `draft`. An all-day
/// event's end is the midnight after its last day, so its end field shows
/// the day before, in UTC; a timed event shows the wall clock in its own
/// zone.
pub fn time_fields(draft: &Draft) -> TimeFields {
    if draft.all_day {
        let first = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(draft.start)
            .unwrap_or_default()
            .date_naive();
        let last = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(
            (draft.end - 1).max(draft.start),
        )
        .unwrap_or_default()
        .date_naive();
        return TimeFields {
            day: first.format("%Y-%m-%d").to_string(),
            start: String::new(),
            end_day: last.format("%Y-%m-%d").to_string(),
            end: String::new(),
        };
    }
    let zone = zone_of(draft);
    let start = chrono::DateTime::from_timestamp_millis(draft.start)
        .unwrap_or_default()
        .with_timezone(&zone);
    let end = chrono::DateTime::from_timestamp_millis(draft.end)
        .unwrap_or_default()
        .with_timezone(&zone);
    TimeFields {
        day: start.format("%Y-%m-%d").to_string(),
        start: start.format("%H:%M").to_string(),
        end_day: end.format("%Y-%m-%d").to_string(),
        end: end.format("%H:%M").to_string(),
    }
}

/// The span the four fields name, in the draft's zone, or the sentence
/// saying why they name none.
pub fn span_from_fields(
    draft: &Draft,
    fields: &TimeFields,
) -> Result<(EpochMillis, EpochMillis), String> {
    let bad = || gettext("The date or time does not read as one.");
    if draft.all_day {
        let first =
            NaiveDate::parse_from_str(fields.day.trim(), "%Y-%m-%d").map_err(|_| bad())?;
        let last =
            NaiveDate::parse_from_str(fields.end_day.trim(), "%Y-%m-%d").map_err(|_| bad())?;
        let last = last.max(first);
        let from = utc_midnight(first);
        let after = last.checked_add_days(chrono::Days::new(1)).unwrap_or(last);
        let to = utc_midnight(after);
        if to <= from {
            return Err(gettext("The event would end before it starts."));
        }
        return Ok((from, to));
    }
    let day = NaiveDate::parse_from_str(fields.day.trim(), "%Y-%m-%d").map_err(|_| bad())?;
    let start = NaiveTime::parse_from_str(fields.start.trim(), "%H:%M").map_err(|_| bad())?;
    let end_day =
        NaiveDate::parse_from_str(fields.end_day.trim(), "%Y-%m-%d").map_err(|_| bad())?;
    let end = NaiveTime::parse_from_str(fields.end.trim(), "%H:%M").map_err(|_| bad())?;
    let zone = zone_of(draft);
    let from = crate::ui::calendar::layout::instant_at(day, hours(start), &zone);
    let to = crate::ui::calendar::layout::instant_at(end_day, hours(end), &zone);
    if to <= from {
        return Err(gettext("The event would end before it starts."));
    }
    Ok((from, to))
}

fn hours(time: NaiveTime) -> f64 {
    f64::from(time.hour()) + f64::from(time.minute()) / 60.0 + f64::from(time.second()) / 3600.0
}

fn utc_midnight(day: NaiveDate) -> EpochMillis {
    day.and_hms_opt(0, 0, 0)
        .expect("midnight exists")
        .and_utc()
        .timestamp_millis()
}

/// The day the editor's start field names, for the Repeats row's presets
/// and the Custom Repeat page; the draft's own start day when the field
/// does not read as a date yet.
pub fn start_day(draft: &Draft, day_field: &str) -> NaiveDate {
    NaiveDate::parse_from_str(day_field.trim(), "%Y-%m-%d").unwrap_or_else(|_| {
        chrono::DateTime::from_timestamp_millis(draft.start)
            .unwrap_or_default()
            .with_timezone(&zone_of(draft))
            .date_naive()
    })
}

/// The sentence under a Type row that cannot change a new event's type:
/// out of office and focus time go only on a primary calendar, and an
/// account's provider offers as many of both as it keeps.
pub fn type_note(offers_type: bool, typed: bool, creatable: &[TypeChoice]) -> String {
    match (offers_type, typed) {
        (false, false) if creatable.contains(&TypeChoice::Focus) => {
            gettext("Out of office and focus time go on a primary calendar")
        }
        (false, false) => gettext("Out of office goes on a primary calendar"),
        _ => String::new(),
    }
}

/// Who organized the event, by name where a guest row gives one, otherwise
/// the bare organizer address, as GTK's editor note words it.
pub fn organizer_words(event: &Event) -> String {
    event
        .guests
        .iter()
        .find(|guest| guest.organizer)
        .map(|guest| guest.name.clone().unwrap_or_else(|| guest.email.clone()))
        .or_else(|| event.organizer.clone())
        .unwrap_or_default()
}

/// The Custom Repeat page's state when it opens for `draft` on `day`: the
/// draft's own custom rule, or a weekly repeat on that day.
pub fn custom_seed(draft: &Draft, day: NaiveDate) -> Custom {
    match &draft.repeat {
        Repeat::Custom(custom) => custom.clone(),
        _ => Custom {
            every: 1,
            frequency: Frequency::Weekly,
            days: vec![day.weekday()],
            ends: Ends::Never,
        },
    }
}

/// The custom repeat the page's fields name. The interval and count clamp
/// to the page's ranges; a date that does not read as one keeps the dialog
/// open with that sentence.
pub fn custom_from_fields(
    custom: &Custom,
    every: &str,
    until: &str,
    count: &str,
) -> Result<Custom, String> {
    let every = every.trim().parse::<u32>().unwrap_or(1).clamp(1, 99);
    let ends = match custom.ends {
        Ends::Never => Ends::Never,
        Ends::On(_) => Ends::On(
            NaiveDate::parse_from_str(until.trim(), "%Y-%m-%d")
                .map_err(|_| gettext("The date or time does not read as one."))?,
        ),
        Ends::After(_) => Ends::After(
            count
                .trim()
                .parse::<u32>()
                .unwrap_or(1)
                .clamp(1, 999),
        ),
    };
    Ok(Custom {
        every,
        frequency: custom.frequency,
        days: custom.days.clone(),
        ends,
    })
}

/// The seed values for the Custom Repeat page's text fields: the interval,
/// the end date (the event's start day when none), and the count.
pub fn custom_fields(custom: &Custom, day: NaiveDate) -> (String, String, String) {
    let until = match custom.ends {
        Ends::On(last) => last,
        Ends::Never | Ends::After(_) => day,
    };
    let count = match custom.ends {
        Ends::After(times) => times,
        Ends::Never | Ends::On(_) => 1,
    };
    (
        custom.every.to_string(),
        until.format("%Y-%m-%d").to_string(),
        count.to_string(),
    )
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;
    use chrono_tz::Europe::Lisbon;
    use mailrs_domain::calendar::{Access, Calendar, Guest, Reminder, ReminderMethod};

    use super::*;

    fn personal() -> Calendar {
        Calendar {
            id: "me@example.com".into(),
            name: "Personal".into(),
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
        }
    }

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> EpochMillis {
        Lisbon
            .with_ymd_and_hms(y, m, d, h, min, 0)
            .single()
            .unwrap()
            .timestamp_millis()
    }

    fn draft_timed() -> Draft {
        Draft::new(
            1,
            &personal(),
            at(2026, 9, 23, 15, 0),
            at(2026, 9, 23, 16, 0),
            Lisbon,
        )
    }

    fn draft_all_day() -> Draft {
        let mut draft = draft_timed();
        draft.start = utc_midnight(NaiveDate::from_ymd_opt(2026, 9, 23).unwrap());
        draft.end = utc_midnight(NaiveDate::from_ymd_opt(2026, 9, 25).unwrap());
        draft.all_day = true;
        draft.zone = "UTC".into();
        draft
    }

    #[test]
    fn a_timed_draft_shows_its_wall_clock_in_its_own_zone() {
        let draft = draft_timed();
        assert_eq!(
            time_fields(&draft),
            TimeFields {
                day: "2026-09-23".into(),
                start: "15:00".into(),
                end_day: "2026-09-23".into(),
                end: "16:00".into(),
            }
        );
    }

    #[test]
    fn an_all_day_draft_shows_its_last_day_before_the_exclusive_end() {
        let draft = draft_all_day();
        assert_eq!(
            time_fields(&draft),
            TimeFields {
                day: "2026-09-23".into(),
                start: String::new(),
                end_day: "2026-09-24".into(),
                end: String::new(),
            }
        );
    }

    #[test]
    fn typed_fields_come_back_as_the_same_span() {
        let draft = draft_timed();
        let fields = TimeFields {
            day: "2026-09-23".into(),
            start: "15:00".into(),
            end_day: "2026-09-24".into(),
            end: "16:30".into(),
        };
        let (from, to) = span_from_fields(&draft, &fields).expect("a valid span");
        assert_eq!(from, at(2026, 9, 23, 15, 0));
        assert_eq!(to, at(2026, 9, 24, 16, 30));
    }

    #[test]
    fn an_all_day_span_runs_from_utc_midnight_to_utc_midnight() {
        let draft = draft_all_day();
        let fields = TimeFields {
            day: "2026-09-23".into(),
            start: String::new(),
            end_day: "2026-09-25".into(),
            end: String::new(),
        };
        let (from, to) = span_from_fields(&draft, &fields).expect("a valid span");
        assert_eq!(from, utc_midnight(NaiveDate::from_ymd_opt(2026, 9, 23).unwrap()));
        assert_eq!(to, utc_midnight(NaiveDate::from_ymd_opt(2026, 9, 26).unwrap()));
    }

    #[test]
    fn a_last_day_before_the_first_still_covers_one_day() {
        let draft = draft_all_day();
        let fields = TimeFields {
            day: "2026-09-23".into(),
            start: String::new(),
            end_day: "2026-09-20".into(),
            end: String::new(),
        };
        let (from, to) = span_from_fields(&draft, &fields).expect("a valid span");
        assert_eq!(to - from, 86_400_000);
    }

    #[test]
    fn words_that_are_not_a_date_or_time_are_refused() {
        let draft = draft_timed();
        let bad_day = TimeFields {
            day: "tomorrow".into(),
            ..time_fields(&draft)
        };
        assert_eq!(
            span_from_fields(&draft, &bad_day),
            Err("The date or time does not read as one.".to_string())
        );
        let bad_time = TimeFields {
            start: "25:00".into(),
            ..time_fields(&draft)
        };
        assert_eq!(
            span_from_fields(&draft, &bad_time),
            Err("The date or time does not read as one.".to_string())
        );
    }

    #[test]
    fn an_end_before_the_start_keeps_the_dialog_open() {
        let draft = draft_timed();
        let fields = TimeFields {
            start: "17:00".into(),
            end: "16:00".into(),
            ..time_fields(&draft)
        };
        assert_eq!(
            span_from_fields(&draft, &fields),
            Err("The event would end before it starts.".to_string())
        );
    }

    #[test]
    fn the_start_day_falls_back_to_the_draft_when_the_field_is_unreadable() {
        let draft = draft_timed();
        assert_eq!(
            start_day(&draft, "2026-09-24"),
            NaiveDate::from_ymd_opt(2026, 9, 24).unwrap()
        );
        assert_eq!(
            start_day(&draft, "not a day"),
            NaiveDate::from_ymd_opt(2026, 9, 23).unwrap()
        );
    }

    #[test]
    fn a_type_row_that_cannot_change_says_where_the_types_go() {
        assert_eq!(
            type_note(false, false, &[TypeChoice::Event, TypeChoice::Focus]),
            "Out of office and focus time go on a primary calendar"
        );
        assert_eq!(
            type_note(false, false, &[TypeChoice::Event, TypeChoice::OutOfOffice]),
            "Out of office goes on a primary calendar"
        );
        assert!(type_note(true, false, &[TypeChoice::Event]).is_empty());
        assert!(type_note(false, true, &[TypeChoice::Event]).is_empty());
    }

    #[test]
    fn the_organizer_note_names_the_organizer_or_their_address() {
        let event = Event {
            guests: vec![Guest {
                email: "ana@example.com".into(),
                name: Some("Ana".into()),
                organizer: true,
                ..Guest::default()
            }],
            ..Event::default()
        };
        assert_eq!(organizer_words(&event), "Ana");
        let bare = Event {
            organizer: Some("rui@example.com".into()),
            ..Event::default()
        };
        assert_eq!(organizer_words(&bare), "rui@example.com");
    }

    #[test]
    fn a_custom_repeat_seeds_weekly_on_the_start_day() {
        let draft = draft_timed();
        let day = NaiveDate::from_ymd_opt(2026, 9, 23).unwrap();
        let custom = custom_seed(&draft, day);
        assert_eq!(custom.every, 1);
        assert_eq!(custom.frequency, Frequency::Weekly);
        assert_eq!(custom.days, vec![chrono::Weekday::Wed]);
        assert_eq!(custom.ends, Ends::Never);
    }

    #[test]
    fn the_custom_fields_carry_the_interval_the_end_and_the_count() {
        let custom = Custom {
            every: 2,
            frequency: Frequency::Weekly,
            days: vec![chrono::Weekday::Wed],
            ends: Ends::On(NaiveDate::from_ymd_opt(2026, 12, 31).unwrap()),
        };
        let day = NaiveDate::from_ymd_opt(2026, 9, 23).unwrap();
        let (every, until, count) = custom_fields(&custom, day);
        assert_eq!((every.as_str(), until.as_str(), count.as_str()), ("2", "2026-12-31", "1"));
        let built = custom_from_fields(&custom, "3", "2026-10-01", "5").expect("reads");
        assert_eq!(built.every, 3);
        assert_eq!(built.ends, Ends::On(NaiveDate::from_ymd_opt(2026, 10, 1).unwrap()));
        let counted = Custom {
            every: 1,
            frequency: Frequency::Daily,
            days: Vec::new(),
            ends: Ends::After(1),
        };
        let built = custom_from_fields(&counted, "0", "bad", "7").expect("reads");
        assert_eq!(built.every, 1);
        assert_eq!(built.ends, Ends::After(7));
        let bad_date = custom_from_fields(&custom, "1", "never", "1");
        assert_eq!(bad_date, Err("The date or time does not read as one.".to_string()));
    }
}
