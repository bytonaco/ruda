//! A one-line text field on gpui-component's `Input`: editing, selection,
//! clipboard and IME come from the component.
//!
//! The component's state needs a `Window`, which callers building a field
//! (in `RudaApp::new`, say) do not hold, so it is created on first render.
//! Until then the text lives here.

use crate::theme;
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, SharedString, Window, div, prelude::*, px,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputState};

pub struct TextField {
    /// Text waiting to go into the input at the next render.
    pending: Option<String>,
    placeholder: Placeholder,
    /// The placeholder last given to the input.
    shown_placeholder: Option<SharedString>,
    input: Option<Entity<InputState>>,
    /// Smaller text, as in Settings.
    compact: bool,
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
        Self::build(text, Placeholder::Fixed(placeholder), cx)
    }

    /// A field whose placeholder is looked up on every render.
    pub fn localized(text: String, placeholder: fn() -> String, cx: &mut Context<Self>) -> Self {
        Self::build(text, Placeholder::Localized(placeholder), cx)
    }

    fn build(text: String, placeholder: Placeholder, cx: &mut Context<Self>) -> Self {
        TextField {
            pending: Some(text),
            placeholder,
            shown_placeholder: None,
            input: None,
            compact: false,
            focus: cx.focus_handle(),
        }
    }

    pub fn set_compact(&mut self, compact: bool) {
        self.compact = compact;
    }

    pub fn text(&self, cx: &App) -> String {
        match (&self.pending, &self.input) {
            (Some(text), _) => text.clone(),
            (None, Some(input)) => input.read(cx).value().to_string(),
            (None, None) => String::new(),
        }
    }

    pub fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.pending = Some(text);
        cx.notify();
    }

    fn placeholder_text(&self) -> SharedString {
        match &self.placeholder {
            Placeholder::Fixed(text) => text.clone(),
            Placeholder::Localized(text) => text().into(),
        }
    }
}

impl Focusable for TextField {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.input {
            Some(input) => input.read(cx).focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = match &self.input {
            Some(input) => input.clone(),
            None => {
                let input = cx.new(|cx| InputState::new(window, cx));
                self.input = Some(input.clone());
                input
            }
        };
        let placeholder = self.placeholder_text();
        if self.shown_placeholder.as_ref() != Some(&placeholder) {
            self.shown_placeholder = Some(placeholder.clone());
            input.update(cx, |s, cx| s.set_placeholder(placeholder, window, cx));
        }
        if let Some(text) = self.pending.take() {
            input.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        // The frame is drawn here: the component's own is fixed at 24 px, and
        // Mira's controls are 28.
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        div()
            .flex()
            .items_center()
            .w_full()
            .h(if self.compact { px(24.) } else { px(28.) })
            .bg(theme::raised())
            .border_1()
            .border_color(if focused {
                theme::accent()
            } else {
                theme::border()
            })
            .rounded(theme::radius())
            .overflow_hidden()
            .text_size(theme::text_size())
            .child(
                Input::new(&input)
                    .with_size(gpui_component::Size::Size(px(13.7)))
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false),
            )
    }
}
