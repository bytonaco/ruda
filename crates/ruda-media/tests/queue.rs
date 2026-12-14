//! A Viewer's send queue over a congested `MemTransport` link: which
//! frames still in flight a newer frame resets.

use ruda_media::{FrameKind, MAX_RECOVERY_DEADLINE, Outgoing, SEND_DEADLINE, ViewerQueue};
use ruda_proto::EndpointId;
use ruda_transport::mem::{LinkConfig, MemConnection, MemNetwork};
use ruda_transport::{Connection, Transport};
use std::time::Duration;

const A: EndpointId = EndpointId([1; 32]);
const B: EndpointId = EndpointId([2; 32]);
const MS: Duration = Duration::from_millis(1);

/// A link that takes 10 ms per frame, so every frame sent at once is
/// still in flight when the next one is.
fn congested() -> (MemNetwork, MemConnection, MemConnection) {
    let net = MemNetwork::new(1);
    let mut a = net.endpoint(A);
    let mut b = net.endpoint(B);
    let link = LinkConfig {
        delay: MS,
        bandwidth: Some(100_000),
        ..LinkConfig::default()
    };
    net.set_link(A, B, link);
    let ca = a.connect(B, &b.relay_url()).unwrap();
    net.advance_to(MS);
    let cb = b.accept().unwrap();
    (net, ca, cb)
}

/// A 1000-byte video frame stream whose last byte is its id.
fn frame(frame_id: u64, kind: FrameKind) -> Outgoing {
    let mut bytes = vec![0; 1000];
    bytes[999] = frame_id as u8;
    Outgoing {
        idle_repeat: false,
        frame_id,
        bytes,
        kind,
        deadline: SEND_DEADLINE,
    }
}

/// Sends `frames` at once and returns the ids that arrive.
fn arrived(frames: &[(u64, FrameKind)]) -> (Vec<u64>, MemConnection) {
    let (net, mut ca, mut cb) = congested();
    let mut queue = ViewerQueue::new();
    for &(id, kind) in frames {
        queue.send(net.now(), frame(id, kind), &mut ca).unwrap();
    }
    net.advance_to(net.now() + 200 * MS);
    let ids = std::iter::from_fn(|| cb.recv_frame())
        .map(|f| u64::from(f[999]))
        .collect();
    (ids, ca)
}

#[test]
fn a_newer_frame_resets_an_enhancement_frame_in_flight() {
    let (ids, ca) = arrived(&[
        (0, FrameKind::Base),
        (1, FrameKind::Enhancement),
        (2, FrameKind::Base),
    ]);
    assert_eq!(ids, [0, 2]);
    assert_eq!(ca.stats().superseded, 1);
    // Not a deadline miss: rate control and the layer policy ignore it.
    assert_eq!(ca.stats().resets, 0);
}

#[test]
fn a_newer_delta_never_resets_a_base_frame() {
    let (ids, _) = arrived(&[
        (0, FrameKind::Base),
        (1, FrameKind::Base),
        (2, FrameKind::Enhancement),
    ]);
    assert_eq!(ids, [0, 1, 2]);
}

#[test]
fn an_idr_replaces_every_frame_in_flight() {
    let (ids, ca) = arrived(&[
        (0, FrameKind::Keyframe),
        (1, FrameKind::Base),
        (2, FrameKind::Enhancement),
        (3, FrameKind::Keyframe),
    ]);
    assert_eq!(ids, [3]);
    assert_eq!(ca.stats().superseded, 3);
}

#[test]
fn an_ltr_p_frame_replaces_deltas_but_not_an_idr() {
    let (ids, _) = arrived(&[
        (0, FrameKind::Keyframe),
        (1, FrameKind::Base),
        (2, FrameKind::LtrRecovery),
    ]);
    assert_eq!(ids, [0, 2]);
}

#[test]
fn a_probe_neither_resets_nor_is_reset() {
    let (ids, _) = arrived(&[
        (0, FrameKind::Enhancement),
        (1, FrameKind::Probe),
        (2, FrameKind::Keyframe),
    ]);
    // The keyframe goes first on priority; the probe still arrives.
    assert_eq!(ids, [2, 1]);
}

#[test]
fn delivered_frames_are_not_reset_or_counted() {
    let (net, mut ca, mut cb) = congested();
    let mut queue = ViewerQueue::new();
    queue
        .send(net.now(), frame(0, FrameKind::Enhancement), &mut ca)
        .unwrap();
    net.advance_to(net.now() + 50 * MS);
    queue
        .send(net.now(), frame(1, FrameKind::Keyframe), &mut ca)
        .unwrap();
    net.advance_to(net.now() + 50 * MS);
    assert_eq!(std::iter::from_fn(|| cb.recv_frame()).count(), 2);
    assert_eq!(ca.stats().superseded, 0);
}

/// A 316 KB frame, as an IDR of a complex picture at 5 Mbps.
const LARGE: usize = 316_000;
const FIVE_MBPS: u32 = 5_000_000;

#[test]
fn a_large_idr_or_ltr_p_frame_gets_the_time_its_size_needs() {
    // 0.506 s on the wire at 5 Mbps; with half again and a 40 ms round
    // trip, 0.8 s.
    for kind in [FrameKind::Keyframe, FrameKind::LtrRecovery] {
        let d = kind.deadline(LARGE, FIVE_MBPS, 40 * MS);
        assert!(d > 750 * MS && d < 850 * MS, "{kind:?}: {d:?}");
    }
}

#[test]
fn deltas_keep_the_send_deadline_whatever_their_size() {
    for kind in [FrameKind::Base, FrameKind::Enhancement, FrameKind::Probe] {
        assert_eq!(kind.deadline(LARGE, FIVE_MBPS, 40 * MS), SEND_DEADLINE);
    }
}

#[test]
fn a_small_idr_keeps_the_send_deadline_and_a_huge_one_is_capped() {
    assert_eq!(
        FrameKind::Keyframe.deadline(20_000, FIVE_MBPS, 40 * MS),
        SEND_DEADLINE
    );
    assert_eq!(
        FrameKind::Keyframe.deadline(LARGE, 1_000_000, 40 * MS),
        MAX_RECOVERY_DEADLINE
    );
}

#[test]
fn a_base_frame_behind_a_large_idr_is_not_reset_while_it_waits() {
    for kind in [FrameKind::Keyframe, FrameKind::LtrRecovery] {
        // 50 KB at 100 KB/s: half a second ahead of the base frame.
        let (net, mut ca, mut cb) = congested();
        let mut queue = ViewerQueue::new();
        let mut large = frame(0, kind);
        large.bytes = vec![0; 50_000];
        large.deadline = MAX_RECOVERY_DEADLINE;
        queue.send(net.now(), large, &mut ca).unwrap();
        queue
            .send(net.now(), frame(1, FrameKind::Base), &mut ca)
            .unwrap();
        net.advance_to(net.now() + 600 * MS);
        assert_eq!(
            std::iter::from_fn(|| cb.recv_frame()).count(),
            2,
            "{kind:?}"
        );
        assert_eq!(ca.stats().resets, 0);
    }
}
