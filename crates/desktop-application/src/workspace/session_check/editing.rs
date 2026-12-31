// Exercise the same event path used by the main workbench and native panels.
// Leave the user's clipboard untouched.
use gpui::{
    AppContext, AsyncWindowContext, Context, Entity, Focusable, IntoElement, Keystroke, Modifiers,
    MouseButton, MouseDownEvent, MouseUpEvent, ParentElement, PlatformInput, Render, Styled,
    StyledText, Window, WindowOptions, div, point, px,
};
use std::time::Duration;
use ui_components::input::{Input, InputState};

struct Fixture(Entity<InputState>);

const LABEL: &str = "Résumé e\u{301}\n  FROM sales";

impl Render for Fixture {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().child(StyledText::new(LABEL)))
            .child(Input::new(&self.0).h(px(150.)))
    }
}

pub(super) async fn verify(cx: &mut AsyncWindowContext) {
    let (handle, editor) = cx
        .update(|_, cx| {
            let mut input = None;
            let handle = cx
                .open_window(WindowOptions::default(), |window, cx| {
                    window.enable_label_selection();
                    let editor = cx.new(|cx| {
                        InputState::new(window, cx)
                            .code_editor("sql")
                            .soft_wrap(false)
                    });
                    editor.focus_handle(cx).focus(window);
                    input = Some(editor.clone());
                    let view = cx.new(|_| Fixture(editor));
                    cx.new(|cx| ui_components::Root::new(view, window, cx))
                })
                .unwrap();
            (gpui::AnyWindowHandle::from(handle), input.unwrap())
        })
        .unwrap();
    cx.background_executor()
        .timer(Duration::from_millis(260))
        .await;
    handle
        .update(cx, |_, window, cx| {
            assert!(window.select_next_label(false));
            assert_eq!(window.selected_label_text(), Some(LABEL));
            assert!(window.select_next_label(true));
            let position = point(px(4.), px(8.));
            let modifiers = Modifiers::alt();
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers,
                    click_count: 1,
                }),
                cx,
            );
            assert_eq!(window.selected_label_text(), Some(LABEL));
            let key = |key: &str, window: &mut Window, cx: &mut gpui::App| {
                assert!(
                    window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx),
                    "Unhandled {key}"
                );
            };
            for _ in 0.."\n  FROM sales".len() + 1 {
                key("shift-left", window, cx);
            }
            assert_eq!(window.selected_label_text(), Some("Résumé "));
            key("escape", window, cx);
            assert!(window.selected_label_text().is_none());
            for key_name in ["(", "[", "backspace", ")", "left", "enter"] {
                key(key_name, window, cx);
            }
            assert_eq!(editor.read(cx).value().as_str(), "(\n  \n)");
            assert_eq!(editor.read(cx).cursor(), 4);
            key(
                if cfg!(target_os = "macos") {
                    "cmd-z"
                } else {
                    "ctrl-z"
                },
                window,
                cx,
            );
            assert_eq!(editor.read(cx).value().as_str(), "()");
            editor.update(cx, |ed, cx| ed.insert("('literal')", window, cx));
            assert_eq!(editor.read(cx).value().as_str(), "(('literal'))");
            window.remove_window();
        })
        .unwrap();
    println!("Label selection, editor pairing, indentation and undo verified.");
}
