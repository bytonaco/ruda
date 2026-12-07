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

/// Looks up a message in the app's Fluent bundle, checked at compile time.
#[macro_export]
macro_rules! fl {
    ($($args:tt)*) => {
        i18n_embed_fl::fl!($crate::i18n::LOADER, $($args)*)
    };
}
