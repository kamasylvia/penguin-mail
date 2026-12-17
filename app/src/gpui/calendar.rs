//! The calendar view's numbers, kept out of the shell: where a day or an
//! hour sits in the grids, which days an event covers in the all-day row,
//! what a drag or a key does to a span, and which way a swipe steps. The
//! time grid's pixels and the all-day row's lanes follow the GTK view's
//! own layout decisions (`app/src/ui/calendar/layout.rs`, `drag.rs`) so
//! the two windows move and resize events the same way.

use std::sync::Arc;

use chrono::{Days, NaiveDate, TimeZone};
use chrono_tz::Tz;
use mailrs_domain::EpochMillis;
use mailrs_domain::calendar::Occurrence;

use crate::ui::calendar::{drag, layout};

/// Width of the hour-label gutter down the time grid's left edge.
pub const GUTTER: f32 = 52.0;
/// Height of one hour's row in the time grid.
pub const HOUR: f32 = 44.0;
/// How far one all-day lane sits below the one above it.
pub const ALL_DAY_ROW: f32 = 28.0;
/// Height of an all-day card.
pub const ALL_DAY_CARD: f32 = 24.0;
/// Space above the first all-day lane.
pub const ALL_DAY_PAD: f32 = 4.0;
/// Space below the last all-day lane.
pub const ALL_DAY_PAD_BELOW: f32 = 5.0;
/// Space a timed card keeps from the hour lines.
pub const CARD_INSET: f32 = 3.0;
/// Gap between two timed cards sharing a column.
pub const LANE_GAP: f32 = 3.0;
/// The shortest a timed event's card draws.
pub const MIN_HEIGHT: f32 = ALL_DAY_CARD;
/// Gap between month cells, as the grid's `gap_1` draws it.
pub const MONTH_GAP: f32 = 4.0;
/// Height of one month cell.
pub const MONTH_CELL_HEIGHT: f32 = 108.0;
/// A press that moves less than this many pixels is a click.
pub const DRAG_THRESHOLD: f64 = 8.0;
/// A horizontal touch scroll must travel this far to step the period.
pub const SWIPE_MIN: f32 = 60.0;

/// The midnight starting `day` and the one starting the next day, in
/// `zone`.
pub fn day_span<Z: TimeZone>(day: NaiveDate, zone: &Z) -> (EpochMillis, EpochMillis) {
    let start = crate::ui::calendar::range::local_midnight(day, zone);
    let next = day.checked_add_days(Days::new(1)).unwrap_or(day);
    (start, crate::ui::calendar::range::local_midnight(next, zone))
}

/// The instant `hours` down `day`'s wall clock.
pub fn instant_at<Z: TimeZone>(day: NaiveDate, hours: f64, zone: &Z) -> EpochMillis {
    layout::instant_at(day, hours, zone)
}

/// The day column `x` sits in, when `x` is within the day columns of a
/// grid `width` wide showing `days` days: the gutter is not one.
#[cfg(test)]
pub fn column_at(x: f32, width: f32, days: usize) -> Option<usize> {
    if days == 0 || x < GUTTER || x >= width {
        return None;
    }
    let column_width = (width - GUTTER) / days as f32;
    if column_width <= 0.0 {
        return None;
    }
    Some((((x - GUTTER) / column_width).floor() as usize).min(days - 1))
}

/// The day column `x` points nearest, clamped to the days shown: what a
/// card dragged across columns reads, where the pointer may stray into
/// the gutter or past the last day.
pub fn column_clamped(x: f32, width: f32, days: usize) -> usize {
    let days = days.max(1);
    let column_width = (width - GUTTER) / days as f32;
    if column_width <= 0.0 {
        return 0;
    }
    (((x - GUTTER) / column_width).floor() as i64).clamp(0, days as i64 - 1) as usize
}

/// Wall-clock hours down the grid for `y` pixels.
pub fn time_hours(y: f32) -> f64 {
    f64::from(y) / f64::from(HOUR)
}

/// Where a timed card sits in pixels: `column`'s share of `width`, split
/// into `lanes` at `lane`, from `top_hours` to `bottom_hours` down the
/// column. The height never draws under [`MIN_HEIGHT`].
pub fn card_rect(
    column: usize,
    columns: usize,
    lane: usize,
    lanes: usize,
    top_hours: f64,
    bottom_hours: f64,
    width: f32,
) -> (f32, f32, f32, f32) {
    let columns = columns.max(1) as f32;
    let lanes = lanes.max(1) as f32;
    let column_width = (width - GUTTER) / columns;
    let lane_width =
        (column_width - 2.0 * CARD_INSET - (lanes - 1.0) * LANE_GAP) / lanes;
    let x = GUTTER
        + column as f32 * column_width
        + CARD_INSET
        + lane as f32 * (lane_width + LANE_GAP);
    let y = top_hours as f32 * HOUR + CARD_INSET / 2.0;
    let height = ((bottom_hours - top_hours) as f32 * HOUR - CARD_INSET).max(MIN_HEIGHT);
    (x, y, lane_width, height)
}

