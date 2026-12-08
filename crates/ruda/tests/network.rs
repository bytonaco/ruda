//! Connection settings: own Relays and the portmapper toggle, kept on this
//! device.

use ruda::network::{Connection, parse_relays};
use ruda_transport::iroh::Relays;

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("ruda-net-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn urls_split_on_whitespace_and_commas_and_blank_means_the_defaults() {
    assert_eq!(parse_relays(""), Ok(vec![]));
    assert_eq!(parse_relays("  \n "), Ok(vec![]));
    let two = parse_relays("https://r1.example, https://r2.example\nhttp://10.0.0.5:3340").unwrap();
    assert_eq!(two.len(), 3);
    assert_eq!(two[0].to_string(), "https://r1.example/");
}

#[test]
fn only_http_and_https_urls_are_accepted() {
    assert!(parse_relays("ftp://r.example").is_err());
    assert!(parse_relays("not a url").is_err());
    assert!(parse_relays("https://ok.example javascript:1").is_err());
}

#[test]
fn defaults_are_n0_relays_with_the_portmapper_on() {
    let c = Connection::default();
    assert!(c.portmapper);
    let s = c.to_settings();
    assert_eq!(s.relays, Relays::N0);
    assert!(s.portmapper);
}

#[test]
fn own_relays_replace_the_defaults() {
    let c = Connection {
        relays: parse_relays("https://r.example").unwrap(),
        portmapper: false,
    };
    let s = c.to_settings();
    assert!(matches!(&s.relays, Relays::Custom(urls) if urls.len() == 1));
    assert!(!s.portmapper);
}

#[test]
fn settings_survive_a_restart_and_a_damaged_file_means_defaults() {
    let d = dir("keep");
    let profile = d.join("profile-name");
    assert_eq!(Connection::load(&profile), Connection::default());
    let c = Connection {
        relays: parse_relays("https://a.example https://b.example").unwrap(),
        portmapper: false,
    };
    c.save(&profile).unwrap();
    assert_eq!(Connection::load(&profile), c);
    std::fs::write(d.join("connection"), b"relay=nonsense\nportmapper=maybe\n").unwrap();
    assert_eq!(Connection::load(&profile), Connection::default());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn text_round_trips_through_the_settings_field() {
    let c = Connection {
        relays: parse_relays("https://a.example https://b.example").unwrap(),
        portmapper: true,
    };
    assert_eq!(parse_relays(&c.relays_text()), Ok(c.relays.clone()));
}
