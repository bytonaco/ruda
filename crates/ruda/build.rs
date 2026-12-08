//! Translation drift: `es` and `pt-BR` must have the same message ids and
//! arguments as `en`. A dev build warns and falls back to `en` message by
//! message; with `RUDA_I18N_STRICT` set (release builds in CI) it fails.

#[allow(dead_code)]
#[path = "src/i18n/drift.rs"]
mod drift;

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=i18n");
    println!("cargo:rerun-if-env-changed=RUDA_I18N_STRICT");
    println!("cargo:rerun-if-changed=../../packaging/macos");
    let mut problems = drift::check_dir(Path::new("i18n"));
    problems.extend(drift::check_info_plist_strings(Path::new(
        "../../packaging/macos",
    )));
    let strict = std::env::var("RUDA_I18N_STRICT").is_ok_and(|v| !v.is_empty() && v != "0");
    if strict && !problems.is_empty() {
        for problem in &problems {
            eprintln!("error: translation drift: {problem}");
        }
        std::process::exit(1);
    }
    for problem in problems {
        println!("cargo:warning=translation drift: {problem}");
    }
}
