//! Fluent strings, read with the compile-checked [`fl!`](crate::fl) macro.
//! Only the `en` bundle exists so far.

use i18n_embed::LanguageLoader;
use i18n_embed::fluent::{FluentLanguageLoader, fluent_language_loader};
use rust_embed::RustEmbed;
use std::sync::LazyLock;

#[derive(RustEmbed)]
#[folder = "i18n/"]
struct Localizations;

pub static LOADER: LazyLock<FluentLanguageLoader> = LazyLock::new(|| {
    let loader = fluent_language_loader!();
    loader
        .load_fallback_language(&Localizations)
        .expect("the en bundle is embedded");
    loader.set_use_isolating(false);
    loader
});

/// The language the app's messages are in now, e.g. `en`.
pub fn current_language() -> String {
    LOADER.current_language().to_string()
}

/// The spoken name of Fingerprint emoji `index` in `lang` (`en`, `es`,
/// `pt-BR`), falling back to English.
pub fn emoji_name(lang: &str, index: usize) -> String {
    let loader = fluent_language_loader!();
    let langs: Vec<_> = lang.parse().into_iter().collect();
    let _ = i18n_embed::select(&loader, &Localizations, &langs);
    loader.set_use_isolating(false);
    loader.get(&format!("fingerprint-emoji-{index}"))
}

/// Looks up a message in the app's Fluent bundle, checked at compile time.
#[macro_export]
macro_rules! fl {
    ($($args:tt)*) => {
        i18n_embed_fl::fl!($crate::i18n::LOADER, $($args)*)
    };
}