/// The height the all-day row takes for `rows` lanes.
pub fn all_day_height(rows: usize) -> f32 {
    let rows = rows.max(1) as f32;
    ALL_DAY_PAD + ALL_DAY_CARD + ALL_DAY_PAD_BELOW + (rows - 1.0) * ALL_DAY_ROW
}



/// Whether the all-day row draws `o` rather than the hours: an all-day
/// event, or a timed entry that runs whole days from midnight to
/// midnight, as an out of office does.
pub fn in_strip(o: &Occurrence) -> bool {
    o.event.all_day || layout::whole_days(o.start, o.end, &chrono::Local).is_some()
}

/// The first and last day column (end exclusive) an event covers in
/// `days`, clipped to them.
pub fn strip_columns(
    start: EpochMillis,
    end: EpochMillis,
    all_day: bool,
    days: &[NaiveDate],
) -> Option<(usize, usize)> {
    let (first, last): (NaiveDate, NaiveDate) = if all_day {
        let utc_date = |at: EpochMillis| {
            chrono::DateTime::<chrono::Utc>::from_timestamp_millis(at).map(|t| t.date_naive())
        };
        let first = utc_date(start)?;
        let last = utc_date(end)?.checked_sub_days(Days::new(1))?;
        (first, last)
    } else {
        layout::whole_days(start, end, &chrono::Local)?
    };
    date_columns(first, last, days)
}

fn date_columns(
    first: NaiveDate,
    last: NaiveDate,
    days: &[NaiveDate],
) -> Option<(usize, usize)> {
    let (&first_day, &last_day) = (days.first()?, days.last()?);
    if last < first_day || first > last_day {
        return None;
    }
    let start = (first.max(first_day) - first_day).num_days() as usize;
    let end = (last.min(last_day) - first_day).num_days() as usize + 1;
    Some((start, end))
}

/// One card the all-day row draws: where the occurrence starts and ends
/// among the days shown, and its lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StripCard {
    /// Index among the occurrences passed to [`strip_layout`].
    pub occurrence: usize,
    /// First day column, and last day column exclusive.
    pub start: usize,
    pub end: usize,
    pub lane: usize,
}

/// A run of all-day occurrences a cluster had no lane left for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StripMore {
    /// Indexes among the occurrences passed to [`strip_layout`].
    pub hidden: Vec<usize>,
    pub start: usize,
    /// Last day column exclusive.
    pub end: usize,
}

/// Lays the all-day occurrences among `occurrences` out in lanes over
/// `days`, the way GTK's `AllDayStrip` does: overlapping bars take
/// separate lanes, and past the last lane the rest fold into "more"
/// cards.
pub fn strip_layout(
    occurrences: &[Occurrence],
    days: &[NaiveDate],
) -> (Vec<StripCard>, Vec<StripMore>, usize) {
    let mut spanning: Vec<(usize, usize, usize)> = Vec::new();
    for (index, o) in occurrences.iter().enumerate() {
        if !in_strip(o) {
            continue;
        }
        if let Some((start, end)) = strip_columns(o.start, o.end, o.event.all_day, days) {
            spanning.push((index, start, end));
        }
    }
    let spans: Vec<(EpochMillis, EpochMillis)> = spanning
        .iter()
        .map(|&(_, s, e)| (s as EpochMillis, e as EpochMillis))
        .collect();
    let (placed, more) = layout::lanes(&spans);
    let mut cards = Vec::with_capacity(placed.len());
    let mut rows = 0usize;
    for p in placed {
        let (occurrence, start, end) = spanning[p.index];
        cards.push(StripCard {
            occurrence,
            start,
            end,
            lane: p.lane,
        });
        rows = rows.max(p.lane + 1);
    }
    let mut folded = Vec::with_capacity(more.len());
    for group in more {
        let hidden = group
            .hidden
            .iter()
            .filter_map(|&i| spanning.get(i).map(|&(index, _, _)| index))
            .collect::<Vec<_>>();
        let from = group.from.max(0) as usize;
        let to = group.to.max(0) as usize;
        folded.push(StripMore {
            hidden,
            start: from,
            end: to,
        });
        rows = rows.max(layout::MOST_LANES);
    }
    (cards, folded, rows.max(1))
}

