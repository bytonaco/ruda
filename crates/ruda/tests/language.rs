//! Live language switching. The UI language is process-wide, so every
//! test here takes the lock and restores `en`.

use gpui::{AppContext, TestAppContext};
use ruda::fl;
use ruda::i18n::fingerprint;
use ruda::i18n::{self, Language, Locale};
use ruda::state::{Intent, Phase, RoomStore, Snapshot};
use ruda::ui::RudaApp;
use ruda_proto::EndpointId;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::mpsc::unbounded_channel;

static LANGUAGE: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LANGUAGE.lock().unwrap_or_else(|e| e.into_inner())
}

#[test]
fn switching_changes_messages_numbers_and_falls_back_to_en() {
    let _guard = lock();
    assert_eq!(
        i18n::set_language_for(Language::Fixed(Locale::Es), &[]),
        Locale::Es
    );
    assert_eq!(fl!("room-copy-invite"), "Copiar Invitación");
    assert_eq!(fl!("room-name", owner = "Ana"), "Sala de Ana");
    // No bidi isolation marks around arguments.
    assert!(!fl!("home-offline", error = "x").contains(['\u{2068}', '\u{2069}']));

    let pt = i18n::set_language_for(Language::System, &["pt-PT".to_string()]);
    assert_eq!(pt, Locale::PtBr);
    assert_eq!(i18n::current(), Locale::PtBr);
    assert_eq!(fl!("room-copy-invite"), "Copiar Convite");

    // Numbers go through the locale's separators.
    assert_eq!(
        fl!("room-member-count", count = 1234.5, max = 8),
        "1.234,5/8"
    );
    i18n::set_language_for(Language::Fixed(Locale::En), &[]);
    assert_eq!(
        fl!("room-member-count", count = 1234.5, max = 8),
        "1,234.5/8"
    );

    // A message missing from a bundle is read from `en`.
    assert!(i18n::LOADER.has("room-copy-invite"));
    assert_eq!(
        i18n::LOADER.get("no-such-message-id"),
        "No localization for id: \"no-such-message-id\""
    );
}

#[test]
fn fingerprint_names_follow_the_language_but_the_emoji_do_not() {
    let _guard = lock();
    let fp = fingerprint::of(&EndpointId([0; 32]));
    let first = fp[0];
    i18n::set_language_for(Language::Fixed(Locale::En), &[]);
    let (symbol, en) = (first.symbol(), first.name());
    assert_eq!(en, "Dog");
    i18n::set_language_for(Language::Fixed(Locale::Es), &[]);
    assert_eq!((first.symbol(), first.name().as_str()), (symbol, "Perro"));
    i18n::set_language_for(Language::Fixed(Locale::PtBr), &[]);
    assert_eq!(
        (first.symbol(), first.name().as_str()),
        (symbol, "Cachorro")
    );
    i18n::set_language_for(Language::Fixed(Locale::En), &[]);
}

#[gpui::test]
fn picking_a_language_in_settings_switches_every_window(cx: &mut TestAppContext) {
    let _guard = lock();
    let (tx, _rx) = unbounded_channel::<Intent>();
    let store = cx.new(|_| {
        let mut s = RoomStore::new(|| Duration::ZERO, tx);
        s.set_snapshot(Snapshot {
            phase: Phase::Home,
            ..Snapshot::default()
        });
        s
    });
    let path = std::env::temp_dir()
        .join(format!("ruda-language-{}", std::process::id()))
        .join("profile-name");
    let p = path.clone();
    let (app, cx) =
        cx.add_window_view(|_, cx| RudaApp::new(store, Some("Ana".into()), Some(p), cx));
    assert_eq!(app.read_with(cx, |a, _| a.language()), Language::System);
    app.update(cx, |a, cx| a.set_language(Language::Fixed(Locale::Es), cx));
    assert_eq!(i18n::current(), Locale::Es);
    assert_eq!(
        ruda::profile::load_language(&path),
        Some(Language::Fixed(Locale::Es))
    );
    // The Copy Invite message is in the sender's language.
    assert_eq!(fl!("invite-share-message"), "Únete a mi Sala en Rudá:");
    app.update(cx, |a, cx| a.set_language(Language::Fixed(Locale::En), cx));
    assert_eq!(i18n::current(), Locale::En);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}
