//! The iroh transport against iroh's in-process test relay: loopback only,
//! no n0 network, address lookup and portmapper off.

use iroh::endpoint::{PortmapperConfig, presets};
use iroh::tls::CaTlsConfig;
use iroh::{Endpoint, RelayMap, RelayMode, RelayUrl};
use ruda_proto::{
    CLOSE_AFTER_BREACHES, Caps, CloseCode, ControlMessage, EndpointId, FrameDecoder, Hello,
    HelloKind, Incompatible, InviteToken, MAX_AVATAR, PROTO, Profile, ProtoVersion, RoomId,
    encode_frame,
};
use ruda_room::{
    Command, JoinEvent, JoinState, Joiner, OwnerConfig, OwnerEvent, OwnerRoom, Remote,
};
use ruda_transport::iroh::{ALPN, IrohConnection, IrohTransport, quic_config};
use ruda_transport::{CloseReason, Connection, Path, Priority, Transport};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(20);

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

/// A test endpoint: in-process relay only, no address lookup, no portmapper.
fn builder(relay: &Relay) -> iroh::endpoint::Builder {
    Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Custom(relay.map.clone()))
        .ca_tls_config(CaTlsConfig::insecure_skip_verify())
        .portmapper_config(PortmapperConfig::Disabled)
        .transport_config(quic_config())
}

async fn transport(relay: &Relay) -> IrohTransport {
    transport_from(builder(relay)).await
}

async fn transport_from(builder: iroh::endpoint::Builder) -> IrohTransport {
    let ep = builder.bind().await.unwrap();
    ep.online().await;
    IrohTransport::from_endpoint(ep)
}