/// The month cell under `(x, y)` in a month grid `width` wide, its rows
/// `cell_height` tall with `gap` between them, counting from the top
/// left as `row * 7 + column`. `None` off the grid or in a gap.
pub fn month_cell_at(
    x: f32,
    y: f32,
    width: f32,
    cell_height: f32,
    gap: f32,
    rows: usize,
) -> Option<usize> {
    if x < 0.0 || y < 0.0 || rows == 0 {
        return None;
    }
    let column_width = (width - gap * 6.0) / 7.0;
    if column_width <= 0.0 {
        return None;
    }
    let column = (x / (column_width + gap)).floor() as i64;
    let row = (y / (cell_height + gap)).floor() as i64;
    if !(0..=6).contains(&column) || row < 0 || row >= rows as i64 {
        return None;
    }
    let inside_x = x - column as f32 * (column_width + gap) <= column_width;
    let inside_y = y - row as f32 * (cell_height + gap) <= cell_height;
    (inside_x && inside_y).then_some(row as usize * 7 + column as usize)
}

/// Where the month cell at `index` sits in the grid, `(x, y, width,
/// height)`, for quick create's anchor.
pub fn month_cell_rect(
    index: usize,
    width: f32,
    cell_height: f32,
    gap: f32,
) -> (f32, f32, f32, f32) {
    let column_width = (width - gap * 6.0) / 7.0;
    let (row, column) = (index / 7, index % 7);
    (
        column as f32 * (column_width + gap),
        row as f32 * (cell_height + gap),
        column_width,
        cell_height,
    )
}

/// The move an event in Month makes when dragged from `from_cell` to
/// `to_cell`: keeping its time and length on the target day, by whole
/// UTC days for an all-day event and by calendar days in its own zone for
/// a timed one. `None` when the cell did not change.
pub fn month_landing(
    o: &Occurrence,
    from_cell: usize,
    to_cell: usize,
) -> Option<drag::Landing> {
    let days = to_cell as i64 - from_cell as i64;
    if days == 0 {
        return None;
    }
    let zone: Tz = o
        .event
        .zone
        .parse()
        .unwrap_or_else(|_| crate::ui::calendar::draft::local_zone());
    let (start, end) = drag::by_days(o.start, o.end, o.event.all_day, days, zone);
    ((start, end) != (o.start, o.end)).then_some(drag::Landing {
        start,
        end,
        all_day: o.event.all_day,
    })
}

/// Where a timed card drops when the pointer is at `pointer_time` in the
/// column whose day spans `day`: snapped to the quarter hour inside the
/// day, by the grabbed edge or the whole body. `None` when it lands
/// where it started.
pub fn grid_card_landing(
    o: &Occurrence,
    grab: drag::Grab,
    pointer_time: EpochMillis,
    day: (EpochMillis, EpochMillis),
) -> Option<drag::Landing> {
    let (start, end) = grab.settle(pointer_time, day);
    ((start, end) != (o.start, o.end)).then_some(drag::Landing {
        start,
        end,
        all_day: false,
    })
}

/// The span a drag across empty time covers, kept in its day.
pub fn selection_span(
    from: EpochMillis,
    to: EpochMillis,
    day: (EpochMillis, EpochMillis),
) -> (EpochMillis, EpochMillis) {
    drag::selection(from, drag::clamp_to_day(to, day))
}

/// The event `o` as `landing` would leave it, for the grids to draw
/// while the drop is held or asked about.
pub fn preview_occurrence(o: &Occurrence, landing: drag::Landing) -> Occurrence {
    if (o.start, o.end, o.event.all_day) == (landing.start, landing.end, landing.all_day) {
        return o.clone();
    }
    let mut event = (*o.event).clone();
    event.all_day = landing.all_day;
    event.start = landing.start;
    event.end = landing.end;
    Occurrence {
        account_id: o.account_id,
        event: Arc::new(event),
        start: landing.start,
        end: landing.end,
    }
}

