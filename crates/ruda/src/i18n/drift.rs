//! Finds `es`/`pt-BR` messages whose id or arguments differ from `en`, the
//! source locale. Shared by `build.rs` (a dev build warns, a release
//! build fails) and the `i18n_drift` test, so it uses only `fluent-syntax`
//! and `std`.

use fluent_syntax::ast::{
    CallArguments, Entry, Expression, InlineExpression, Pattern, PatternElement,
};
use fluent_syntax::parser;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The source locale; every other folder under `i18n/` must match it.
pub const SOURCE: &str = "en";
/// The Fluent file each locale folder holds.
pub const FILE: &str = "ruda.ftl";

/// Message and term ids (terms start with `-`) and the variables each uses.
pub type Messages = BTreeMap<String, BTreeSet<String>>;

/// Parses a `.ftl` source into its ids and arguments.
pub fn messages(source: &str) -> Result<Messages, String> {
    let resource = parser::parse(source).map_err(|(_, errors)| {
        let errors: Vec<String> = errors.iter().map(|e| format!("{:?}", e.kind)).collect();
        format!("parse errors: {}", errors.join("; "))
    })?;
    let mut out = Messages::new();
    for entry in &resource.body {
        match entry {
            Entry::Message(m) => {
                let args = out.entry(m.id.name.to_string()).or_default();
                if let Some(p) = &m.value {
                    pattern_args(p, args);
                }
                for attr in &m.attributes {
                    pattern_args(&attr.value, args);
                }
            }
            Entry::Term(t) => {
                let args = out.entry(format!("-{}", t.id.name)).or_default();
                pattern_args(&t.value, args);
            }
            _ => {}
        }
    }
    Ok(out)
}

fn pattern_args(pattern: &Pattern<&str>, args: &mut BTreeSet<String>) {
    for element in &pattern.elements {
        if let PatternElement::Placeable { expression } = element {
            expression_args(expression, args);
        }
    }
}

fn expression_args(expression: &Expression<&str>, args: &mut BTreeSet<String>) {
    match expression {
        Expression::Inline(inline) => inline_args(inline, args),
        Expression::Select { selector, variants } => {
            inline_args(selector, args);
            for variant in variants {
                pattern_args(&variant.value, args);
            }
        }
    }
}

fn inline_args(inline: &InlineExpression<&str>, args: &mut BTreeSet<String>) {
    match inline {
        InlineExpression::VariableReference { id } => {
            args.insert(id.name.to_string());
        }
        InlineExpression::FunctionReference { arguments, .. } => call_args(arguments, args),
        InlineExpression::TermReference {
            arguments: Some(arguments),
            ..
        } => call_args(arguments, args),
        InlineExpression::Placeable { expression } => expression_args(expression, args),
        _ => {}
    }
}

fn call_args(arguments: &CallArguments<&str>, args: &mut BTreeSet<String>) {
    for positional in &arguments.positional {
        inline_args(positional, args);
    }
    for named in &arguments.named {
        inline_args(&named.value, args);
    }
}

/// How `other` differs from `source`: missing ids, extra ids, and ids whose
/// arguments differ. Empty when they agree.
pub fn compare(source: &Messages, other: &Messages, locale: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for (id, args) in source {
        match other.get(id) {
            None => problems.push(format!("{locale}: missing message `{id}`")),
            Some(theirs) if theirs != args => problems.push(format!(
                "{locale}: `{id}` uses arguments {:?}, {SOURCE} uses {:?}",
                theirs.iter().collect::<Vec<_>>(),
                args.iter().collect::<Vec<_>>()
            )),
            Some(_) => {}
        }
    }
    for id in other.keys().filter(|id| !source.contains_key(*id)) {
        problems.push(format!("{locale}: `{id}` is not in {SOURCE}"));
    }
    problems
}

/// Compares every locale folder of `i18n_dir` with `en`.
pub fn check_dir(i18n_dir: &Path) -> Vec<String> {
    let read = |locale: &str| -> Result<Messages, String> {
        let path = i18n_dir.join(locale).join(FILE);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("{locale}: cannot read {}: {e}", path.display()))?;
        messages(&text).map_err(|e| format!("{locale}: {e}"))
    };
    let source = match read(SOURCE) {
        Ok(source) => source,
        Err(e) => return vec![e],
    };
    let mut locales: Vec<String> = std::fs::read_dir(i18n_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| name != SOURCE)
        .collect();
    locales.sort();
    let mut problems = Vec::new();
    for locale in locales {
        match read(&locale) {
            Ok(other) => problems.extend(compare(&source, &other, &locale)),
            Err(e) => problems.push(e),
        }
    }
    problems
}

/// Parses `"Key" = "Value";` lines of an `InfoPlist.strings` file.
fn plist_keys(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let rest = line.strip_prefix('"')?;
            Some(rest.split_once('"')?.0.to_string())
        })
        .collect()
}

/// macOS `InfoPlist.strings` per locale must hold the same keys as `en`,
/// and `en` must cover `CFBundleDisplayName` and every `...UsageDescription`
/// key of `Info.plist.in`. `mac_dir` is `packaging/macos`.
pub fn check_info_plist_strings(mac_dir: &Path) -> Vec<String> {
    let read = |name: &str| std::fs::read_to_string(mac_dir.join(name));
    let mut problems = Vec::new();
    let Ok(en_text) = read(&format!("{SOURCE}.lproj/InfoPlist.strings")) else {
        return vec![format!(
            "{SOURCE}: no InfoPlist.strings under {}",
            mac_dir.display()
        )];
    };
    let en = plist_keys(&en_text);
    if !en.contains("CFBundleDisplayName") {
        problems.push(format!(
            "{SOURCE}: InfoPlist.strings has no CFBundleDisplayName"
        ));
    }
    if let Ok(template) = read("Info.plist.in") {
        for line in template.lines() {
            if let Some(key) = line
                .trim()
                .strip_prefix("<key>")
                .and_then(|l| l.strip_suffix("</key>"))
                && key.ends_with("UsageDescription")
                && !en.contains(key)
            {
                problems.push(format!("{SOURCE}: InfoPlist.strings lacks `{key}`"));
            }
        }
    }
    for locale in ["es", "pt-BR"] {
        match read(&format!("{locale}.lproj/InfoPlist.strings")) {
            Ok(text) => {
                let keys = plist_keys(&text);
                for key in en.difference(&keys) {
                    problems.push(format!("{locale}: InfoPlist.strings lacks `{key}`"));
                }
                for key in keys.difference(&en) {
                    problems.push(format!(
                        "{locale}: InfoPlist.strings has `{key}` not in {SOURCE}"
                    ));
                }
            }
            Err(_) => problems.push(format!("{locale}: no InfoPlist.strings")),
        }
    }
    problems
}
