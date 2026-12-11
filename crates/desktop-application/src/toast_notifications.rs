use gpui::{App, SharedString, Window};
use ui_components::{
    WindowExt as _,
    button::{Button, ButtonVariants as _},
    notification::{Notification, NotificationType},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

impl ToastLevel {
    fn to_ui_type(self) -> NotificationType {
        match self {
            Self::Info => NotificationType::Info,
            Self::Success => NotificationType::Success,
            Self::Warning => NotificationType::Warning,
            Self::Error => NotificationType::Error,
        }
    }
}

pub fn push_simple_toast(
    id: impl Into<SharedString>,
    level: ToastLevel,
    title: impl Into<SharedString>,
    message: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) {
    let key = id.into();
    let msg: SharedString = message.into();
    let msg_for_copy = msg.to_string();
    let mut note = Notification::new()
        .id1::<NotificationMarker>(key)
        .with_type(level.to_ui_type())
        .title(title)
        .message(msg)
        .autohide(level != ToastLevel::Error);

    if level == ToastLevel::Error {
        note = note.action(move |_view, _window, _cx| {
            let text_to_copy = msg_for_copy.clone();
            Button::new("toast-copy-err")
                .label("Copy Error")
                .ghost()
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text_to_copy.clone()));
                })
        });
    }

    window.push_notification(note, cx);
}

pub struct ActionToast<'a> {
    pub id: &'a str,
    pub level: ToastLevel,
    pub title: &'a str,
    pub message: String,
    pub action_label: &'a str,
}

pub fn push_action_toast<F>(
    toast: ActionToast<'_>,
    on_action: F,
    window: &mut Window,
    cx: &mut App,
) where
    F: Fn(&mut Window, &mut App) + Clone + 'static,
{
    let key: SharedString = toast.id.to_string().into();
    let label: SharedString = toast.action_label.to_string().into();
    let title: SharedString = toast.title.to_string().into();
    let message: SharedString = toast.message.into();
    let note = Notification::new()
        .id1::<NotificationMarker>(key)
        .with_type(toast.level.to_ui_type())
        .title(title)
        .message(message)
        .autohide(false)
        .action(move |_view, _window, cx| {
            let cb = on_action.clone();
            let view_ent = cx.entity().clone();
            Button::new("toast-nav-action")
                .label(label.clone())
                .primary()
                .on_click(move |_, window, cx| {
                    cb(window, cx);
                    view_ent.update(cx, |n, cx| n.dismiss(window, cx));
                })
        });

    window.push_notification(note, cx);
}

struct NotificationMarker;
