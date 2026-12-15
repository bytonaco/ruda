use ruda_proto::{CloseCode, EndpointId};
use ruda_transport::mem::{LinkConfig, MemConnection, MemNetwork};
use ruda_transport::{
    CloseReason, Connection, Error, IDLE_TIMEOUT, KEEP_ALIVE, Path, Priority, Transport,
};
use std::time::Duration;

const A: EndpointId = EndpointId([1; 32]);
const B: EndpointId = EndpointId([2; 32]);

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// A dials B over a link with `link`; returns (A side, B side).
fn pair(link: LinkConfig) -> (MemNetwork, MemConnection, MemConnection) {
    let net = MemNetwork::new(7);
    let mut a = net.endpoint(A);
    let mut b = net.endpoint(B);
    net.set_link(A, B, link);
    let relay = b.relay_url();
    let ca = a.connect(B, &relay).unwrap();
    assert!(b.accept().is_none(), "handshake takes one link delay");
    net.advance_to(net.now() + link.delay);
    let cb = b.accept().expect("incoming connection");
    (net, ca, cb)
}

fn link(delay_ms: u64) -> LinkConfig {
    LinkConfig {
        delay: ms(delay_ms),
        ..LinkConfig::default()
    }
}

#[test]
fn accepted_connection_knows_the_dialer() {
    let (_net, ca, cb) = pair(link(10));
    assert_eq!(cb.remote_id(), A);
    assert_eq!(ca.remote_id(), B);
    assert_eq!(cb.remote_relay_url(), MemNetwork::relay_url_of(A));
}

#[test]
fn control_is_ordered_and_arrives_after_the_link_delay() {
    let (net, mut ca, mut cb) = pair(link(10));
    ca.send_control(b"one").unwrap();
    net.set_link(A, B, link(1));
    ca.send_control(b"two").unwrap();
    net.advance_to(net.now() + ms(9));
    assert_eq!(cb.recv_control(), None);
    net.advance_to(net.now() + ms(1));
    assert_eq!(cb.recv_control().as_deref(), Some(&b"one"[..]));
    assert_eq!(cb.recv_control().as_deref(), Some(&b"two"[..]));
}

#[test]
fn close_reaches_the_peer_with_its_code() {
    let (net, mut ca, mut cb) = pair(link(10));
    ca.send_control(b"bye").unwrap();
    ca.close(CloseCode::Declined);
    assert_eq!(
        ca.close_reason(),
        Some(CloseReason::Closed(CloseCode::Declined))
    );
    assert_eq!(ca.send_control(b"x"), Err(Error::Closed));
    net.advance_to(net.now() + ms(10));
    assert_eq!(cb.recv_control().as_deref(), Some(&b"bye"[..]));
    assert_eq!(
        cb.close_reason(),
        Some(CloseReason::Closed(CloseCode::Declined))
    );
}

#[test]
fn connecting_to_an_unknown_peer_fails() {
    let net = MemNetwork::new(1);
    let mut a = net.endpoint(A);
    assert_eq!(
        a.connect(B, "mem://nowhere").err(),
        Some(Error::Unreachable)
    );
}

#[test]
fn frames_take_bandwidth_and_delay() {
    // 1000 bytes at 100 kB/s = 10 ms on the wire, plus 5 ms delay.
    let (net, mut ca, mut cb) = pair(LinkConfig {
        delay: ms(5),
        bandwidth: Some(100_000),
        ..LinkConfig::default()
    });
    ca.send_frame(vec![0; 1000], Priority::Base, ms(100))
        .unwrap();
    net.advance_to(net.now() + ms(14));
    assert_eq!(cb.recv_frame(), None);
    net.advance_to(net.now() + ms(1));
    assert_eq!(cb.recv_frame().map(|f| f.len()), Some(1000));
    assert_eq!(ca.stats().delivered_bytes, 1000);
}