/// The nudge a key makes on the focused card, from GTK's grid keys: all
/// hold Shift; Up and Down step by the step, Left and Right move by
/// whole days; Alt changes the end and the primary modifier the start.
pub fn grid_key(key: &str, shift: bool, alt: bool, primary: bool) -> Option<drag::GridKey> {
    if !shift {
        return None;
    }
    let steps = match key {
        "up" => -1,
        "down" => 1,
        "left" if !alt && !primary => return Some(drag::GridKey::Days(-1)),
        "right" if !alt && !primary => return Some(drag::GridKey::Days(1)),
        _ => return None,
    };
    match (alt, primary) {
        (false, false) => Some(drag::GridKey::Move(steps)),
        (true, false) => Some(drag::GridKey::End(steps)),
        (false, true) => Some(drag::GridKey::Start(steps)),
        (true, true) => None,
    }
}

/// The span after one grid key press on `span`.
pub fn nudged_span(
    o: &Occurrence,
    action: drag::GridKey,
    span: (EpochMillis, EpochMillis),
) -> (EpochMillis, EpochMillis) {
    match action {
        drag::GridKey::Move(steps) => drag::nudge(span.0, span.1, steps),
        drag::GridKey::Start(steps) => drag::stretch_start(span.0, span.1, steps),
        drag::GridKey::End(steps) => drag::stretch(span.0, span.1, steps),
        drag::GridKey::Days(steps) => {
            let zone: Tz = o.event.zone.parse().unwrap_or(Tz::UTC);
            drag::nudge_days(span.0, span.1, steps, zone)
        }
    }
}

