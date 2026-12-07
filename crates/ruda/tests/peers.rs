//! The Known Peers store: one record per EndpointId, kept on disk.

use ruda::avatar;
use ruda::peers::{KnownPeers, display_name, format_date};
use ruda_proto::EndpointId;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const BIA: EndpointId = EndpointId([2; 32]);
const CAIO: EndpointId = EndpointId([3; 32]);

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ruda-peers-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn day(n: u64) -> impl Fn() -> u64 + Send + 'static {
    move || n
}

#[test]
fn a_recorded_peer_has_its_latest_profile_and_day() {
    let mut peers = KnownPeers::new(day(20_000));
    peers.record(BIA, "Bia", None);
    let bia = peers.get(&BIA).unwrap();
    assert_eq!(bia.name, "Bia");
    assert_eq!(bia.avatar, None);
    assert_eq!(bia.nickname, None);
    assert_eq!(bia.last_seen, 20_000);
    assert!(peers.get(&CAIO).is_none());
}

#[test]
fn a_newer_receipt_overwrites_without_history() {
    let today = Arc::new(AtomicU64::new(10));
    let t = today.clone();
    let mut peers = KnownPeers::new(move || t.load(Ordering::Relaxed));
    let first = avatar::solid([200, 10, 10]);
    let second = avatar::solid([10, 10, 200]);
    peers.record(BIA, "Bia", Some(&first));
    today.store(11, Ordering::Relaxed);
    peers.record(BIA, "Beatriz", Some(&second));
    assert_eq!(peers.iter().count(), 1);
    let bia = peers.get(&BIA).unwrap();
    assert_eq!(bia.name, "Beatriz");
    assert_eq!(bia.avatar.as_deref(), Some(&second[..]));
    assert_eq!(bia.last_seen, 11);
}

#[test]
fn a_receipt_without_an_avatar_keeps_the_one_we_have() {
    let mut peers = KnownPeers::new(day(1));
    let jpeg = avatar::solid([1, 2, 3]);
    peers.record(BIA, "Bia", Some(&jpeg));
    peers.record(BIA, "Bia", None);
    assert_eq!(peers.get(&BIA).unwrap().avatar.as_deref(), Some(&jpeg[..]));
}

#[test]
fn a_nameless_receipt_is_ignored() {
    let mut peers = KnownPeers::new(day(1));
    peers.record(BIA, "", None);
    assert!(peers.get(&BIA).is_none());
}

#[test]
fn a_nickname_survives_new_receipts_and_can_be_cleared() {
    let mut peers = KnownPeers::new(day(1));
    peers.record(BIA, "Bia", None);
    assert!(peers.set_nickname(BIA, "  Bibi \n"));
    peers.record(BIA, "Beatriz", None);
    assert_eq!(peers.get(&BIA).unwrap().nickname.as_deref(), Some("Bibi"));
    assert!(peers.set_nickname(BIA, "  "));
    assert_eq!(peers.get(&BIA).unwrap().nickname, None);
}

#[test]
fn only_a_known_peer_can_get_a_nickname() {
    let mut peers = KnownPeers::new(day(1));
    assert!(!peers.set_nickname(CAIO, "Cai"));
    assert!(peers.get(&CAIO).is_none());
}

#[test]
fn forget_deletes_the_record_and_its_avatar_file() {
    let dir = temp_dir("forget");
    let mut peers = KnownPeers::open(dir.clone(), day(5));
    peers.record(BIA, "Bia", Some(&avatar::solid([9, 9, 9])));
    peers.record(CAIO, "Caio", None);
    assert!(std::fs::read_dir(&dir).unwrap().count() >= 3);
    peers.forget(&BIA);
    assert!(peers.get(&BIA).is_none());
    assert!(peers.get(&CAIO).is_some());
    let reopened = KnownPeers::open(dir.clone(), day(5));
    assert!(reopened.get(&BIA).is_none());
    assert!(reopened.get(&CAIO).is_some());
    // Only Caio's one record file is left.
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn records_come_back_after_a_restart() {
    let dir = temp_dir("restart");
    let jpeg = avatar::solid([40, 50, 60]);
    {
        let mut peers = KnownPeers::open(dir.clone(), day(7));
        peers.record(BIA, "Bia", Some(&jpeg));
        peers.set_nickname(BIA, "Bibi");
    }
    let peers = KnownPeers::open(dir.clone(), day(9));
    let bia = peers.get(&BIA).unwrap();
    assert_eq!(bia.name, "Bia");
    assert_eq!(bia.nickname.as_deref(), Some("Bibi"));
    assert_eq!(bia.avatar.as_deref(), Some(&jpeg[..]));
    assert_eq!(bia.last_seen, 7);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn there_is_no_cap() {
    let mut peers = KnownPeers::new(day(1));
    for n in 0..300u16 {
        let mut id = [0u8; 32];
        id[..2].copy_from_slice(&n.to_be_bytes());
        peers.record(EndpointId(id), "Peer", None);
    }
    assert_eq!(peers.iter().count(), 300);
}

#[test]
fn display_name_joins_nickname_and_profile_name_only_when_they_differ() {
    assert_eq!(display_name(Some("Bibi"), "Bia"), "Bibi (Bia)");
    assert_eq!(display_name(Some("Bia"), "Bia"), "Bia");
    assert_eq!(display_name(None, "Bia"), "Bia");
}

#[test]
fn dates_read_as_iso() {
    assert_eq!(format_date(0), "1970-01-01");
    assert_eq!(format_date(19_723), "2024-01-01");
    assert_eq!(format_date(20_508), "2026-02-24");
}
