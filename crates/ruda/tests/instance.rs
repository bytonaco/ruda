//! One Rudá per device: a second launch hands its `ruda://` link to the
//! running one and exits, so one Device Identity is never in two Rooms.

use ruda::instance::{self, Claim};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ruda-instance-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn a_second_launch_hands_its_link_to_the_first() {
    let dir = temp_dir("link");
    let Claim::First(first) = instance::claim(&dir).unwrap() else {
        panic!("nothing else is running");
    };
    let (tx, rx) = mpsc::channel();
    first.listen(move |link| {
        let _ = tx.send(link);
    });
    let Claim::Running(running) = instance::claim(&dir).unwrap() else {
        panic!("the first launch still runs");
    };
    running.hand_over(Some("ruda://join/abc")).unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        Some("ruda://join/abc".to_string())
    );
}

#[test]
fn a_second_launch_without_a_link_only_brings_the_first_forward() {
    let dir = temp_dir("plain");
    let Claim::First(first) = instance::claim(&dir).unwrap() else {
        panic!("nothing else is running");
    };
    let (tx, rx) = mpsc::channel();
    first.listen(move |link| {
        let _ = tx.send(link);
    });
    let Claim::Running(running) = instance::claim(&dir).unwrap() else {
        panic!("the first launch still runs");
    };
    running.hand_over(None).unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), None);
}

#[test]
fn text_that_is_not_a_link_is_not_handed_on() {
    let dir = temp_dir("junk");
    let Claim::First(first) = instance::claim(&dir).unwrap() else {
        panic!("nothing else is running");
    };
    let (tx, rx) = mpsc::channel();
    first.listen(move |link| {
        let _ = tx.send(link);
    });
    let Claim::Running(running) = instance::claim(&dir).unwrap() else {
        panic!("the first launch still runs");
    };
    running.hand_over(Some("https://example.com")).unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), None);
}

#[test]
fn once_the_first_exits_the_next_launch_is_first() {
    let dir = temp_dir("exit");
    let first = instance::claim(&dir).unwrap();
    assert!(matches!(first, Claim::First(_)));
    drop(first);
    assert!(matches!(instance::claim(&dir).unwrap(), Claim::First(_)));
}