#[test]
fn a_frame_reports_when_its_first_and_last_bytes_arrived() {
    // 1000 bytes at 100 kB/s: the first byte lands after the 5 ms delay,
    // the last 10 ms of wire time later.
    let (net, mut ca, mut cb) = pair(LinkConfig {
        delay: ms(5),
        bandwidth: Some(100_000),
        ..LinkConfig::default()
    });
    ca.send_frame(vec![0; 1000], Priority::Base, ms(100))
        .unwrap();
    net.advance_to(net.now() + ms(20));
    let got = cb.recv_frame_timed().unwrap();
    assert_eq!(got.bytes.len(), 1000);
    assert_eq!((got.first_byte_ago, got.last_byte_ago), (ms(15), ms(5)));
}

#[test]
fn a_frame_queued_behind_another_starts_arriving_when_its_turn_comes() {
    // Both are sent at once; the second waits 10 ms for the first.
    let (net, mut ca, mut cb) = pair(LinkConfig {
        delay: ms(5),
        bandwidth: Some(100_000),
        ..LinkConfig::default()
    });
    ca.send_frame(vec![0; 1000], Priority::Base, ms(100))
        .unwrap();
    ca.send_frame(vec![1; 500], Priority::Base, ms(100))
        .unwrap();
    net.advance_to(net.now() + ms(30));
    let first = cb.recv_frame_timed().unwrap();
    let second = cb.recv_frame_timed().unwrap();
    assert_eq!(
        (first.first_byte_ago, first.last_byte_ago),
        (ms(25), ms(15))
    );
    assert_eq!(
        (second.first_byte_ago, second.last_byte_ago),
        (ms(15), ms(10))
    );
}

#[test]
fn on_an_unlimited_link_first_and_last_bytes_arrive_together() {
    let (net, mut ca, mut cb) = pair(link(3));
    ca.send_frame(vec![0; 1000], Priority::Base, ms(100))
        .unwrap();
    net.advance_to(net.now() + ms(10));
    let got = cb.recv_frame_timed().unwrap();
    assert_eq!((got.first_byte_ago, got.last_byte_ago), (ms(7), ms(7)));
}

#[test]
fn higher_priority_frames_go_first() {
    let (net, mut ca, mut cb) = pair(LinkConfig {
        delay: ms(1),
        bandwidth: Some(100_000),
        ..LinkConfig::default()
    });
    ca.send_frame(vec![0; 100], Priority::Base, ms(500))
        .unwrap();
    ca.send_frame(vec![1; 100], Priority::Enhancement, ms(500))
        .unwrap();
    ca.send_frame(vec![2; 100], Priority::Keyframe, ms(500))
        .unwrap();
    net.advance_to(net.now() + ms(100));
    let order: Vec<u8> = std::iter::from_fn(|| cb.recv_frame())
        .map(|f| f[0])
        .collect();
    assert_eq!(order, [2, 0, 1]);
}

#[test]
fn a_higher_priority_frame_overtakes_one_on_the_wire() {
    // 1000 bytes at 100 kB/s take 10 ms; the keyframe's 100 take 1 ms.
    let (net, mut ca, mut cb) = pair(LinkConfig {
        delay: ms(1),
        bandwidth: Some(100_000),
        ..LinkConfig::default()
    });
    let start = net.now();
    ca.send_frame(vec![0; 1000], Priority::Base, ms(500))
        .unwrap();
    net.advance_to(start + ms(2));
    ca.send_frame(vec![1; 100], Priority::Keyframe, ms(500))
        .unwrap();
    net.advance_to(start + ms(4));
    assert_eq!(cb.recv_frame().map(|f| f[0]), Some(1));
    net.advance_to(start + ms(11));
    assert_eq!(cb.recv_frame(), None);
    net.advance_to(start + ms(12));
    assert_eq!(cb.recv_frame().map(|f| f[0]), Some(0));
}

