//! Picking when a message goes out: Gmail's suggestions, or a day of a calendar and a time.

use chrono::{Datelike, Days, Months, NaiveDate, NaiveDateTime, NaiveTime, Weekday};
use gpui::{Context, Entity, EventEmitter, Focusable, KeyDownEvent, Window};
use theme::ActiveTheme;
use ui::prelude::*;
use ui::{
    Button, ButtonStyle, Color, IconButton, IconName, Label, LabelSize, TextInput, TextInputEvent,
};

use crate::dates;
use crate::locale::{ActiveLanguage, Key, Language};

/// The times Gmail suggests: tomorrow morning and afternoon, and Monday morning.
pub fn suggestions(now: NaiveDateTime) -> Vec<(Key, NaiveDateTime)> {
    let at = |date: NaiveDate, hour: u32| date.and_hms_opt(hour, 0, 0);
    let Some(tomorrow) = now.date().checked_add_days(Days::new(1)) else {
        return Vec::new();
    };
    let to_monday = 7 - u64::from(now.weekday().num_days_from_monday());
    let monday = now.date().checked_add_days(Days::new(to_monday));
    [
        (Key::ScheduleTomorrowMorning, at(tomorrow, 8)),
        (Key::ScheduleTomorrowAfternoon, at(tomorrow, 13)),
        (
            Key::ScheduleMondayMorning,
            monday
                .filter(|day| *day != tomorrow)
                .and_then(|day| at(day, 8)),
        ),
    ]
    .into_iter()
    .filter_map(|(key, time)| Some((key, time?)))
    .collect()
}

/// The weeks of a month as a calendar shows them, the days of other months left out.
pub fn month_weeks(month: NaiveDate, first: Weekday) -> Vec<[Option<NaiveDate>; 7]> {
    let Some(start) = month.with_day(1) else {
        return Vec::new();
    };
    let mut weeks = Vec::new();
    let mut week = [None; 7];
    for day in start
        .iter_days()
        .take_while(|day| day.month() == start.month())
    {
        let column = day.weekday().days_since(first) as usize;
        week[column] = Some(day);
        if column == 6 {
            weeks.push(std::mem::take(&mut week));
        }
    }
    if week.iter().any(Option::is_some) {
        weeks.push(week);
    }
    weeks
}

/// A time as people type it: "8", "8:30", "14h05", "2:30 pm".
pub fn parse_time(text: &str) -> Option<NaiveTime> {
    let text = text.trim().to_lowercase();
    let (clock, afternoon) = if let Some(rest) = text.strip_suffix("pm") {
        (rest, Some(true))
    } else if let Some(rest) = text.strip_suffix("am") {
        (rest, Some(false))
    } else {
        (text.as_str(), None)
    };
    let mut parts = clock.trim().splitn(2, [':', 'h', '.']);
    let hour: u32 = parts.next()?.trim().parse().ok()?;
    let minute = match parts.next().map(str::trim) {
        None | Some("") => 0,
        Some(minute) => minute.parse().ok()?,
    };
    let hour = match afternoon {
        Some(_) if !(1..=12).contains(&hour) => return None,
        Some(true) => hour % 12 + 12,
        Some(false) => hour % 12,
        None => hour,
    };
    NaiveTime::from_hms_opt(hour, minute, 0)
}

/// What the picker decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleEvent {
    /// Unix seconds.
    Picked(i64),
    Cancelled,
}

/// A month to pick a day of, and a time field.
pub struct SchedulePicker {
    /// Any day of the month shown.
    month: NaiveDate,
    day: NaiveDate,
    time: Entity<TextInput>,
    invalid: bool,
}

impl EventEmitter<ScheduleEvent> for SchedulePicker {}

impl SchedulePicker {
    /// Starts on tomorrow morning.
    pub fn new(now: NaiveDateTime, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let day = now.date() + Days::new(1);
        let time = cx.new(|cx| TextInput::new("08:00", cx));
        time.update(cx, |time, cx| time.set_content("08:00", cx));
        cx.subscribe(&time, |this, _, _: &TextInputEvent, cx| {
            this.invalid = false;
            cx.notify();
        })
        .detach();
        window.focus(&time.focus_handle(cx));
        Self {
            month: day,
            day,
            time,
            invalid: false,
        }
    }

