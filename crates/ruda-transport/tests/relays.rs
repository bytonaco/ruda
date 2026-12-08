//! Relay and connection settings (#61). Loopback only: iroh's in-process
//! relay, no n0 network, address lookup off.

use iroh::endpoint::{PortmapperConfig, presets};
use iroh::tls::CaTlsConfig;
use iroh::{Endpoint, RelayMap, RelayUrl};
use ruda_transport::iroh::{CONNECT_TIMEOUT, IrohTransport, Relays, Settings, quic_config};
use ruda_transport::{CloseReason, Connection, Transport};
use std::time::{Duration, Instant};

struct Relay {
    map: RelayMap,
    url: RelayUrl,
    _server: Box<dyn std::any::Any + Send>,
}

async fn relay() -> Relay {
    let (map, url, server) = iroh::test_utils::run_relay_server().await.unwrap();
    Relay {
        map,
        url,
        _server: Box::new(server),
    }
}

/// A test endpoint built the way the app builds its own, minus n0's
/// address lookup.
fn builder(settings: &Settings) -> iroh::endpoint::Builder {
    Endpoint::builder(presets::Minimal)
        .relay_mode(settings.relay_mode())
        .ca_tls_config(CaTlsConfig::insecure_skip_verify())
        .portmapper_config(settings.portmapper_config())
        .transport_config(quic_config())
}

fn own(url: &RelayUrl) -> Settings {
    Settings {
        relays: Relays::Custom(vec![url.clone()]),
        portmapper: false,
    }
}

#[test]
fn the_portmapper_toggle_maps_to_the_endpoint_config() {
    let on = Settings::default();
    assert!(!format!("{:?}", on.portmapper_config()).contains("Disabled"));
    let off = Settings {
        portmapper: false,
        ..Settings::default()
    };
    assert!(format!("{:?}", off.portmapper_config()).contains("Disabled"));
    assert!(matches!(
        off.portmapper_config(),
        PortmapperConfig::Disabled
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn own_relays_replace_the_defaults_as_the_home_relay() {
    let relay = relay().await;
    let ep = builder(&own(&relay.url)).bind().await.unwrap();
    ep.online().await;
    let t = IrohTransport::from_endpoint(ep).with_custom_relays(true);
    assert_eq!(t.relay_url(), relay.url.to_string());
    assert!(!t.relay_unreachable());
    // Only the user's Relay is in the map.
    assert_eq!(relay.map.urls::<Vec<_>>().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_own_relay_is_reported_with_no_fallback() {
    let dead: RelayUrl = "http://127.0.0.1:1".parse().unwrap();
    let ep = builder(&own(&dead)).bind().await.unwrap();
    let t = IrohTransport::from_endpoint(ep).with_custom_relays(true);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(t.relay_url(), "");
    assert!(t.relay_unreachable());
    // Default relays do not count as "your relay".
    let t = t.with_custom_relays(false);
    assert!(!t.relay_unreachable());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dial_that_cannot_reach_the_peer_gives_up_by_the_connect_timeout() {
    let relay = relay().await;
    let gone = {
        let ep = builder(&own(&relay.url)).bind().await.unwrap();
        let t = IrohTransport::from_endpoint(ep);
        let id = t.local_id();
        t.endpoint().close().await;
        id
    };
    let ep = builder(&own(&relay.url)).bind().await.unwrap();
    let mut a = IrohTransport::from_endpoint(ep).with_connect_timeout(Duration::from_millis(1500));
    // A Relay nobody listens on, and no address lookup to fall back to.
    let started = Instant::now();
    let conn = a.connect(gone, "http://127.0.0.1:1").unwrap();
    loop {
        if let Some(reason) = conn.close_reason() {
            assert_eq!(reason, CloseReason::Lost);
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "never gave up");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn the_default_connect_timeout_is_15_seconds() {
    assert_eq!(CONNECT_TIMEOUT, Duration::from_secs(15));
}