#[test]
fn frames_of_one_priority_finish_oldest_first() {
    // Round-robin would finish the small frame first; oldest-first sends
    // the large one whole before it.
    let (net, mut ca, mut cb) = pair(LinkConfig {
        delay: ms(1),
        bandwidth: Some(100_000),
        ..LinkConfig::default()
    });
    let start = net.now();
    ca.send_frame(vec![0; 1000], Priority::Base, ms(500))
        .unwrap();
    net.advance_to(start + ms(2));
    ca.send_frame(vec![1; 100], Priority::Base, ms(500))
        .unwrap();
    net.advance_to(start + ms(11));
    assert_eq!(cb.recv_frame().map(|f| f[0]), Some(0));
    assert_eq!(cb.recv_frame(), None);
    net.advance_to(start + ms(12));
    assert_eq!(cb.recv_frame().map(|f| f[0]), Some(1));
}

#[test]
fn frames_past_their_deadline_are_reset() {
    let (net, mut ca, mut cb) = pair(LinkConfig {
        delay: ms(5),
        bandwidth: Some(100_000),
        ..LinkConfig::default()
    });
    // 10 ms on the wire + 5 ms delay misses a 12 ms deadline.
    ca.send_frame(vec![0; 1000], Priority::Base, ms(12))
        .unwrap();
    net.advance_to(net.now() + ms(100));
    assert_eq!(cb.recv_frame(), None);
    assert_eq!(ca.stats().resets, 1);
    assert_eq!(ca.stats().delivered_bytes, 0);
}

#[test]
fn a_superseded_frame_can_be_reset() {
    let (net, mut ca, mut cb) = pair(LinkConfig {
        delay: ms(5),
        bandwidth: Some(10_000),
        ..LinkConfig::default()
    });
    ca.send_frame(vec![0; 100], Priority::Base, ms(500))
        .unwrap();
    let stale = ca
        .send_frame(vec![1; 100], Priority::Base, ms(500))
        .unwrap();
    ca.reset_frame(stale);
    net.advance_to(net.now() + ms(500));
    let got: Vec<u8> = std::iter::from_fn(|| cb.recv_frame())
        .map(|f| f[0])
        .collect();
    assert_eq!(got, [0]);
    // Not a deadline miss: rate control must not read it as congestion.
    assert_eq!(ca.stats().resets, 0);
    assert_eq!(ca.stats().superseded, 1);
}

#[test]
fn a_frame_whose_bytes_all_left_still_arrives_when_reset() {
    // Its last byte is on the wire after 1 ms; the link takes 40 ms.
    let (net, mut ca, mut cb) = pair(LinkConfig {
        delay: ms(40),
        bandwidth: Some(100_000),
        ..LinkConfig::default()
    });
    let id = ca
        .send_frame(vec![0; 100], Priority::Enhancement, ms(500))
        .unwrap();
    net.advance_to(net.now() + ms(10));
    ca.reset_frame(id);
    net.advance_to(net.now() + ms(40));
    assert!(cb.recv_frame().is_some());
    assert_eq!(ca.stats().superseded, 0);
}

#[test]
fn resetting_a_delivered_frame_counts_nothing() {
    let (net, mut ca, mut cb) = pair(link(1));
    let id = ca
        .send_frame(vec![0; 100], Priority::Enhancement, ms(500))
        .unwrap();
    net.advance_to(net.now() + ms(5));
    assert!(cb.recv_frame().is_some());
    ca.reset_frame(id);
    assert_eq!(ca.stats().superseded, 0);
    assert_eq!(ca.stats().resets, 0);
}

#[test]
fn datagrams_follow_the_programmed_loss() {
    let (net, mut ca, mut cb) = pair(link(1));
    for _ in 0..10 {
        ca.send_datagram(vec![0; 10]).unwrap();
    }
    net.set_link(
        A,
        B,
        LinkConfig {
            delay: ms(1),
            loss: 1.0,
            ..LinkConfig::default()
        },
    );
    for _ in 0..10 {
        ca.send_datagram(vec![1; 10]).unwrap();
    }
    net.advance_to(net.now() + ms(5));
    let got: Vec<_> = std::iter::from_fn(|| cb.recv_datagram()).collect();
    assert_eq!(got, vec![vec![0; 10]; 10]);
}

