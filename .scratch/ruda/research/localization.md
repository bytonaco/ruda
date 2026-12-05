# Research: localization options for a Rust + GPUI app

Ticket: [#15 Localization options for a Rust + GPUI app](https://github.com/joaotonaco/ruda/issues/15). Researched 2026-12-05. Facts only; no product decision is made here.

Question: how can Rudá ship its UI in English, Spanish and Brazilian Portuguese (EN, ES, PT-BR) on macOS 14.2+ and Windows 11, inside the GPUI window and outside it (Info.plist strings, installers)? Also: can human-compared key fingerprints be shown in words when two Peers use different locales?

## Versions checked (crates.io API, 2026-12-05)

| Crate | Latest | Released | Note |
|---|---|---|---|
| `fluent-bundle` | 0.16.0 | 2025-05-22 | Project Fluent reference runtime ([fluent-rs](https://github.com/projectfluent/fluent-rs)). Umbrella `fluent` 0.17.0 (2025-05-23). |
| `fluent-langneg` | 0.14.2 | 2025-10-24 | Language negotiation ([repo](https://github.com/projectfluent/fluent-langneg-rs)). |
| `intl_pluralrules` | 7.0.2 | 2022-10-19 | Plural rules used by `fluent-bundle`; data is **CLDR 37** ([rules.rs](https://github.com/zbraniecki/pluralrules/blob/master/intl_pluralrules/src/rules.rs)). |
| `fluent-templates` | 0.15.1 | 2026-08-05 | Loader on top of `fluent-bundle` ([repo](https://github.com/XAMPPRocky/fluent-templates)). |
| `i18n-embed` / `i18n-embed-fl` | 0.16.0 / 0.10.1 | 2025-07-09 / 2026-07-23 | Fluent or gettext loader + `fl!` compile-time-checked macro ([cargo-i18n](https://github.com/kellpossible/cargo-i18n)). |
| `rust-i18n` | 4.2.4 | 2026-09-29 | YAML/JSON/TOML, `t!` macro; by Longbridge, used by gpui-component ([repo](https://github.com/longbridge/rust-i18n)). |
| `gettext-rs` | 0.9.0 | 2026-11-29 | Bindings to GNU gettext (LGPL) ([repo](https://github.com/gettext-rs/gettext-rs)). |
| `gettext` (pure Rust .mo reader) | 0.4.0 | 2019-06-04 | Unmaintained since 2019 ([repo](https://github.com/justinas/gettext)). |
| `es-fluent` | 0.22.0 | 2026-11-24 | Newer derive-based Fluent layer; ~20k total downloads ([repo](https://github.com/stayhydated/es-fluent)). |
| `sys-locale` | 0.3.2 | 2024-11-01 | OS locale detection by 1Password, ~50M downloads ([repo](https://github.com/1Password/sys-locale)). |
| `icu` (ICU4X) | 2.4.0 | 2026-10-22 | CLDR 49 data ([CHANGELOG](https://github.com/unicode-org/icu4x/blob/main/CHANGELOG.md)). `icu_experimental` 0.7.0 same day. |
| `bip39` | 3.0.0 | 2026-09-17 | rust-bitcoin; BIP39 wordlists ([repo](https://github.com/rust-bitcoin/rust-bip39/)). |
| `magic-wormhole` | 0.8.1 | 2026-05-07 | Rust port; PGP wordlist codes ([repo](https://github.com/magic-wormhole/magic-wormhole.rs)). |
| `velopack` / `cargo-packager` | 1.2.161 / 0.11.8 | 2026-09-29 / 2025-11-27 | Packaging candidates (installer text, §5). |

## 1. Rust i18n crates

### Fluent (`fluent-bundle`, `fluent-templates`, `i18n-embed-fl`)

- **Model.** `.ftl` files; one `FluentBundle` per locale holds messages, terms, selectors and placeables. Fluent's design goal is to let translators express "gender, plurals, conjugations, and others" without code changes ([fluent-rs README](https://github.com/projectfluent/fluent-rs)). A `concurrent` bundle variant exists for `Send + Sync` use ([docs.rs](https://docs.rs/fluent-bundle/latest/fluent_bundle/concurrent/index.html)).
- **Plural/select.** `{ $n -> [one] … *[other] … }` selects by CLDR plural category from `intl_pluralrules` ([fluent-bundle deps](https://crates.io/crates/fluent-bundle/0.16.0/dependencies)). That crate ships **CLDR 37** (`CLDR_VERSION: usize = 37`, [rules.rs](https://github.com/zbraniecki/pluralrules/blob/master/intl_pluralrules/src/rules.rs)):
  - `es`: `n = 1` → one, else other.
  - `pt`: `i = 0..1` → one (so 0 and 1.5 are singular in pt-BR), else other; `pt-PT` has a separate rule (`i = 1 and v = 0`).
  - Current CLDR adds a **`many`** category for `es` and `pt` (exact millions: "1.000.000 de días") ([CLDR plural chart](https://www.unicode.org/cldr/charts/latest/supplemental/language_plural_rules.html)). CLDR 37 data never returns `many`, so Fluent in Rust will use `other` for those. Only affects strings with counts ≥ 1,000,000.
- **Numbers inside messages are not locale-formatted.** `FluentNumber::as_string` is `value.to_string()` plus optional zero padding; `useGrouping` is parsed but not applied ([number.rs](https://github.com/projectfluent/fluent-rs/blob/main/fluent-bundle/src/types/number.rs)). So `1234.5` renders as `1234.5` in es/pt-BR (expected `1.234,5`). `FluentBundle::set_formatter` exists "for plugging in an external formatter for `FluentValue::Number`" ([bundle.rs](https://github.com/projectfluent/fluent-rs/blob/main/fluent-bundle/src/bundle.rs)).
- **Bidi isolation marks.** By default placeables are wrapped in U+2068/U+2069 (FSI/PDI); `set_use_isolating(false)` disables it ([bundle.rs](https://github.com/projectfluent/fluent-rs/blob/main/fluent-bundle/src/bundle.rs); visible in the `i18n-embed-fl` example output `"Hello \u{2068}Bob 23\u{2069}!"`, [README](https://github.com/kellpossible/cargo-i18n/blob/master/i18n-embed-fl/README.md)). How GPUI renders these default-ignorable characters was not verified.
- **Compile-time key checking.**
  - `i18n-embed-fl`'s `fl!` macro does a "compile time check for message id, and the `name` argument" against the fallback locale's `.ftl` ([README](https://github.com/kellpossible/cargo-i18n/blob/master/i18n-embed-fl/README.md)). It does not check that other locales are complete.
  - `fluent-templates` `static_loader!` embeds resources at compile time, but lookups are string IDs (`LOCALES.lookup(&lang, "hello-world")`) with no key check ([README](https://github.com/XAMPPRocky/fluent-templates)).
  - Plain `fluent-bundle`: runtime only.
- **Runtime switching.** `fluent-templates` takes the language per lookup, so switching is passing a different `LanguageIdentifier`. `i18n-embed`'s `FluentLanguageLoader` re-selects languages at runtime, and its `SystemLanguageRequester` (backed by `sys-locale`) can notify a `Localizer` on change ([i18n-embed README](https://github.com/kellpossible/cargo-i18n/blob/master/i18n-embed/README.md)). Neither repaints GPUI by itself (see §2).
- **Adoption.** `fluent-bundle` ~27.5M downloads; Velopack's own installer l10n uses `fluent-bundle` + `fluent-langneg` + `sys-locale` ([velopack_l18n Cargo.toml](https://github.com/velopack/velopack/blob/develop/src/l18n/Cargo.toml)).

### rust-i18n

- **Model.** YAML/JSON/TOML keyed strings "converted into data readable by Rust programs at compile time"; `t!` macro; fallback chain and automatic region fallback (`zh-CN` → `zh`) ([README](https://github.com/longbridge/rust-i18n)).
- **Plurals: none.** No plural/select syntax; the feature request is open since 2023 ([#65](https://github.com/longbridge/rust-i18n/issues/65)). Counts would need one key per form plus app-side category choice.
- **Key checking.** No compile-time failure for a missing key; `t!` returns the key (gpui-kit docs: "Application `t!` returns a key" when undefined, [i18n.md](https://github.com/longbridge/gpui-kit/blob/main/website/docs/i18n.md)). `cargo i18n` (rust-i18n-cli) extracts untranslated `t!` strings into `TODO.<locale>.yml`, and a `log-miss-tr` feature logs misses at runtime ([README](https://github.com/longbridge/rust-i18n)).
- **Runtime switching.** `rust_i18n::set_locale("pt-BR")` sets a global locale ([docs.rs](https://docs.rs/rust-i18n/latest/rust_i18n/fn.set_locale.html)); per-call `locale =` override also exists.
- **Deps.** Light at runtime: `rust-i18n-support`, `smallvec`; parsing deps are build-time only unless `load-path` ([crates.io deps](https://crates.io/crates/rust-i18n/4.2.4/dependencies), README).

### gettext

- `gettext-rs` "compiles GNU gettext, which is licensed under LGPL. This means **you have to abide by LGPL**", unless using a system gettext in a GNU/conda environment ([gettext-sys README](https://github.com/gettext-rs/gettext-rs/blob/master/gettext-sys/README.md)). CI covers macOS, Linux, FreeBSD; no Windows-MSVC badge ([README](https://github.com/gettext-rs/gettext-rs)). Locale is process-global (`setlocale`/`textdomain` model).
- Pure-Rust `gettext` 0.4.0 (.mo reader, handles plural-forms header) has had no release since 2019.
- Plural handling is per-catalog `Plural-Forms` expression, so es/pt-BR plurals work; compile-time key checking does not exist (msgid is the English string).

## 2. Zed, GPUI apps and text rendering

- **Zed does not localize its UI.** The feature request "Localization and support for different locales" is open since 2024-02-05 with label `area:internationalization` and no Zed-team design statement in its 46 comments ([zed#7409](https://github.com/zed-industries/zed/issues/7409)). No `.ftl`/locale directories exist in the Zed tree (checked `git/trees/main`).
- **gpui-component / GPUI Kit (Longbridge)** uses `rust-i18n` ≥ 4.2 ([i18n.md](https://github.com/longbridge/gpui-kit/blob/main/website/docs/i18n.md)):
  - Built-in component strings in `crates/component/locales/ui.yml` include `en`, `pt-BR`, `ja`, `ru`, `zh-*`, partial `it`; **no `es`** (counted 2026-12-05, [ui.yml](https://github.com/longbridge/gpui-kit/blob/main/crates/component/locales/ui.yml)). Apps add/override via `rust_i18n::extend!` under a `gpui_component` namespace.
  - Switching: `set_locale("fr")` then `cx.notify()` or `cx.refresh_windows()`: "The active locale is global state outside GPUI's change tracking. Changing it alone does not schedule a repaint." Cached menus/labels must be rebuilt ([i18n.md](https://github.com/longbridge/gpui-kit/blob/main/website/docs/i18n.md)). The same applies to any i18n crate under GPUI: views re-render on notify, so runtime switching without restart is a repaint, not a framework feature.
  - The docs state that `set_locale` "does not format dates, numbers, currencies, units, or plurals for your domain data".
- **Text system.** GPUI shapes with Core Text on macOS ([gpui_apple text_system.rs](https://github.com/zed-industries/zed/blob/main/crates/gpui_apple/src/text_system.rs)) and DirectWrite on Windows, including `GetSystemFontFallback` mappings ([gpui_windows direct_write.rs](https://github.com/zed-industries/zed/blob/main/crates/gpui_windows/src/direct_write.rs)). Both system UI fonts cover Latin-1/Latin Extended-A (á é í ó ú ã õ ç ñ ü ¿ ¡).
- **Accented Latin issues found are about decomposed sequences, all closed:**
  - Combining marks with no precomposed form drawn beside the base glyph ([zed#60387](https://github.com/zed-industries/zed/issues/60387), closed completed 2026-11-11). The report notes precomposed substitution (e.g. `u`+U+0304 → ū) worked.
  - Cursor advance after unusual combining marks ([zed#43805](https://github.com/zed-industries/zed/issues/43805), closed 2025-11-29); terminal not rendering Mn marks ([zed#39525](https://github.com/zed-industries/zed/issues/39525), closed 2025-10-06).
  - Open fallback issues concern CJK, italics and non-400 weights ([zed#60155](https://github.com/zed-industries/zed/issues/60155), [#56527](https://github.com/zed-industries/zed/issues/56527), [#64832](https://github.com/zed-industries/zed/issues/64832)), not Latin.
  - Implication (fact-level): ES/PT-BR strings stored as NFC use precomposed code points and avoid the reported mark-positioning path. Text length grows in translation; gpui-kit advises measuring with shaped layout, not character counts.

## 3. Detecting the OS UI language

- **`sys-locale`**: `get_locale()` / `get_locales()` return BCP 47 tags "in descending order of preference" ([lib.rs](https://github.com/1Password/sys-locale/blob/main/src/lib.rs)). Small: `libc` only on desktop, its own minimal Windows FFI ([crates.io deps](https://crates.io/crates/sys-locale/0.3.2/dependencies)).
  - macOS backend calls `CFLocaleCopyPreferredLanguages` ([apple.rs](https://github.com/1Password/sys-locale/blob/main/src/apple.rs)), which "Returns the array of canonicalized language IDs that the user prefers" ([Apple](https://developer.apple.com/documentation/corefoundation/cflocalecopypreferredlanguages())).
  - Windows backend calls `GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, …)` ([windows.rs](https://github.com/1Password/sys-locale/blob/main/src/windows.rs)): an ordered display-language list of installed languages; if empty/invalid, "the system preferred UI languages list is used instead" ([Microsoft](https://learn.microsoft.com/en-us/windows/win32/api/winnls/nf-winnls-getuserpreferreduilanguages)).
- **Per-app language.**
  - macOS: System Settings › General › Language & Region › Applications lets users pick a language per app; "If the app is open, you may need to quit and then reopen it to see the change" ([Apple Support](https://support.apple.com/guide/mac-help/mh26684/mac)). The list is built from the app's declared localizations (`.lproj` folders or `CFBundleLocalizations`, §4). Whether `CFLocaleCopyPreferredLanguages` reflects the per-app choice for a non-AppKit-localized app was not verified in Apple docs; test it.
  - Windows: user profile language list in Settings; `ApplicationLanguages.PrimaryLanguageOverride` is the per-app override described for packaged (manifest) apps ([Microsoft](https://learn.microsoft.com/en-us/windows/apps/design/globalizing/manage-language-and-region)). Rudá (unpackaged) would keep its own in-app setting.
- **Variant mapping.** Windows lets users pick e.g. Spanish (Spain/Mexico/United States) ([Microsoft](https://learn.microsoft.com/en-us/windows/apps/design/globalizing/manage-language-and-region)); tags arrive as `es-ES`, `es-MX`, `es-419`, `pt-BR`, `pt-PT`, bare `pt`/`es`.
  - `fluent-langneg::negotiate_languages` (RFC 4647-based, 6 steps: exact, available-as-range `es` ⊇ `es-MX`, likely-subtags maximize `pt` → `pt-Latn-BR`, variant swap, region-stripped maximized, region range) handles this mapping ([negotiate/mod.rs](https://github.com/projectfluent/fluent-langneg-rs/blob/main/src/negotiate/mod.rs)). Velopack does the same with its own `negotiate_locale` (e.g. `en-GB` → `en-US`, `zh-HK` → `zh-TW`, [localization.rs](https://github.com/velopack/velopack/blob/develop/src/l18n/src/localization.rs)).
  - `rust-i18n` only strips region (`zh-CN` → `zh`) ([README](https://github.com/longbridge/rust-i18n)); `pt-PT` → `pt-BR` needs app-side mapping.
  - `pt-PT` users would see PT-BR strings and pt plural rules differ (§1).

## 4. Localizing outside the window

### macOS bundle

- "Localized values are not stored in the `Info.plist` file itself. Instead, you store the values for a particular localization in a strings file with the name `InfoPlist.strings`" inside the language's `.lproj` directory; lookups "take the user's language preferences into account" and fall back to Info.plist ([Apple archive: Info.plist files](https://developer.apple.com/library/archive/documentation/General/Reference/InfoPlistKeyReference/Articles/AboutInformationPropertyListFiles.html)). Apple says to localize `CFBundleDisplayName`, `CFBundleName` and all `…UsageDescription` keys ([Apple](https://developer.apple.com/documentation/bundleresources/managing-your-app-s-information-property-list)). Rudá's relevant keys include `NSAudioCaptureUsageDescription` (Core Audio taps, [Apple](https://developer.apple.com/documentation/bundleresources/information-property-list/nsaudiocaptureusagedescription)). Layout: `Contents/Resources/{en,es,pt-BR}.lproj/InfoPlist.strings` (UTF-8 or UTF-16 `"Key" = "Value";`).
- `CFBundleLocalizations`: "If your executable is unbundled or does not use the existing bundle localization mechanism, you can include this key to specify the localizations your app does handle" ([Apple archive: Core Foundation keys](https://developer.apple.com/library/archive/documentation/General/Reference/InfoPlistKeyReference/Articles/CoreFoundationKeys.html)). This is the case for a Rust app whose UI strings live in `.ftl`/YAML, not `.lproj/*.strings`. `CFBundleDevelopmentRegion` is the fallback language ([Apple](https://developer.apple.com/documentation/bundleresources/information-property-list/cfbundledevelopmentregion)).
- Screen-recording permission (TCC) prompts are system-worded; only the usage-description strings come from the app.
- **cargo-packager (.app)**: writes `CFBundleDevelopmentRegion = "English"` and merges a user `info_plist_path` over its generated keys; `resources` are copied to `Contents/Resources` and support `{src, target}` mapping, so `.lproj` folders can be placed there ([app/mod.rs](https://github.com/crabnebula-dev/cargo-packager/blob/main/crates/packager/src/package/app/mod.rs), [config/mod.rs](https://github.com/crabnebula-dev/cargo-packager/blob/main/crates/packager/src/config/mod.rs)).
- **Velopack (macOS)** packs an existing `.app`, so `.lproj` folders are whatever the build put in the bundle (see [packaging-update-identity.md](packaging-update-identity.md)).

### Windows installer text

- **Velopack**: setup/update dialogs were English-only until the maintainer chose bundled Fluent translations; localization shipped in the 1.0 stable line ("the latest stable release of Velopack now comes with support for localisation", 2026-05-30, [velopack#60](https://github.com/velopack/velopack/issues/60)). Repo `locales/` contains 40 `.ftl` files including **`en-US`, `es`, `pt-BR`**, `pt-PT` ([tree](https://github.com/velopack/velopack/tree/develop/locales)). Locale is picked from `sys_locale::get_locale()`. Translations are contributed upstream, not per app; a disk-space dialog hard-coded in English was fixed 2026-06-11 ([velopack#933](https://github.com/velopack/velopack/issues/933)), showing coverage gaps get fixed upstream.
- **cargo-packager NSIS**: `languages` list ("By default the OS language is used. If the OS language is not in the list of languages, the first language will be used"), optional `display_language_selector`, and `custom_language_files` for its custom messages ([config/mod.rs](https://github.com/crabnebula-dev/cargo-packager/blob/main/crates/packager/src/config/mod.rs)). Bundled custom-message files include `Spanish.nsh`, `SpanishInternational.nsh`, `PortugueseBR.nsh` ([nsis/languages](https://github.com/crabnebula-dev/cargo-packager/tree/main/crates/packager/src/package/nsis/languages)).
- **cargo-packager WiX (MSI)**: `languages` of built-in identifiers or custom `.wxl`; built-in map has `es-ES` (1034/3082), `pt-BR` (1046), `pt-PT` ([languages.json](https://github.com/crabnebula-dev/cargo-packager/blob/main/crates/packager/src/package/wix/languages.json)). WiX builds one MSI per language.
- SmartScreen and UAC prompts are OS-rendered in the OS language; the app controls only its signed publisher name and file metadata.

## 5. Locale-aware formatting

- **What Rudá might format** (inferred from glossary concepts, not a spec): durations (Share elapsed time), relative/absolute times (Known Peer "last seen"), numbers (bitrate, percentages), lists of names ("Ana, Bruno e Carla"). EN vs ES/PT-BR differ in decimal (`.` vs `,`), grouping (`,` vs `.`), date order (M/D vs D/M) and list conjunction.
- **Fluent and rust-i18n do not format numbers or dates** (§1, §2).
- **ICU4X 2.4** (CLDR 49): `icu_decimal`, `icu_datetime`, `icu_plurals`, `icu_list`; durations only in `icu_experimental::duration` ([docs.rs](https://docs.rs/icu_experimental/latest/icu_experimental/duration/index.html)), which "will usually undergo a major SemVer bump for every ICU4X release" ([README](https://github.com/unicode-org/icu4x/blob/main/components/experimental/README.md)).
  - Size: compiled data is included by default for a recommended locale set; `ICU4X_DATA_DIR` + `icu4x-datagen --locales …` trims it; the tutorial's single-locale date-format example shrinks from 5 MB (all markers) to 19 KB and then 8 KB (5 KB of it locale-fallback data) ([data-management.md](https://github.com/unicode-org/icu4x/blob/main/tutorials/data-management.md)).
  - Rudá probably already compiles some ICU4X: `idna` 1.x → `idna_adapter` → `icu_normalizer`/`icu_properties` 2.x (pulled in by `url`) ([crates.io](https://crates.io/crates/idna_adapter/1.2.2/dependencies)).
  - ICU4X `icu_plurals` has current CLDR rules (including es/pt `many`), unlike `intl_pluralrules`; it could back a Fluent `set_formatter` or replace plural selection.
- **Native OS formatters** are an alternative with zero data: macOS `NSDateFormatter`/`NSDateComponentsFormatter`/`NSNumberFormatter` via `objc2-foundation` ([docs.rs](https://docs.rs/objc2-foundation/latest/objc2_foundation/struct.NSDateComponentsFormatter.html)); Windows `GetDateFormatEx`, `GetNumberFormatEx`, `GetDurationFormatEx` ([Microsoft](https://learn.microsoft.com/en-us/windows/win32/api/winnls/nf-winnls-getdurationformatex)). Two code paths, and output follows OS regional settings rather than the app's chosen UI language unless a locale is passed.
- **Hand-rolled** for three locales: a timer `mm:ss`/`h:mm:ss` is locale-neutral in all three; decimal separator and date order are a small table.

## 6. Human-comparable fingerprints across locales

Two Peers comparing a Device Identity fingerprint aloud or side by side must see the **same symbols**, or symbols with an agreed cross-language mapping.

- **PGP word list** (256 even + 256 odd words, alternated to detect dropped words) is English-only. ZRTP's `B256` SAS renders 16 bits as PGP words; `B32` (mandatory) renders 20 bits as 4 base32 characters ([RFC 6189 §5.1.6](https://www.rfc-editor.org/rfc/rfc6189.html)). Magic Wormhole uses the PGP list ([_wordlist.py](https://github.com/magic-wormhole/magic-wormhole/blob/master/src/wormhole/_wordlist.py); Rust port loads `pgpwords.json` only, [wordlist.rs](https://github.com/magic-wormhole/magic-wormhole.rs/blob/main/src/core/wordlist.rs)). "Locale-Specific wordlists" is an open request since 2017 ([magic-wormhole#214](https://github.com/magic-wormhole/magic-wormhole/issues/214)).
- **BIP39** has official `spanish.txt` and `portuguese.txt` (2048 words each, 11 bits/word) ([bips/bip-0039](https://github.com/bitcoin/bips/tree/master/bip-0039)).
  - Lists are **alphabetical, not translations**: index 0 is `abandon` / `ábaco` / `abacate`. Index-aligned display gives unrelated words per language, so EN and ES Peers cannot compare words directly; they would have to compare indices or one language.
  - The Spanish list has 334 words with accents (treated as equal to unaccented for lookup); Portuguese is ASCII-only ([wordlists.md](https://github.com/bitcoin/bips/blob/master/bip-0039/bip-0039-wordlists.md), counted 2026-12-05).
  - BIP39 itself: "it is **strongly discouraged** to use non-English wordlists" (for seed generation; interoperability reason) ([bip-0039.mediawiki](https://github.com/bitcoin/bips/blob/master/bip-0039.mediawiki)).
- **Matrix SAS emoji**: 7 emoji from 42 bits (6 bits each, table of 64) or 3 four-digit decimals from 39 bits ([spec](https://github.com/matrix-org/matrix-spec/blob/main/content/client-server-api/modules/end_to_end_encryption.md)). The emoji are the shared symbol; names are localized: "Clients SHOULD show the emoji with the descriptions from the table, or appropriate translation", with translations in 35 locale files plus `base.json`, including `es.json`, `pt.json`, `pt_BR.json` (e.g. Dog → "Cachorro") ([sas-emoji-v1-i18n](https://github.com/matrix-org/matrix-spec/tree/main/data-definitions/sas-emoji-v1-i18n)). The design is cross-locale by construction. Emoji rendering depends on the OS emoji font (Apple Color Emoji / Segoe UI Emoji) and GPUI color-glyph support.
- **Signal safety numbers**: 60 digits in 12 groups of 5, plus QR. Rationale: "Every supported language has base-10 digits", and word lists are "hard to localize" ([Signal blog](https://signal.org/blog/safety-number-updates/)).

## Comparison summary

| | Fluent (`fluent-bundle` + `i18n-embed-fl` / `fluent-templates`) | `rust-i18n` 4.2 | gettext (`gettext-rs`) |
|---|---|---|---|
| Format | `.ftl` | YAML/JSON/TOML | `.po`/`.mo` |
| Plural/select | Yes, CLDR 37 (no es/pt `many`) | No (#65 open) | Yes, per-catalog Plural-Forms |
| Compile-time keys | `fl!` checks id + args vs fallback locale | No; missing key → key; `cargo i18n` extraction | No |
| Runtime switch | Swap bundle / pass langid; app repaints | Global `set_locale`; app repaints | Process-global locale |
| Number/date formatting | No (hook via `set_formatter`) | No | No |
| GPUI precedent | Velopack installer (not GPUI) | gpui-component built-ins (has pt-BR, no es) | None found |
| Weight | Small pure-Rust deps | Smallest runtime | C lib, LGPL |

## Open risks

1. **Plural data age.** Fluent's `intl_pluralrules` is CLDR 37; es/pt `many` is missing. Only matters for counts ≥ 1M; ICU4X `icu_plurals` is current.
2. **Two i18n systems if gpui-component is used.** Its built-ins use `rust-i18n` and lack `es`; choosing Fluent for app strings means both run, and Spanish component strings must be supplied via `extend!`.
3. **Repaint and cached labels on switch.** Global locale changes do not trigger GPUI redraws; native menus and cached strings need explicit rebuild.
4. **FSI/PDI marks.** Fluent inserts U+2068/U+2069 by default; GPUI rendering of them is unverified.
5. **macOS per-app language.** Behaviour of `CFLocaleCopyPreferredLanguages` with a per-app setting and only `CFBundleLocalizations` (no `.lproj` UI strings) is unverified; test on 14.2+.
6. **Installer coverage.** Velopack translations are upstream-owned; strings added later may ship English-only until contributed.
7. **Fingerprint wording across locales.** Localized BIP39/PGP-style wordlists are not index-aligned translations, so mixed-locale Peers cannot compare words; locale-neutral symbols (digits, emoji with localized names) avoid this.
