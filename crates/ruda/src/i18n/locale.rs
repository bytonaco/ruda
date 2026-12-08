//! The three UI locales and how one is chosen: the user's override, else
//! the OS language list negotiated down to what Rudá ships.

use fluent_langneg::{NegotiationStrategy, negotiate_languages};
use i18n_embed::unic_langid::LanguageIdentifier;

/// A UI locale Rudá ships. `Es` is one neutral Latin American Spanish;
/// `PtBr` is Brazilian Portuguese.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Locale {
    #[default]
    En,
    Es,
    PtBr,
}

pub const AVAILABLE: [Locale; 3] = [Locale::En, Locale::Es, Locale::PtBr];

impl Locale {
    pub fn id(self) -> LanguageIdentifier {
        self.tag().parse().expect("a valid language tag")
    }

    /// The locale's name in its own language, as the picker shows it.
    pub fn native_name(self) -> &'static str {
        match self {
            Locale::En => "English",
            Locale::Es => "Español",
            Locale::PtBr => "Português (Brasil)",
        }
    }

    /// The `.lproj` folder name and settings-file value.
    pub fn tag(self) -> &'static str {
        match self {
            Locale::En => "en",
            Locale::Es => "es",
            Locale::PtBr => "pt-BR",
        }
    }

    /// The shipped locale that best serves the requested language tags,
    /// most preferred first: any `es-*` is `es`, any `pt-*` is `pt-BR`,
    /// anything else is `en`.
    pub fn negotiate<S: AsRef<str>>(requested: &[S]) -> Locale {
        let requested: Vec<LanguageIdentifier> = requested
            .iter()
            .filter_map(|tag| tag.as_ref().replace('_', "-").parse().ok())
            .collect();
        let available = AVAILABLE.map(Locale::id);
        let en = Locale::En.id();
        negotiate_languages(
            &requested,
            &available,
            Some(&en),
            NegotiationStrategy::Filtering,
        )
        .first()
        .and_then(|id| AVAILABLE.into_iter().find(|l| l.id() == **id))
        .unwrap_or_default()
    }
}

/// What the user picked in settings or on the first-run card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    /// Follow the OS language list.
    #[default]
    System,
    Fixed(Locale),
}

impl Language {
    /// The four choices, in the order the picker lists them.
    pub const ALL: [Language; 4] = [
        Language::System,
        Language::Fixed(Locale::En),
        Language::Fixed(Locale::Es),
        Language::Fixed(Locale::PtBr),
    ];

    /// The value kept in the settings file.
    pub fn setting(self) -> &'static str {
        match self {
            Language::System => "system",
            Language::Fixed(locale) => locale.tag(),
        }
    }

    pub fn from_setting(value: &str) -> Option<Language> {
        let value = value.trim();
        Language::ALL.into_iter().find(|l| l.setting() == value)
    }

    /// The locale this choice means, given the OS language list.
    pub fn resolve<S: AsRef<str>>(self, system: &[S]) -> Locale {
        match self {
            Language::System => Locale::negotiate(system),
            Language::Fixed(locale) => locale,
        }
    }
}

/// The OS UI languages, most preferred first.
pub fn system_languages() -> Vec<String> {
    sys_locale::get_locales().collect()
}
