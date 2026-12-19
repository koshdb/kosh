use std::time::Duration;

use gpui::{px, App, Context, Global, Pixels, Task, Timer};

const INTERVAL: Duration = Duration::from_millis(500);
pub(super) const CURSOR_WIDTH: Pixels = px(1.5);

struct CursorBlink(bool);
impl Global for CursorBlink {}

/// New and refocused inputs share the workbench preference.
pub fn set_cursor_blink(enabled: bool, cx: &mut App) {
    cx.set_global(CursorBlink(enabled));
}

fn blink_enabled(cx: &App) -> bool {
    cx.try_global::<CursorBlink>().is_some_and(|pref| pref.0)
}

/// A steady caret needs no background work. Dropping the task cancels a
/// pending tick, including when a different tab takes keyboard focus.
pub(crate) struct BlinkCursor {
    visible: bool,
    task: Option<Task<()>>,
}

impl BlinkCursor {
    pub fn new() -> Self {
        Self {
            visible: true,
            task: None,
        }
    }

    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.stop(cx);
        if !blink_enabled(cx) {
            return;
        }
        self.task = Some(cx.spawn(async move |this, cx| {
            loop {
                Timer::after(INTERVAL).await;
                let keep_blinking = this.update(cx, |cursor, cx| {
                    let enabled = blink_enabled(cx);
                    let visible = !enabled || !cursor.visible;
                    if visible != cursor.visible {
                        cursor.visible = visible;
                        cx.notify();
                    }
                    enabled
                });
                if !matches!(keep_blinking, Ok(true)) {
                    break;
                }
            }
        }));
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.task = None;
        if !self.visible {
            self.visible = true;
            cx.notify();
        }
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    /// Keep the caret visible while typing. Programmatic edits in other
    /// inputs must not start a second timer.
    pub fn pause(&mut self, cx: &mut Context<Self>) {
        if self.task.is_some() {
            self.start(cx);
        }
    }
}
