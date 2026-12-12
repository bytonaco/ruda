//! A one-line text field: typing, backspace and paste at the end. Enough
//! for a name and a pasted Invite.

use crate::theme;
use gpui::{
    App, Context, FocusHandle, Focusable, KeyDownEvent, SharedString, Window, div, prelude::*, px,
};

pub struct TextField {
    text: String,
    placeholder: Placeholder,
    focus: FocusHandle,
}

/// Hint text shown while the field is empty.
enum Placeholder {
    Fixed(SharedString),
    /// Looked up at each render, so a language change shows at once.
    Localized(fn() -> String),
}

impl TextField {
    pub fn new(text: String, placeholder: SharedString, cx: &mut Context<Self>) -> Self {
        TextField {
            text,
            placeholder: Placeholder::Fixed(placeholder),
            focus: cx.focus_handle(),
        }
    }

    /// A field whose placeholder is looked up on every render.
    pub fn localized(text: String, placeholder: fn() -> String, cx: &mut Context<Self>) -> Self {
        TextField {
            text,
            placeholder: Placeholder::Localized(placeholder),
            focus: cx.focus_handle(),
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.text = text;
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if k.modifiers.secondary(cx) {
            if k.key == "v"
                && let Some(text) = cx.read_from_clipboard().and_then(|c| c.text())
            {
                self.text.push_str(text.trim());
            } else if k.key == "a" || k.key == "backspace" {
                self.text.clear();
            } else {
                return;
            }
        } else if k.key == "backspace" {
            self.text.pop();
        } else if let Some(ch) = &k.key_char
            && !ch.chars().any(char::is_control)
        {
            self.text.push_str(ch);
        } else {
            return;
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let empty = self.text.is_empty();
        let shown: SharedString = if empty {
            match &self.placeholder {
                Placeholder::Fixed(text) => text.clone(),
                Placeholder::Localized(text) => text().into(),
            }
        } else {
            self.text.clone().into()
        };
        div()
            .id("text-field")
            .track_focus(&self.focus)
            .tab_stop(true)
            .on_key_down(cx.listener(Self::on_key))
            .on_click(cx.listener(|this, _, window, cx| this.focus.focus(window, cx)))
            .flex()
            .items_center()
            .h(px(28.))
            .px_2()
            .w_full()
            .overflow_hidden()
            .bg(theme::surface())
            .border_1()
            .border_color(if focused {
                theme::accent()
            } else {
                theme::border()
            })
            .rounded_sm()
            .text_size(theme::text_size())
            .text_color(if empty {
                theme::placeholder()
            } else {
                theme::text().into()
            })
            .child(div().whitespace_nowrap().child(shown))
            .when(focused, |d| {
                d.child(div().w(px(1.)).h(px(15.)).bg(theme::accent()))
            })
    }
}
