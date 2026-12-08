//! `ruda://` links: finding one in launch args, and registering the scheme
//! per user on Windows (macOS declares it in Info.plist).

const SCHEME: &str = "ruda://";
const KEY: &str = r"HKCU\Software\Classes\ruda";

/// The first launch arg that is a `ruda://` link. The Invite inside is
/// validated by the join step, which shows an error for a broken one.
pub fn invite_from_args<I: IntoIterator<Item = String>>(args: I) -> Option<String> {
    args.into_iter().map(|a| a.trim().to_string()).find(|a| {
        a.get(..SCHEME.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(SCHEME))
    })
}

/// The `ruda://` link inside pasted text, such as a copied Invite message
/// (a line of words followed by the link). `None` if the text has none.
pub fn find_invite(text: &str) -> Option<&str> {
    text.split_whitespace().find(|word| {
        word.get(..SCHEME.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(SCHEME))
    })
}

fn reg(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| s.to_string()).collect()
}

/// `reg.exe` argument lists that register `ruda://` under HKCU for `exe`.
pub fn registry_install(exe: &str) -> Vec<Vec<String>> {
    let command = format!(r#""{exe}" "%1""#);
    vec![
        reg(&["add", KEY, "/ve", "/d", "URL:Rudá", "/f"]),
        reg(&["add", KEY, "/v", "URL Protocol", "/d", "", "/f"]),
        reg(&[
            "add",
            &format!(r"{KEY}\shell\open\command"),
            "/ve",
            "/d",
            &command,
            "/f",
        ]),
    ]
}

/// `reg.exe` argument lists that remove the registration.
pub fn registry_uninstall() -> Vec<Vec<String>> {
    vec![reg(&["delete", KEY, "/f"])]
}

/// Runs each `reg.exe` invocation, ignoring failures (best effort, per user).
#[cfg(windows)]
pub fn run_registry(cmds: &[Vec<String>]) {
    for args in cmds {
        let _ = std::process::Command::new("reg").args(args).status();
    }
}

#[cfg(not(windows))]
pub fn run_registry(_cmds: &[Vec<String>]) {}