#[test]
fn stats_report_rtt_and_path() {
    let (net, ca, cb) = pair(LinkConfig {
        delay: ms(20),
        path: Path::Relayed,
        ..LinkConfig::default()
    });
    assert_eq!(ca.stats().rtt, ms(40));
    assert_eq!(cb.stats().path, Path::Relayed);
    net.set_link(A, B, link(3));
    assert_eq!(ca.stats().path, Path::Direct);
}

#[test]
fn a_brief_drop_delivers_late_and_keeps_the_connection() {
    let (net, mut ca, mut cb) = pair(link(10));
    net.set_down(A, B, true);
    ca.send_control(b"held").unwrap();
    net.advance_to(net.now() + IDLE_TIMEOUT - ms(1));
    assert_eq!(cb.recv_control(), None);
    net.set_down(A, B, false);
    net.advance_to(net.now() + ms(10));
    assert_eq!(cb.recv_control().as_deref(), Some(&b"held"[..]));
    assert_eq!(ca.close_reason(), None);
    assert_eq!(cb.close_reason(), None);
}

#[test]
fn a_drop_past_the_idle_timeout_loses_the_connection_on_both_sides() {
    let (net, ca, cb) = pair(link(10));
    net.set_down(A, B, true);
    net.advance_to(net.now() + IDLE_TIMEOUT);
    assert_eq!(ca.close_reason(), Some(CloseReason::Lost));
    assert_eq!(cb.close_reason(), Some(CloseReason::Lost));
}

#[test]
fn dialing_over_a_down_link_is_lost_and_never_accepted() {
    let net = MemNetwork::new(7);
    let mut a = net.endpoint(A);
    let mut b = net.endpoint(B);
    net.set_link(A, B, link(10));
    net.set_down(A, B, true);
    let ca = a.connect(B, &b.relay_url()).unwrap();
    net.advance_to(net.now() + ms(20));
    assert_eq!(ca.close_reason(), Some(CloseReason::Lost));
    assert!(b.accept().is_none());
}

#[test]
fn keep_alive_and_idle_timeout_follow_the_failure_decision() {
    assert_eq!(KEEP_ALIVE, Duration::from_secs(2));
    assert_eq!(IDLE_TIMEOUT, Duration::from_secs(10));
}

fn avatar(len: usize) -> Vec<u8> {
    let mut bytes = vec![0; len];
    bytes[0] = ruda_proto::STREAM_AVATAR as u8;
    bytes
}

#[test]
fn oversize_items_are_dropped_like_over_iroh() {
    let (net, mut ca, mut cb) = pair(link(5));
    ca.send_frame(avatar(ruda_proto::MAX_AVATAR + 1), Priority::Base, ms(100))
        .unwrap();
    ca.send_frame(avatar(ruda_proto::MAX_AVATAR), Priority::Base, ms(100))
        .unwrap();
    ca.send_datagram(vec![0; ruda_proto::MAX_DATAGRAM + 1])
        .unwrap();
    ca.send_datagram(vec![0; ruda_proto::MAX_DATAGRAM]).unwrap();
    net.advance_to(net.now() + ms(50));
    assert_eq!(
        cb.recv_frame().map(|f| f.len()),
        Some(ruda_proto::MAX_AVATAR)
    );
    assert_eq!(cb.recv_frame(), None);
    assert_eq!(
        cb.recv_datagram().map(|d| d.len()),
        Some(ruda_proto::MAX_DATAGRAM)
    );
    assert_eq!(cb.recv_datagram(), None);
    assert_eq!(cb.close_reason(), None);
}

#[test]
fn repeated_breaches_close_with_internal_error() {
    let (net, mut ca, mut cb) = pair(link(5));
    for _ in 0..ruda_proto::CLOSE_AFTER_BREACHES {
        ca.send_datagram(vec![0; ruda_proto::MAX_DATAGRAM + 1])
            .unwrap();
    }
    net.advance_to(net.now() + ms(10));
    while cb.recv_datagram().is_some() {}
    assert_eq!(
        cb.close_reason(),
        Some(CloseReason::Closed(CloseCode::InternalError))
    );
    net.advance_to(net.now() + ms(10));
    assert_eq!(
        ca.close_reason(),
        Some(CloseReason::Closed(CloseCode::InternalError))
    );
}
