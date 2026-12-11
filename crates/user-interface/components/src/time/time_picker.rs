//! Pure-Rust GPUI TimePicker component adapted from `Augani/adabraka-ui` (MIT) and tailored for Kosh UI.

use chrono::Timelike;
use gpui::{
    App, Context, ElementId, EventEmitter, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, RenderOnce, SharedString, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};
use std::rc::Rc;

use crate::{
    ActiveTheme, Sizable, Size,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TimeFormat {
    Hour12,
    #[default]
    Hour24,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimePeriod {
    AM,
    PM,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeValue {
    pub hour: u8,
    pub minute: u8,
    pub second: Option<u8>,
    pub period: Option<TimePeriod>,
}

impl Default for TimeValue {
    fn default() -> Self {
        Self::new(12, 0).with_seconds(0)
    }
}

impl TimeValue {
    pub fn new(hour: u8, minute: u8) -> Self {
        Self {
            hour: hour.min(23),
            minute: minute.min(59),
            second: None,
            period: None,
        }
    }

    pub fn with_seconds(mut self, second: u8) -> Self {
        self.second = Some(second.min(59));
        self
    }

    pub fn with_period(mut self, period: TimePeriod) -> Self {
        self.period = Some(period);
        self
    }

    pub fn now(include_seconds: bool) -> Self {
        let now = chrono::Local::now().time();
        let mut t = Self::new(now.hour() as u8, now.minute() as u8);
        if include_seconds {
            t = t.with_seconds(now.second() as u8);
        }
        t
    }

    /// Parses common SQL time strings like `14:30`, `14:30:59`, `2026-03-01 14:30:59`, or `2026-03-01T14:30:59Z`.
    pub fn parse_loose(raw: &str) -> Self {
        let trimmed = raw.trim();
        let time_part = if let Some((_, rhs)) = trimmed.split_once(['T', ' ']) {
            rhs.trim()
        } else {
            trimmed
        };
        let core = time_part
            .split(['Z', '+', '.'])
            .next()
            .unwrap_or(time_part)
            .trim();
        let mut parts = core.split(':');
        let h = parts
            .next()
            .and_then(|s| s.parse::<u8>().ok())
            .map(|v| v.min(23))
            .unwrap_or(12);
        let m = parts
            .next()
            .and_then(|s| s.parse::<u8>().ok())
            .map(|v| v.min(59))
            .unwrap_or(0);
        let s = parts
            .next()
            .and_then(|s| s.parse::<u8>().ok())
            .map(|v| v.min(59))
            .unwrap_or(0);
        Self::new(h, m).with_seconds(s)
    }

    pub fn to_24h(&self) -> (u8, u8, Option<u8>) {
        let hour = match self.period {
            Some(TimePeriod::AM) => {
                if self.hour == 12 {
                    0
                } else {
                    self.hour
                }
            }
            Some(TimePeriod::PM) => {
                if self.hour == 12 {
                    12
                } else {
                    (self.hour + 12).min(23)
                }
            }
            None => self.hour,
        };
        (hour, self.minute, self.second)
    }

    pub fn from_24h(hour: u8, minute: u8, second: Option<u8>, format: TimeFormat) -> Self {
        match format {
            TimeFormat::Hour24 => Self {
                hour: hour.min(23),
                minute: minute.min(59),
                second,
                period: None,
            },
            TimeFormat::Hour12 => {
                let (h12, period) = if hour == 0 {
                    (12, TimePeriod::AM)
                } else if hour < 12 {
                    (hour, TimePeriod::AM)
                } else if hour == 12 {
                    (12, TimePeriod::PM)
                } else {
                    (hour - 12, TimePeriod::PM)
                };
                Self {
                    hour: h12,
                    minute: minute.min(59),
                    second,
                    period: Some(period),
                }
            }
        }
    }

    pub fn format_string(&self, format: TimeFormat) -> String {
        let base = if let Some(sec) = self.second {
            format!("{:02}:{:02}:{:02}", self.hour, self.minute, sec)
        } else {
            format!("{:02}:{:02}", self.hour, self.minute)
        };
        match (format, self.period) {
            (TimeFormat::Hour12, Some(TimePeriod::AM)) => format!("{base} AM"),
            (TimeFormat::Hour12, Some(TimePeriod::PM)) => format!("{base} PM"),
            _ => base,
        }
    }

    pub fn format_24h_hms(&self) -> String {
        let (h, m, s) = self.to_24h();
        format!("{h:02}:{m:02}:{:02}", s.unwrap_or(0))
    }
}

pub enum TimePickerEvent {
    Change(TimeValue),
}

pub struct TimePickerState {
    value: TimeValue,
    format: TimeFormat,
    show_seconds: bool,
    focus_handle: FocusHandle,
}

impl EventEmitter<TimePickerEvent> for TimePickerState {}

impl Focusable for TimePickerState {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TimePickerState {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            value: TimeValue::default(),
            format: TimeFormat::Hour24,
            show_seconds: true,
            focus_handle: cx.focus_handle(),
        }
    }

    pub fn value(&self) -> TimeValue {
        self.value
    }

    pub fn set_value(&mut self, value: TimeValue, cx: &mut Context<Self>) {
        self.value = value;
        cx.notify();
    }

    pub fn show_seconds(mut self, show: bool) -> Self {
        self.show_seconds = show;
        self
    }

    pub fn format(mut self, format: TimeFormat) -> Self {
        self.format = format;
        self
    }

    pub fn set_now(&mut self, cx: &mut Context<Self>) {
        let (h, m, s) = TimeValue::now(true).to_24h();
        self.value = TimeValue::from_24h(h, m, s, self.format);
        cx.emit(TimePickerEvent::Change(self.value));
        cx.notify();
    }

    pub fn step_hour(&mut self, delta: i8, cx: &mut Context<Self>) {
        let (min, max) = match self.format {
            TimeFormat::Hour12 => (1i16, 12i16),
            TimeFormat::Hour24 => (0i16, 23i16),
        };
        let span = max - min + 1;
        let next = ((self.value.hour as i16 - min + delta as i16).rem_euclid(span)) + min;
        self.value.hour = next as u8;
        cx.emit(TimePickerEvent::Change(self.value));
        cx.notify();
    }

    pub fn step_minute(&mut self, delta: i8, cx: &mut Context<Self>) {
        let next = (self.value.minute as i16 + delta as i16).rem_euclid(60) as u8;
        self.value.minute = next;
        cx.emit(TimePickerEvent::Change(self.value));
        cx.notify();
    }

    pub fn step_second(&mut self, delta: i8, cx: &mut Context<Self>) {
        let cur = self.value.second.unwrap_or(0) as i16;
        let next = (cur + delta as i16).rem_euclid(60) as u8;
        self.value.second = Some(next);
        cx.emit(TimePickerEvent::Change(self.value));
        cx.notify();
    }

    pub fn toggle_format(&mut self, cx: &mut Context<Self>) {
        let (h24, m, s) = self.value.to_24h();
        self.format = match self.format {
            TimeFormat::Hour24 => TimeFormat::Hour12,
            TimeFormat::Hour12 => TimeFormat::Hour24,
        };
        self.value = TimeValue::from_24h(h24, m, s, self.format);
        cx.emit(TimePickerEvent::Change(self.value));
        cx.notify();
    }

    pub fn toggle_period(&mut self, period: TimePeriod, cx: &mut Context<Self>) {
        self.value.period = Some(period);
        cx.emit(TimePickerEvent::Change(self.value));
        cx.notify();
    }
}

/// Compact inline time stepper view suited for DataGrid cell popovers and datetime inspectors.
#[derive(IntoElement)]
pub struct TimePickerPanel {
    id: ElementId,
    state: gpui::Entity<TimePickerState>,
    on_change: Option<Rc<dyn Fn(TimeValue, &mut Window, &mut App)>>,
}

impl TimePickerPanel {
    pub fn new(id: impl Into<ElementId>, state: gpui::Entity<TimePickerState>) -> Self {
        Self {
            id: id.into(),
            state,
            on_change: None,
        }
    }

    pub fn on_change(mut self, f: impl Fn(TimeValue, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(f));
        self
    }

    fn spinner_col(
        id_prefix: String,
        label: &'static str,
        value: u8,
        state: gpui::Entity<TimePickerState>,
        field: &'static str,
        on_change: Option<Rc<dyn Fn(TimeValue, &mut Window, &mut App)>>,
        cx: &App,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let st_up = state.clone();
        let st_down = state;
        let cb_up = on_change.clone();
        let cb_down = on_change;

        v_flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(label),
            )
            .child(
                Button::new(SharedString::from(format!("{id_prefix}-up")))
                    .ghost()
                    .with_size(Size::XSmall)
                    .label("▲")
                    .on_click(move |_, window, cx| {
                        let val = st_up.update(cx, |s, cx| {
                            match field {
                                "hour" => s.step_hour(1, cx),
                                "minute" => s.step_minute(1, cx),
                                _ => s.step_second(1, cx),
                            }
                            s.value()
                        });
                        if let Some(cb) = &cb_up {
                            cb(val, window, cx);
                        }
                    }),
            )
            .child(
                div()
                    .w(px(36.0))
                    .h(px(30.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius)
                    .bg(theme.secondary)
                    .border_1()
                    .border_color(theme.border)
                    .font_family(theme.mono_font_family.clone())
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(format!("{value:02}")),
            )
            .child(
                Button::new(SharedString::from(format!("{id_prefix}-down")))
                    .ghost()
                    .with_size(Size::XSmall)
                    .label("▼")
                    .on_click(move |_, window, cx| {
                        let val = st_down.update(cx, |s, cx| {
                            match field {
                                "hour" => s.step_hour(-1, cx),
                                "minute" => s.step_minute(-1, cx),
                                _ => s.step_second(-1, cx),
                            }
                            s.value()
                        });
                        if let Some(cb) = &cb_down {
                            cb(val, window, cx);
                        }
                    }),
            )
    }
}

impl RenderOnce for TimePickerPanel {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let snap = self.state.read(cx);
        let value = snap.value;
        let format = snap.format;
        let show_seconds = snap.show_seconds;
        let prefix = format!("{:?}", self.id);
        let state_now = self.state.clone();
        let cb_now = self.on_change.clone();
        let state_fmt = self.state.clone();
        let cb_fmt = self.on_change.clone();

        v_flex()
            .id(self.id)
            .gap_2()
            .p_2()
            .rounded(theme.radius)
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child("TIME"),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new(SharedString::from(format!("{prefix}-fmt")))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .label(if format == TimeFormat::Hour24 {
                                        "24h"
                                    } else {
                                        "12h"
                                    })
                                    .on_click(move |_, window, cx| {
                                        let val = state_fmt.update(cx, |s, cx| {
                                            s.toggle_format(cx);
                                            s.value()
                                        });
                                        if let Some(cb) = &cb_fmt {
                                            cb(val, window, cx);
                                        }
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("{prefix}-now")))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .label("Now")
                                    .on_click(move |_, window, cx| {
                                        let val = state_now.update(cx, |s, cx| {
                                            s.set_now(cx);
                                            s.value()
                                        });
                                        if let Some(cb) = &cb_now {
                                            cb(val, window, cx);
                                        }
                                    }),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .child(Self::spinner_col(
                        format!("{prefix}-h"),
                        "HH",
                        value.hour,
                        self.state.clone(),
                        "hour",
                        self.on_change.clone(),
                        cx,
                    ))
                    .child(div().pt_3().text_sm().child(":"))
                    .child(Self::spinner_col(
                        format!("{prefix}-m"),
                        "MM",
                        value.minute,
                        self.state.clone(),
                        "minute",
                        self.on_change.clone(),
                        cx,
                    ))
                    .when(show_seconds, |h| {
                        h.child(div().pt_3().text_sm().child(":")).child(
                            Self::spinner_col(
                                format!("{prefix}-s"),
                                "SS",
                                value.second.unwrap_or(0),
                                self.state.clone(),
                                "second",
                                self.on_change.clone(),
                                cx,
                            ),
                        )
                    })
                    .when(format == TimeFormat::Hour12, |h| {
                        let is_am = value.period == Some(TimePeriod::AM);
                        let st_am = self.state.clone();
                        let st_pm = self.state.clone();
                        let cb_am = self.on_change.clone();
                        let cb_pm = self.on_change.clone();
                        h.child(
                            v_flex()
                                .pt_3()
                                .gap_1()
                                .child(
                                    Button::new(SharedString::from(format!("{prefix}-am")))
                                        .with_size(Size::XSmall)
                                        .when(is_am, |b| b.primary())
                                        .when(!is_am, |b| b.ghost())
                                        .label("AM")
                                        .on_click(move |_, window, cx| {
                                            let val = st_am.update(cx, |s, cx| {
                                                s.toggle_period(TimePeriod::AM, cx);
                                                s.value()
                                            });
                                            if let Some(cb) = &cb_am {
                                                cb(val, window, cx);
                                            }
                                        }),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("{prefix}-pm")))
                                        .with_size(Size::XSmall)
                                        .when(!is_am, |b| b.primary())
                                        .when(is_am, |b| b.ghost())
                                        .label("PM")
                                        .on_click(move |_, window, cx| {
                                            let val = st_pm.update(cx, |s, cx| {
                                                s.toggle_period(TimePeriod::PM, cx);
                                                s.value()
                                            });
                                            if let Some(cb) = &cb_pm {
                                                cb(val, window, cx);
                                            }
                                        }),
                                ),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format_sql_times() {
        let t = TimeValue::parse_loose("2026-12-05 18:07:45");
        assert_eq!(t.format_24h_hms(), "18:07:45");
        let h12 = TimeValue::from_24h(18, 7, Some(45), TimeFormat::Hour12);
        assert_eq!(h12.format_string(TimeFormat::Hour12), "06:07:45 PM");
        assert_eq!(h12.to_24h(), (18, 7, Some(45)));
    }
}
