//! The language picker on the first-run card and in settings:
//! System / English / Español / Português (Brasil).

use super::{Kind, button, button_compact};
use crate::fl;
use crate::i18n::Language;
use gpui::{Context, Window, div, prelude::*};

/// The picker's label for a choice. Locale names stay in their own
/// language; only "System" follows the UI language.
pub fn label(language: Language) -> String {
    match language {
        Language::System => fl!("language-system"),
        Language::Fixed(locale) => locale.native_name().to_string(),
    }
}

/// A row of buttons, the one for `selected` highlighted. `on_pick` runs
/// when one is clicked.
pub fn picker<V: 'static>(
    selected: Language,
    cx: &mut Context<V>,
    compact: bool,
    on_pick: impl Fn(&mut V, Language, &mut Window, &mut Context<V>) + Clone + 'static,
) -> gpui::Div {
    let row = div().flex().flex_wrap().gap_1();
    Language::ALL.into_iter().fold(row, |row, language| {
        let id = format!("language-{}", language.setting());
        let kind = if language == selected {
            Kind::Primary
        } else {
            Kind::Ghost
        };
        let on_pick = on_pick.clone();
        let selector = id.clone();
        row.child(
            if compact {
                button_compact(gpui::SharedString::from(id), label(language), kind)
            } else {
                button(gpui::SharedString::from(id), label(language), kind)
            }
            .debug_selector(move || selector.clone())
            .on_click(cx.listener(move |this, _, window, cx| {
                on_pick(this, language, window, cx);
            })),
        )
    })
}