    fn turn_month(&mut self, forward: bool, cx: &mut Context<Self>) {
        let one = Months::new(1);
        let turned = if forward {
            self.month.checked_add_months(one)
        } else {
            self.month.checked_sub_months(one)
        };
        self.month = turned.unwrap_or(self.month);
        cx.notify();
    }

    /// The moment picked, if it is a time and still to come.
    fn picked(&self, now: i64, cx: &Context<Self>) -> Option<i64> {
        let time = parse_time(&self.time.read(cx).content())?;
        dates::unix_of(self.day.and_time(time)).filter(|at| *at > now)
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        match self.picked(dates::now_unix(), cx) {
            Some(at) => cx.emit(ScheduleEvent::Picked(at)),
            None => {
                self.invalid = true;
                cx.notify();
            }
        }
    }

    fn render_day(
        &self,
        day: Option<NaiveDate>,
        today: NaiveDate,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = cx.theme().colors();
        let cell = div()
            .w(px(30.0))
            .h(px(26.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md();
        let Some(day) = day else {
            return cell.into_any_element();
        };
        let (picked, past) = (day == self.day, day < today);
        let color = match (picked, past) {
            (true, _) => Color::OnAccent,
            (_, true) => Color::Disabled,
            _ => Color::Default,
        };
        let hover = colors.element_hover;
        cell.id(("schedule-day", day.num_days_from_ce() as usize))
            .when(picked, |el| el.bg(colors.accent))
            .when(day == today && !picked, |el| {
                el.border_1().border_color(colors.border)
            })
            .when(!past, |el| {
                el.cursor_pointer()
                    .when(!picked, |el| el.hover(move |el| el.bg(hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.day = day;
                        this.invalid = false;
                        cx.notify();
                    }))
            })
            .child(
                Label::new(day.day().to_string())
                    .size(LabelSize::Small)
                    .color(color),
            )
            .into_any_element()
    }
}

impl Render for SchedulePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language: Language = cx.language();
        let colors = cx.theme().colors();
        let (surface, border, background) = (
            colors.elevated_surface_background,
            colors.border,
            colors.background,
        );
        let today = dates::now_local().date();
        let first = dates::first_weekday(language);
        let header = h_flex().children(dates::weekday_initials(language).into_iter().map(
            |initial| {
                div().w(px(30.0)).flex().justify_center().child(
                    Label::new(initial)
                        .size(LabelSize::XSmall)
                        .color(Color::Muted),
                )
            },
        ));
        let weeks: Vec<_> = month_weeks(self.month, first)
            .into_iter()
            .map(|week| {
                h_flex()
                    .children(week.map(|day| self.render_day(day, today, cx).into_any_element()))
            })
            .collect();
        v_flex()
            .id("schedule-picker")
            .occlude()
            .p_3()
            .gap_2()
            .bg(surface)
            .border_1()
            .border_color(border)
            .rounded_md()
            .shadow_lg()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "enter" => this.confirm(cx),
                    "escape" => cx.emit(ScheduleEvent::Cancelled),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        Label::new(dates::month_title(self.month, language))
                            .size(LabelSize::Small)
                            .semibold(),
                    )
                    .child(
                        h_flex()
                            .child(
                                IconButton::new("schedule-previous", IconName::ChevronUp)
                                    .color(Color::Muted)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.turn_month(false, cx)),
                                    ),
                            )
                            .child(
                                IconButton::new("schedule-next", IconName::ChevronDown)
                                    .color(Color::Muted)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.turn_month(true, cx)),
                                    ),
                            ),
                    ),
            )
            .child(header)
            .child(v_flex().children(weeks))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Label::new(Key::ScheduleTime.tr(language))
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .child(
                        div()
                            .flex_1()
                            .px_2()
                            .py_1()
                            .bg(background)
                            .border_1()
                            .border_color(border)
                            .rounded_md()
                            .child(self.time.clone()),
                    ),
            )
            .when(self.invalid, |el| {
                el.child(
                    Label::new(Key::ScheduleInvalid.tr(language))
                        .size(LabelSize::XSmall)
                        .color(Color::Error),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("schedule-cancel", Key::AccountCancel.tr(language))
                            .style(ButtonStyle::Ghost)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ScheduleEvent::Cancelled))),
                    )
                    .child(
                        Button::new("schedule-confirm", Key::ComposeSchedule.tr(language))
                            .style(ButtonStyle::Filled)
                            .on_click(cx.listener(|this, _, _, cx| this.confirm(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locale;

    fn day(month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, month, day).unwrap()
    }

    #[test]
    fn suggestions_follow_gmail() {
        // A Wednesday.
        let at = |date: NaiveDate, hour| date.and_hms_opt(hour, 0, 0).unwrap();
        assert_eq!(
            suggestions(at(day(12, 2), 15)),
            [
                (Key::ScheduleTomorrowMorning, at(day(12, 3), 8)),
                (Key::ScheduleTomorrowAfternoon, at(day(12, 3), 13)),
                (Key::ScheduleMondayMorning, at(day(12, 7), 8)),
            ]
        );
        // On a Sunday, Monday is tomorrow.
        assert_eq!(suggestions(at(day(12, 6), 9)).len(), 2);
        assert_eq!(suggestions(at(day(12, 7), 9))[2].1, at(day(12, 14), 8));
    }

    #[test]
    fn a_month_lays_out_in_weeks_from_the_first_day_of_the_language() {
        let sunday = month_weeks(day(12, 15), Weekday::Sun);
        assert_eq!(sunday[0][2], Some(day(12, 1)));
        assert_eq!(sunday[0][..2], [None, None]);
        assert_eq!(sunday.len(), 5);
        let monday = month_weeks(day(2, 1), Weekday::Mon);
        assert_eq!(monday[0][6], Some(day(2, 1)));
        assert_eq!(monday.iter().flatten().flatten().count(), 28);
    }

    #[test]
    fn times_are_read_as_people_type_them() {
        let time = |hour, minute| NaiveTime::from_hms_opt(hour, minute, 0);
        for (text, expected) in [
            ("8", time(8, 0)),
            (" 08:30 ", time(8, 30)),
            ("14h05", time(14, 5)),
            ("14h", time(14, 0)),
            ("2:30 pm", time(14, 30)),
            ("12am", time(0, 0)),
            ("12 PM", time(12, 0)),
            ("25:00", None),
            ("13pm", None),
            ("8:61", None),
            ("", None),
            ("noon", None),
        ] {
            assert_eq!(parse_time(text), expected, "{text}");
        }
    }

    #[gpui::test]
    fn the_picker_only_takes_a_moment_still_to_come(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            theme::init(theme::Appearance::Dark, cx);
            locale::init(Language::default(), cx);
            ui::bind_keys(cx);
        });
        let now = dates::now_local();
        let (picker, cx) = cx.add_window_view(|window, cx| SchedulePicker::new(now, window, cx));
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = events.clone();
        cx.update(|_, cx| {
            cx.subscribe(&picker, move |_, event: &ScheduleEvent, _| {
                seen.borrow_mut().push(*event)
            })
            .detach();
        });
        picker.update(cx, |picker, cx| {
            picker.time.update(cx, |time, cx| time.set_content("x", cx));
            picker.confirm(cx);
            assert!(picker.invalid);
            picker
                .time
                .update(cx, |time, cx| time.set_content("9:15", cx));
            assert_eq!(picker.picked(i64::MAX, cx), None, "past");
            picker.confirm(cx);
            let month = picker.month.month();
            picker.turn_month(true, cx);
            assert_ne!(picker.month.month(), month);
            picker.turn_month(false, cx);
            assert_eq!(picker.month.month(), month);
        });
        cx.run_until_parked();
        let expected = (now.date() + Days::new(1)).and_hms_opt(9, 15, 0).unwrap();
        assert_eq!(
            events.borrow()[..],
            [ScheduleEvent::Picked(dates::unix_of(expected).unwrap())]
        );
        cx.simulate_keystrokes("escape");
        assert_eq!(events.borrow().last(), Some(&ScheduleEvent::Cancelled));
    }
}