/// Polls `f` every few ms until it returns `Some`, or panics after `LIMIT`.
async fn wait<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(start.elapsed() < LIMIT, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Dials `b` from `a`; returns both ends once each has seen a control chunk.
async fn pair(a: &mut IrohTransport, b: &mut IrohTransport) -> (IrohConnection, IrohConnection) {
    let mut ca = a.connect(b.local_id(), &b.relay_url()).unwrap();
    ca.send_control(b"hi").unwrap();
    let mut cb = wait("accept", || b.accept()).await;
    assert_eq!(wait("dialer hi", || cb.recv_control()).await, b"hi");
    cb.send_control(b"yo").unwrap();
    assert_eq!(wait("acceptor yo", || ca.recv_control()).await, b"yo");
    (ca, cb)
}

/// Drives one Room state machine over a transport, like `ruda-sim` does.
enum Role {
    Owner(Box<OwnerRoom>),
    Joiner(Box<Joiner>),
}

struct Peer {
    transport: IrohTransport,
    role: Role,
    links: BTreeMap<EndpointId, (IrohConnection, FrameDecoder)>,
    asked: Vec<EndpointId>,
    notices: Vec<(String, String)>,
}

impl Peer {
    fn poll(&mut self, now: Duration) {
        while let Some(conn) = self.transport.accept() {
            self.links
                .insert(conn.remote_id(), (conn, FrameDecoder::default()));
        }
        let ids: Vec<_> = self.links.keys().copied().collect();
        for id in ids {
            let (conn, dec) = self.links.get_mut(&id).unwrap();
            while let Some(bytes) = conn.recv_control() {
                dec.push(&bytes);
            }
            let relay_url = conn.remote_relay_url();
            let mut msgs = Vec::new();
            while let Some(msg) = dec.next_message().unwrap() {
                msgs.push(msg);
            }
            let closed = conn.close_reason();
            for msg in msgs {
                match &mut self.role {
                    Role::Owner(room) => {
                        if let ControlMessage::Hello(hello) = msg {
                            let from = Remote {
                                id,
                                relay_url: relay_url.clone(),
                            };
                            room.handle(now, OwnerEvent::Hello { from, hello });
                        }
                    }
                    Role::Joiner(j) => j.handle(JoinEvent::Received { from: id, msg }),
                }
            }
            if let Some(reason) = closed {
                self.links.remove(&id);
                match &mut self.role {
                    Role::Owner(room) => room.handle(now, OwnerEvent::Disconnected(id)),
                    Role::Joiner(j) => {
                        let code = match reason {
                            CloseReason::Closed(code) => Some(code),
                            CloseReason::Lost => None,
                        };
                        j.handle(JoinEvent::Closed { from: id, code });
                    }
                }
            }
        }
        self.flush();
    }

    fn flush(&mut self) {
        loop {
            let cmd = match &mut self.role {
                Role::Owner(room) => room.poll_command(),
                Role::Joiner(j) => j.poll_command(),
            };
            let Some(cmd) = cmd else { return };
            match cmd {
                Command::Connect { to, relay_url } => {
                    let conn = self.transport.connect(to, &relay_url).unwrap();
                    self.links.insert(to, (conn, FrameDecoder::default()));
                }
                Command::Send { to, msg } => {
                    if let Some((conn, _)) = self.links.get_mut(&to) {
                        let _ = conn.send_control(&encode_frame(&msg));
                    }
                }
                Command::Close { to, code } => {
                    if let Some((mut conn, _)) = self.links.remove(&to) {
                        conn.close(code);
                    }
                }
                Command::AskOwner { peer, .. } => self.asked.push(peer),
                Command::NotifyIncompatible {
                    name, app_version, ..
                } => {
                    self.notices
                        .push((name, ruda_proto::short_version(&app_version)));
                }
                Command::DropRequest { .. } | Command::SendAvatar { .. } | Command::Media(_) => {}
            }
        }
    }

    fn join_state(&self) -> &JoinState {
        match &self.role {
            Role::Joiner(j) => j.state(),
            Role::Owner(_) => panic!("not a joiner"),
        }
    }
}

fn owner(transport: IrohTransport) -> Peer {
    let room = OwnerRoom::new(OwnerConfig {
        id: transport.local_id(),
        relay_url: transport.relay_url(),
        profile: Profile { name: "Ana".into() },
        room_id: RoomId([3; 16]),
        token: InviteToken([4; 16]),
        app_version: "0.1.0".into(),
        caps: Caps::empty(),
    });
    Peer {
        transport,
        role: Role::Owner(Box::new(room)),
        links: BTreeMap::new(),
        asked: Vec::new(),
        notices: Vec::new(),
    }
}

fn joiner(transport: IrohTransport, owner: &Peer) -> Peer {
    let Role::Owner(room) = &owner.role else {
        panic!("not an owner")
    };
    let j = Joiner::new(
        room.invite(),
        Profile { name: "Bia".into() },
        "0.1.0".into(),
        Caps::empty(),
    );
    let mut peer = Peer {
        transport,
        role: Role::Joiner(Box::new(j)),
        links: BTreeMap::new(),
        asked: Vec::new(),
        notices: Vec::new(),
    };
    peer.flush();
    peer
}

async fn run_until(peers: &mut [&mut Peer], what: &str, cond: impl Fn(&[&mut Peer]) -> bool) {
    let start = Instant::now();
    while !cond(peers) {
        assert!(start.elapsed() < LIMIT, "timed out waiting for {what}");
        for p in peers.iter_mut() {
            p.poll(start.elapsed());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_peers_complete_admission_over_iroh() {
    let relay = relay().await;
    let mut ana = owner(transport(&relay).await);
    let mut bia = joiner(transport(&relay).await, &ana);
    let bia_id = bia.transport.local_id();

    run_until(&mut [&mut ana, &mut bia], "join request", |p| {
        p[0].asked.contains(&bia_id)
    })
    .await;
    if let Role::Owner(room) = &mut ana.role {
        room.handle(Duration::ZERO, OwnerEvent::Admit(bia_id));
    }
    ana.flush();
    run_until(&mut [&mut ana, &mut bia], "admission", |p| {
        matches!(p[1].join_state(), JoinState::Admitted(_))
    })
    .await;

    let JoinState::Admitted(roster) = bia.join_state() else {
        unreachable!()
    };
    let ids: Vec<_> = roster.members.iter().map(|m| m.endpoint_id).collect();
    assert_eq!(ids, [ana.transport.local_id(), bia_id]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn close_arrives_after_the_control_bytes_before_it() {
    let relay = relay().await;
    let (mut a, mut b) = (transport(&relay).await, transport(&relay).await);
    let (mut ca, mut cb) = pair(&mut a, &mut b).await;
    ca.send_control(b"bye").unwrap();
    ca.close(CloseCode::Declined);
    assert_eq!(ca.send_control(b"x"), Err(ruda_transport::Error::Closed));

    let reason = wait("close", || cb.close_reason()).await;
    assert_eq!(reason, CloseReason::Closed(CloseCode::Declined));
    assert_eq!(cb.recv_control().as_deref(), Some(&b"bye"[..]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frame_reports_when_its_first_and_last_bytes_arrived() {
    let relay = relay().await;
    let (mut a, mut b) = (transport(&relay).await, transport(&relay).await);
    let (mut ca, mut cb) = pair(&mut a, &mut b).await;

    // Big enough to take many packets, even on loopback.
    let sent = Instant::now();
    ca.send_frame(vec![7; 3_000_000], Priority::Base, Duration::from_secs(10))
        .unwrap();
    let got = wait("frame", || cb.recv_frame_timed()).await;
    let now = Instant::now();
    assert_eq!(got.bytes.len(), 3_000_000);
    // Stamped as the bytes arrived, not when the frame was polled.
    let ages = (got.first_byte_ago, got.last_byte_ago);
    assert!(ages.0 > ages.1, "{ages:?}");
    assert!(now - got.first_byte_ago >= sent);
    assert!(got.last_byte_ago < Duration::from_secs(1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frames_and_datagrams_reach_the_peer() {
    let relay = relay().await;
    let (mut a, mut b) = (transport(&relay).await, transport(&relay).await);
    let (mut ca, mut cb) = pair(&mut a, &mut b).await;

    ca.send_frame(vec![7; 3000], Priority::Keyframe, Duration::from_secs(5))
        .unwrap();
    assert_eq!(wait("frame", || cb.recv_frame()).await, vec![7; 3000]);
    wait("delivered bytes", || {
        (ca.stats().delivered_bytes == 3000).then_some(())
    })
    .await;

    // Datagrams may drop, so send until one lands.
    let got = wait("datagram", || {
        ca.send_datagram(b"opus".to_vec()).unwrap();
        cb.recv_datagram()
    })
    .await;
    assert_eq!(got, b"opus");
    assert!(ca.stats().rtt > Duration::ZERO);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frame_past_its_deadline_is_reset() {
    let relay = relay().await;
    let (mut a, mut b) = (transport(&relay).await, transport(&relay).await);
    let (mut ca, mut cb) = pair(&mut a, &mut b).await;

    ca.send_frame(vec![1; 1000], Priority::Base, Duration::ZERO)
        .unwrap();
    wait("reset", || (ca.stats().resets == 1).then_some(())).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(cb.recv_frame(), None);
    assert_eq!(ca.stats().delivered_bytes, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn superseded_frame_is_reset_and_the_next_one_arrives() {
    let relay = relay().await;
    let (mut a, mut b) = (transport(&relay).await, transport(&relay).await);
    let (mut ca, mut cb) = pair(&mut a, &mut b).await;

    let old = ca
        .send_frame(vec![1; 32 << 20], Priority::Base, Duration::from_secs(10))
        .unwrap();
    ca.reset_frame(old);
    ca.send_frame(vec![2; 100], Priority::Keyframe, Duration::from_secs(10))
        .unwrap();

    assert_eq!(wait("new frame", || cb.recv_frame()).await, vec![2; 100]);
    wait("superseded", || (ca.stats().superseded == 1).then_some(())).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(cb.recv_frame(), None);
    // Not a deadline miss: rate control must not read it as congestion.
    assert_eq!(ca.stats().resets, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frames_of_one_priority_arrive_oldest_first() {
    let relay = relay().await;
    let (mut a, mut b) = (transport(&relay).await, transport(&relay).await);
    let (mut ca, mut cb) = pair(&mut a, &mut b).await;

    // Round-robin would finish the smaller frame first, after sending as
    // much of the larger one. Oldest-first finishes the larger one first,
    // a whole small frame's transfer apart, so the two do not race on
    // the receiving side. Stream kind 0 is a video frame.
    let (large, small) = (1 << 20, 256 << 10);
    ca.send_frame(vec![0; large], Priority::Base, Duration::from_secs(10))
        .unwrap();
    ca.send_frame(vec![0; small], Priority::Base, Duration::from_secs(10))
        .unwrap();
    let first = wait("frame", || cb.recv_frame()).await.len();
    let second = wait("frame", || cb.recv_frame()).await.len();
    assert_eq!([first, second], [large, small]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn speaks_only_the_ruda_alpn() {
    let relay = relay().await;
    let mut b = transport(&relay).await;
    let other = builder(&relay).bind().await.unwrap();
    let to = ruda_transport::iroh::endpoint_id(b.local_id()).unwrap();
    let addr = iroh::EndpointAddr::new(to).with_relay_url(relay.url.clone());

    assert!(other.connect(addr.clone(), b"not-ruda").await.is_err());
    let conn = other.connect(addr, ALPN).await.unwrap();
    assert_eq!(conn.alpn(), b"ruda");
    wait("accept", || b.accept()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_peer_gets_at_most_32_uni_streams_open_at_once() {
    let relay = relay().await;
    let mut b = transport(&relay).await;
    let a = builder(&relay).bind().await.unwrap();
    let to = ruda_transport::iroh::endpoint_id(b.local_id()).unwrap();
    let addr = iroh::EndpointAddr::new(to).with_relay_url(relay.url.clone());
    let conn = a.connect(addr, ALPN).await.unwrap();
    let _held = wait("accept", || b.accept()).await;
    // Unfinished streams stay open; QUIC itself holds back the 33rd.
    let mut open = Vec::new();
    while let Ok(s) = tokio::time::timeout(Duration::from_millis(500), conn.open_uni()).await {
        let mut s = s.unwrap();
        s.write_all(&[1]).await.unwrap();
        open.push(s);
        if open.len() > 64 {
            break;
        }
    }
    assert_eq!(open.len(), ruda_proto::MAX_INCOMING_UNI_STREAMS);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frame_given_up_on_while_streams_run_out_takes_no_stream() {
    let relay = relay().await;
    let mut a = transport(&relay).await;
    let b = builder(&relay)
        .alpns(vec![ALPN.to_vec()])
        .bind()
        .await
        .unwrap();
    b.online().await;
    let to = EndpointId(*b.id().as_bytes());
    let mut ca = a.connect(to, relay.url.as_str()).unwrap();
    let conn = b.accept().await.unwrap().await.unwrap();

    // The Peer accepts no stream yet, so these use up its 32.
    let full = ruda_proto::MAX_INCOMING_UNI_STREAMS;
    for _ in 0..full {
        ca.send_frame(vec![1; 10], Priority::Base, Duration::from_secs(10))
            .unwrap();
    }
    // Waits for a stream until its deadline passes.
    ca.send_frame(vec![2; 10], Priority::Base, Duration::from_millis(100))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    ca.send_frame(vec![3; 10], Priority::Keyframe, Duration::from_secs(10))
        .unwrap();

    for _ in 0..full {
        let mut recv = conn.accept_uni().await.unwrap();
        assert_eq!(recv.read_to_end(1 << 10).await.unwrap(), vec![1; 10]);
    }
    let mut next = tokio::time::timeout(LIMIT, conn.accept_uni())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next.read_to_end(1 << 10).await.unwrap(), vec![3; 10]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connections_use_bbrv3_congestion_control() {
    let relay = relay().await;
    let mut b = transport(&relay).await;
    let a = builder(&relay).bind().await.unwrap();
    let to = ruda_transport::iroh::endpoint_id(b.local_id()).unwrap();
    let addr = iroh::EndpointAddr::new(to).with_relay_url(relay.url.clone());
    let conn = a.connect(addr, ALPN).await.unwrap();
    wait("accept", || b.accept()).await;
    let cc = conn
        .congestion_state(iroh::endpoint::PathId::ZERO)
        .expect("the first path");
    assert!(
        cc.into_any()
            .downcast::<noq_proto::congestion::Bbr3>()
            .is_ok()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forced_relay_still_connects_and_reports_relayed() {
    let relay = relay().await;
    let mut a = transport_from(builder(&relay).clear_ip_transports()).await;
    let mut b = transport_from(builder(&relay).clear_ip_transports()).await;
    let (ca, cb) = pair(&mut a, &mut b).await;

    assert_eq!(ca.stats().path, Path::Relayed);
    assert_eq!(cb.stats().path, Path::Relayed);
    assert_eq!(ca.remote_id(), b.local_id());
    assert_eq!(cb.remote_id(), a.local_id());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relayed_connection_upgrades_to_direct() {
    let relay = relay().await;
    let mut a = transport(&relay).await;
    let mut b = transport(&relay).await;
    // `connect` dials by EndpointId and relay URL only, so the first
    // packets go through the relay.
    let (ca, _cb) = pair(&mut a, &mut b).await;

    wait("direct path", || {
        (ca.stats().path == Path::Direct).then_some(())
    })
    .await;
}

/// An avatar stream of `len` bytes: type 1, then padding.
fn avatar(len: usize) -> Vec<u8> {
    let mut bytes = vec![0; len];
    bytes[0] = ruda_proto::STREAM_AVATAR as u8;
    bytes
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversize_stream_is_dropped_and_the_next_one_still_arrives() {
    let relay = relay().await;
    let (mut a, mut b) = (transport(&relay).await, transport(&relay).await);
    let (mut ca, mut cb) = pair(&mut a, &mut b).await;
    let secs = Duration::from_secs(5);

    ca.send_frame(avatar(MAX_AVATAR + 1), Priority::Base, secs)
        .unwrap();
    ca.send_frame(avatar(MAX_AVATAR), Priority::Base, secs)
        .unwrap();
    let got = wait("avatar at the cap", || cb.recv_frame()).await;
    assert_eq!(got.len(), MAX_AVATAR);
    assert_eq!(cb.recv_frame(), None);
    assert_eq!(cb.close_reason(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_breaches_close_with_internal_error() {
    let relay = relay().await;
    let (mut a, mut b) = (transport(&relay).await, transport(&relay).await);
    let (mut ca, cb) = pair(&mut a, &mut b).await;
    for _ in 0..CLOSE_AFTER_BREACHES {
        ca.send_frame(
            avatar(MAX_AVATAR + 1),
            Priority::Base,
            Duration::from_secs(5),
        )
        .unwrap();
    }
    let reason = wait("close", || cb.close_reason()).await;
    assert_eq!(reason, CloseReason::Closed(CloseCode::InternalError));
    let reason = wait("close at the sender", || ca.close_reason()).await;
    assert_eq!(reason, CloseReason::Closed(CloseCode::InternalError));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn newer_major_is_refused_with_incompatible_over_iroh() {
    let relay = relay().await;
    let mut ana = owner(transport(&relay).await);
    let mut newer = transport(&relay).await;
    let Role::Owner(room) = &ana.role else {
        unreachable!()
    };
    let invite = room.invite();

    // A dialer from the future: same Hello, protocol major 2.
    let mut conn = newer
        .connect(ana.transport.local_id(), &ana.transport.relay_url())
        .unwrap();
    let hello = ControlMessage::Hello(Hello {
        proto: ProtoVersion { major: 2, minor: 0 },
        app_version: "2.0.0".into(),
        caps: Caps::empty(),
        room_id: invite.room_id,
        kind: HelloKind::Knock {
            invite_token: invite.token,
            profile: Profile { name: "Bia".into() },
        },
    });
    conn.send_control(&encode_frame(&hello)).unwrap();

    let start = Instant::now();
    let mut decoder = FrameDecoder::default();
    let mut got = Vec::new();
    let reason = loop {
        assert!(start.elapsed() < LIMIT, "timed out waiting for the refusal");
        ana.poll(start.elapsed());
        while let Some(bytes) = conn.recv_control() {
            decoder.push(&bytes);
        }
        while let Some(msg) = decoder.next_message().unwrap() {
            got.push(msg);
        }
        if let Some(reason) = conn.close_reason() {
            break reason;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };

    assert_eq!(reason, CloseReason::Closed(CloseCode::ProtocolIncompatible));
    assert_eq!(
        got,
        [ControlMessage::Incompatible(Incompatible {
            proto: PROTO,
            app_version: "0.1.0".into(),
        })]
    );
    assert_eq!(ana.notices, [("Bia".to_string(), "2.0".to_string())]);
    let Role::Owner(room) = &ana.role else {
        unreachable!()
    };
    assert_eq!(room.members().len(), 1);
}