/// How far a touch scroll steps the range: one period either way for a
/// mostly horizontal gesture past [`SWIPE_MIN`], `None` otherwise.
/// Positive `dx` pushes the content right, which shows the period
/// before; negative shows the next.
pub fn swipe_step(dx: f32, dy: f32) -> Option<i32> {
    if dx.abs() >= SWIPE_MIN && dx.abs() > dy.abs() * 2.0 {
        Some(if dx > 0.0 { -1 } else { 1 })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use mailrs_domain::calendar::Event;

    fn local_occurrence(
        first: (i32, u32, u32),
        from: (u32, u32),
        to: (u32, u32),
        all_day: bool,
    ) -> Occurrence {
        let zone = chrono::Local;
        let at = |(d, h, m): (u32, u32, u32)| {
            zone.with_ymd_and_hms(first.0, first.1, d, h, m, 0)
                .single()
                .map(|t| t.timestamp_millis())
                .unwrap_or(0)
        };
        let start = match all_day {
            true => Utc
                .with_ymd_and_hms(first.0, first.1, from.0, 0, 0, 0)
                .single()
                .map(|t| t.timestamp_millis())
                .unwrap_or(0),
            false => at((from.0, from.1, 0)),
        };
        let end = match all_day {
            true => Utc
                .with_ymd_and_hms(first.0, first.1, to.0, 0, 0, 0)
                .single()
                .map(|t| t.timestamp_millis())
                .unwrap_or(0),
            false => at((to.0, to.1, 0)),
        };
        let event = Event {
            title: "Probe".to_string(),
            all_day,
            start,
            end,
            ..Event::default()
        };
        Occurrence {
            account_id: 1,
            event: Arc::new(event),
            start,
            end,
        }
    }

    #[test]
    fn a_grid_column_is_only_one_of_the_day_columns() {
        assert_eq!(column_at(10.0, 752.0, 7), None, "the gutter is no column");
        assert_eq!(column_at(752.0, 752.0, 7), None);
        assert_eq!(column_at(52.0, 752.0, 7), Some(0));
        assert_eq!(column_at(52.0 + 100.0 * 3.0, 752.0, 7), Some(3));
        assert_eq!(column_clamped(10.0, 752.0, 7), 0);
        assert_eq!(column_clamped(900.0, 752.0, 7), 6);
    }

    #[test]
    fn a_month_cell_skips_the_gap_between_cells() {
        let width = 7.0 * 100.0 + 6.0 * 4.0;
        assert_eq!(month_cell_at(20.0, 20.0, width, 108.0, 4.0, 6), Some(0));
        assert_eq!(month_cell_at(104.0 + 20.0, 20.0, width, 108.0, 4.0, 6), Some(1));
        // Inside the gap right of the first cell.
        assert_eq!(month_cell_at(101.0, 20.0, width, 108.0, 4.0, 6), None);
        assert_eq!(month_cell_at(20.0, 108.0 + 4.0 + 10.0, width, 108.0, 4.0, 6), Some(7));
        assert_eq!(month_cell_at(-1.0, 20.0, width, 108.0, 4.0, 6), None);
        assert_eq!(month_cell_at(20.0, 2000.0, width, 108.0, 4.0, 6), None);
    }

    #[test]
    fn an_all_day_span_counts_its_utc_dates() {
        let days: Vec<NaiveDate> = (26..=31)
            .map(|d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap())
            .chain((1..=3).map(|d| NaiveDate::from_ymd_opt(2027, 1, d).unwrap()))
            .collect();
        let o = local_occurrence((2026, 12, 1), (29, 1), (31, 1), true);
        assert_eq!(strip_columns(o.start, o.end, true, &days), Some((3, 5)));
    }

    #[test]
    fn a_whole_day_timed_entry_sits_in_the_strip() {
        let days: Vec<NaiveDate> = (14..=20)
            .map(|d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap())
            .collect();
        let o = local_occurrence((2026, 12, 1), (16, 0), (17, 0), false);
        assert!(in_strip(&o));
        assert_eq!(strip_columns(o.start, o.end, false, &days), Some((2, 3)));
        // An entry that starts at nine is a timed card, not a strip one.
        let morning = local_occurrence((2026, 12, 1), (16, 9), (16, 10), false);
        assert!(!in_strip(&morning));
        assert_eq!(strip_columns(morning.start, morning.end, false, &days), None);
    }

    #[test]
    fn strip_layout_stacks_overlapping_bars_in_lanes() {
        let days: Vec<NaiveDate> = (14..=20)
            .map(|d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap())
            .collect();
        let a = local_occurrence((2026, 12, 1), (15, 1), (17, 1), true);
        let b = local_occurrence((2026, 12, 1), (16, 1), (18, 1), true);
        let c = local_occurrence((2026, 12, 1), (18, 1), (19, 1), true);
        let (cards, more, rows) = strip_layout(&[a, b, c], &days);
        assert!(more.is_empty());
        assert_eq!(rows, 2);
        let lanes: Vec<(usize, usize)> = cards
            .iter()
            .map(|card| (card.occurrence, card.lane))
            .collect();
        assert_eq!(lanes, vec![(0, 0), (1, 1), (2, 0)]);
        assert_eq!((cards[0].start, cards[0].end), (1, 3));
        assert_eq!((cards[1].start, cards[1].end), (2, 4));
    }

    #[test]
    fn the_grid_keys_need_shift_and_choose_a_part() {
        assert_eq!(grid_key("up", true, false, false), Some(drag::GridKey::Move(-1)));
        assert_eq!(grid_key("down", true, true, false), Some(drag::GridKey::End(1)));
        assert_eq!(grid_key("up", true, false, true), Some(drag::GridKey::Start(-1)));
        assert_eq!(grid_key("right", true, false, false), Some(drag::GridKey::Days(1)));
        assert_eq!(grid_key("left", true, true, false), None);
        assert_eq!(grid_key("up", false, false, false), None);
        assert_eq!(grid_key("up", true, true, true), None);
    }

    #[test]
    fn a_nudge_keeps_the_length_or_stretches_one_end() {
        let o = local_occurrence((2026, 12, 1), (17, 9), (17, 10), false);
        let span = (o.start, o.end);
        let moved = nudged_span(&o, drag::GridKey::Move(1), span);
        assert_eq!(moved.1 - moved.0, span.1 - span.0);
        let stretched = nudged_span(&o, drag::GridKey::End(1), span);
        assert_eq!(stretched.0, span.0);
        assert_eq!(stretched.1, span.1 + 15 * 60_000);
        let started = nudged_span(&o, drag::GridKey::Start(-1), span);
        assert_eq!(started.1, span.1);
        assert_eq!(started.0, span.0 - 15 * 60_000);
    }

    #[test]
    fn a_swipe_steps_only_on_a_long_horizontal_gesture() {
        assert_eq!(swipe_step(-120.0, 10.0), Some(1));
        assert_eq!(swipe_step(120.0, 10.0), Some(-1));
        assert_eq!(swipe_step(-40.0, 0.0), None);
        assert_eq!(swipe_step(-120.0, 100.0), None);
    }

    #[test]
    fn a_preview_moves_the_occurrence_without_touching_its_title() {
        let o = local_occurrence((2026, 12, 1), (17, 9), (17, 10), false);
        let landing = drag::Landing {
            start: o.start + 60_000,
            end: o.end + 60_000,
            all_day: true,
        };
        let preview = preview_occurrence(&o, landing);
        assert_eq!((preview.start, preview.end), (landing.start, landing.end));
        assert!(preview.event.all_day);
        assert_eq!(preview.event.title, "Probe");
        // The original is untouched.
        assert!(!o.event.all_day);
        assert_eq!(o.start, landing.start - 60_000);
    }
}
