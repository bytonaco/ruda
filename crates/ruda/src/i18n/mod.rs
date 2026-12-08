//! Fluent strings, read with the compile-checked [`fl!`](crate::fl) macro.
//!
//! `en` is the source locale and the per-message fallback; `es` and
//! `pt-BR` follow it. The UI locale is the user's override or the OS
//! language, and changing it is live: the next render reads the new
//! bundle (the caller refreshes the windows).

pub mod drift;
pub mod format;
pub mod locale;

pub use locale::{Language, Locale};

use i18n_embed::LanguageLoader;
use i18n_embed::fluent::{FluentLanguageLoader, fluent_language_loader};
use rust_embed::RustEmbed;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(RustEmbed)]
#[folder = "i18n/"]
struct Localizations;

/// Always holds `en` as the fallback; [`set_language`] puts the chosen
/// locale in front of it.
pub static LOADER: LazyLock<FluentLanguageLoader> = LazyLock::new(|| {
    let loader = fluent_language_loader!();
    loader
        .load_fallback_language(&Localizations)
        .expect("the en bundle is embedded");
    configure(&loader);
    loader
});

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// The locale the UI is in now.
pub fn current() -> Locale {
    locale::AVAILABLE[usize::from(CURRENT.load(Ordering::Relaxed))]
}

/// No bidi isolation marks (every locale is left to right), and numbers
/// in the active locale's separators. Bundles are rebuilt on each load, so
/// this runs after every one.
fn configure(loader: &FluentLanguageLoader) {
    loader.with_bundles_mut(|bundle| {
        bundle.set_use_isolating(false);
        bundle.set_formatter(Some(format::fluent_number));
    });
}

/// Switches the UI to `language` given the OS language list, and returns
/// the locale now in use. Windows redraw on their own next frame; call
/// `App::refresh_windows` to make that happen at once.
pub fn set_language_for(language: Language, system: &[String]) -> Locale {
    let locale = language.resolve(system);
    let loaded = LOADER.load_languages(&Localizations, &[locale.id()]);
    if loaded.is_err() {
        // Cannot happen with the embedded bundles; stay on `en`.
        let _ = LOADER.load_fallback_language(&Localizations);
    }
    configure(&LOADER);
    let at = locale::AVAILABLE
        .iter()
        .position(|l| *l == locale)
        .unwrap_or(0);
    CURRENT.store(u8::try_from(at).unwrap_or(0), Ordering::Relaxed);
    locale
}

/// [`set_language_for`] with the OS language list from `sys-locale`.
pub fn set_language(language: Language) -> Locale {
    let system = if language == Language::System {
        locale::system_languages()
    } else {
        Vec::new()
    };
    set_language_for(language, &system)
}

/// The language the app's messages are in now, e.g. `en`.
pub fn current_language() -> String {
    current().tag().to_string()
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
