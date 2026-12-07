//! `ruda://` links: routing from launch args, and Windows scheme registration.

use ruda::link::{invite_from_args, registry_install, registry_uninstall};

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

#[test]
fn launch_arg_with_the_scheme_is_the_invite() {
    assert_eq!(
        invite_from_args(args(&["ruda.exe", "ruda://join/abc"])),
        Some("ruda://join/abc".into())
    );
}

#[test]
fn scheme_match_ignores_case_and_surrounding_space() {
    assert_eq!(
        invite_from_args(args(&["RUDA://join/abc "])),
        Some("RUDA://join/abc".into())
    );
}

#[test]
fn other_args_are_not_links() {
    assert_eq!(
        invite_from_args(args(&["ruda.exe", "--version", "https://x/ruda://"])),
        None
    );
    assert_eq!(invite_from_args(args(&[])), None);
}

#[test]
fn the_first_link_wins() {
    assert_eq!(
        invite_from_args(args(&["ruda://join/a", "ruda://join/b"])),
        Some("ruda://join/a".into())
    );
}

#[test]
fn install_registers_the_scheme_per_user_with_the_exe() {
    let cmds = registry_install(r"C:\Users\Ana\AppData\Local\Ruda\current\ruda.exe");
    let flat: Vec<String> = cmds.iter().map(|c| c.join(" ")).collect();
    assert!(
        flat.iter()
            .all(|c| c.contains(r"HKCU\Software\Classes\ruda"))
    );
    assert!(flat.iter().any(|c| c.contains("URL Protocol")));
    assert!(
        flat.iter()
            .any(|c| c.contains(r#""C:\Users\Ana\AppData\Local\Ruda\current\ruda.exe" "%1""#))
    );
}

#[test]
fn uninstall_removes_the_scheme_key() {
    let cmds = registry_uninstall();
    assert_eq!(
        cmds,
        vec![args(&["delete", r"HKCU\Software\Classes\ruda", "/f"])]
    );
}
