//! PROTOTYPE — claim: macOS per-app language setting reaches `CFLocaleCopyPreferredLanguages`
//! when Rudá declares only `CFBundleLocalizations` (no .lproj folders).
//! Build the bundle with `./locale-bundle.sh`, then `open LocaleProbe.app`; output lands in
//! LocaleProbe.app/../locale-probe.txt (appended per run).
use std::io::Write;

fn main() {
    use objc2_core_foundation::CFLocale;
    use objc2_foundation::{NSBundle, NSLocale};
    let cf = CFLocale::preferred_languages().map(|a| format!("{a:?}")).unwrap_or("None".into());
    let ns = format!("{:?}", NSLocale::preferredLanguages());
    let bundle = NSBundle::mainBundle();
    let loc = format!("{:?}", bundle.preferredLocalizations());
    let all = format!("{:?}", bundle.localizations());
    let sys = format!("{:?}", NSLocale::currentLocale().localeIdentifier());
    let exe = std::env::current_exe().unwrap();
    let out = exe.ancestors().nth(4).unwrap().join("locale-probe.txt");
    let line = format!(
        "--- {:?}\nCFLocaleCopyPreferredLanguages: {cf}\nNSLocale.preferredLanguages: {ns}\nNSBundle.localizations: {all}\nNSBundle.preferredLocalizations: {loc}\nNSLocale.current: {sys}\n",
        std::time::SystemTime::now()
    );
    std::fs::OpenOptions::new().create(true).append(true).open(&out).unwrap().write_all(line.as_bytes()).unwrap();
    print!("{line}");
}
