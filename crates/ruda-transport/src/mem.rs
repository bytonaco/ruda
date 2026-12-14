//! In-memory transport with virtual time and programmable links.
//!
//! Time moves only through [`MemNetwork::advance_to`]. Control is reliable
//! and ordered and pays the link delay. Frames share the link's bandwidth
//! by priority, and are reset when they would miss their deadline.
//! Datagrams pay the delay and are dropped at the link's loss rate.
//! A link can be taken down: nothing crosses it, and a connection over it
//! is lost once it has been down for [`IDLE_TIMEOUT`]. Dials over a down
//! link are lost.

use crate::{
    CloseReason, Connection, Error, FrameId, IDLE_TIMEOUT, Path, PeerId, Priority, ReceivedFrame,
    Stats, Transport,
};
use ruda_proto::{CloseCode, RecvLimits, Verdict};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
use std::time::Duration;

/// One link between two Peers, the same both ways.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinkConfig {
    pub delay: Duration,
    /// Datagram loss probability, 0.0–1.0.
    pub loss: f64,
    /// Frame bandwidth in bytes per second; `None` is unlimited.
    pub bandwidth: Option<u64>,
    pub path: Path,
}

impl Default for LinkConfig {
    fn default() -> Self {
        LinkConfig {
            delay: Duration::from_millis(10),
            loss: 0.0,
            bandwidth: None,
            path: Path::Direct,
        }
    }
}

/// The shared in-memory network. Clones share state.
#[derive(Clone)]
pub struct MemNetwork(Rc<RefCell<Net>>);

struct Net {
    now: Duration,
    rng: u64,
    endpoints: BTreeMap<PeerId, VecDeque<(Duration, usize)>>,
    links: BTreeMap<(PeerId, PeerId), LinkConfig>,
    /// Links that are down, and since when.
    down: BTreeMap<(PeerId, PeerId), Duration>,
    conns: Vec<Conn>,
    next_frame: u64,
    /// Home Relays set by `set_home_relay`, by endpoint.
    home: BTreeMap<PeerId, String>,
    /// Endpoints whose own Relay is unreachable.
    relay_down: BTreeSet<PeerId>,
}

struct Queued {
    id: FrameId,
    bytes: Vec<u8>,
    priority: Priority,
    enqueued: Duration,
    deadline: Duration,
    /// Wire time still needed, at the bandwidth it was sent with.
    left: Duration,
    /// When its first byte went on the wire.
    started: Option<Duration>,
}

impl Queued {
    /// The last moment it can finish and still meet its deadline.
    fn expiry(&self, delay: Duration) -> Duration {
        self.deadline.saturating_sub(delay)
    }
}

/// Traffic sent by one side.
#[derive(Default)]
struct Outbound {
    queue: Vec<Queued>,
    /// How far the link's schedule for this side has been played.
    clock: Duration,
    last_control: Duration,
    control: VecDeque<(Duration, Vec<u8>)>,
    /// (last byte arrives, id, bytes, first byte arrives)
    frames: Vec<(Duration, FrameId, Vec<u8>, Duration)>,
    datagrams: Vec<(Duration, Vec<u8>)>,
    close: Option<(Duration, CloseCode)>,
    delivered_bytes: u64,
    resets: u64,
    superseded: u64,
}

/// What one side has received.
#[derive(Default)]
struct Inbound {
    control: VecDeque<Vec<u8>>,
    /// (bytes, first byte arrived, last byte arrived)
    frames: VecDeque<(Vec<u8>, Duration, Duration)>,
    datagrams: VecDeque<Vec<u8>>,
    closed: Option<CloseReason>,
    /// The same receive limits the iroh transport applies.
    limits: RecvLimits,
}

/// `ends[0]` dialed `ends[1]`. `out[s]` is what side `s` sends.
struct Conn {
    ends: [PeerId; 2],
    born: Duration,
    /// Dialed over a down link: lost at this time.
    doomed: Option<Duration>,
    out: [Outbound; 2],
    inb: [Inbound; 2],
}

impl Net {
    fn down_since(&self, a: PeerId, b: PeerId) -> Option<Duration> {
        self.down.get(&(a.min(b), a.max(b))).copied()
    }

    /// When the connection `key` is lost, if its link stays as it is.
    fn lost_at(&self, key: usize) -> Option<Duration> {
        let conn = &self.conns[key];
        let idle = self
            .down_since(conn.ends[0], conn.ends[1])
            .map(|since| since.max(conn.born) + IDLE_TIMEOUT);
        match (conn.doomed, idle) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn link(&self, a: PeerId, b: PeerId) -> LinkConfig {
        self.links
            .get(&(a.min(b), a.max(b)))
            .copied()
            .unwrap_or_default()
    }

    /// SplitMix64.
    fn next_f64(&mut self) -> f64 {
        self.rng = self.rng.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        (z >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Plays the link's schedule for frames from `side` up to `upto`.
    fn pump(&mut self, key: usize, side: usize, upto: Duration) {
        let conn = &self.conns[key];
        let delay = self.link(conn.ends[0], conn.ends[1]).delay;
        let out = &mut self.conns[key].out[side];
        loop {
            let Some(oldest) = out.queue.iter().map(|q| q.enqueued).min() else {
                out.clock = out.clock.max(upto);
                return;
            };
            out.clock = out.clock.max(oldest);
            let (i, _) = out
                .queue
                .iter()
                .enumerate()
                .min_by_key(|(_, q)| (q.priority, q.id))
                .expect("queue is not empty");
            let first_expiry = out.queue.iter().map(|q| q.expiry(delay)).min();
            let next = (out.clock + out.queue[i].left)
                .min(first_expiry.expect("queue is not empty").max(out.clock))
                .min(upto.max(out.clock));
            if next > out.clock || out.queue[i].left.is_zero() {
                out.queue[i].started.get_or_insert(out.clock);
            }
            out.queue[i].left -= next - out.clock;
            out.clock = next;
            let mut changed = false;
            if out.queue[i].left.is_zero() && out.clock <= out.queue[i].expiry(delay) {
                let q = out.queue.remove(i);
                let first = q.started.unwrap_or(out.clock) + delay;
                out.frames.push((out.clock + delay, q.id, q.bytes, first));
                changed = true;
            }
            let before = out.queue.len();
            let clock = out.clock;
            out.queue.retain(|q| q.expiry(delay) > clock);
            out.resets += (before - out.queue.len()) as u64;
            changed |= out.queue.len() < before;
            if !changed && out.clock >= upto {
                return;
            }
        }
    }

    fn deliver(&mut self, key: usize, side: usize, t: Duration) {
        let other = 1 - side;
        let conn = &mut self.conns[key];
        let out = &mut conn.out[side];
        let inb = &mut conn.inb[other];
        let cutoff = out.close.map_or(t, |(at, _)| at.min(t));
        let open = inb.closed.is_none();
        while out.control.front().is_some_and(|(at, _)| *at <= cutoff) {
            let (_, bytes) = out.control.pop_front().expect("front exists");
            if open {
                inb.control.push_back(bytes);
            }
        }
        out.frames.sort_by_key(|(at, id, ..)| (*at, *id));
        let n = out.frames.partition_point(|(at, ..)| *at <= cutoff);
        for (last, _, bytes, first) in out.frames.drain(..n) {
            out.delivered_bytes += bytes.len() as u64;
            if open {
                inb.frames.push_back((bytes, first, last));
            }
        }
        out.datagrams.sort_by_key(|(at, _)| *at);
        let n = out.datagrams.partition_point(|(at, _)| *at <= cutoff);
        for (_, bytes) in out.datagrams.drain(..n) {
            if open {
                inb.datagrams.push_back(bytes);
            }
        }
        if let Some((at, code)) = out.close
            && at <= t
        {
            out.frames.clear();
            out.datagrams.clear();
            inb.closed.get_or_insert(CloseReason::Closed(code));
        }
    }
}

impl MemNetwork {
    /// `seed` drives every random choice, e.g. datagram loss.
    pub fn new(seed: u64) -> Self {
        MemNetwork(Rc::new(RefCell::new(Net {
            now: Duration::ZERO,
            rng: seed,
            endpoints: BTreeMap::new(),
            links: BTreeMap::new(),
            down: BTreeMap::new(),
            conns: Vec::new(),
            next_frame: 0,
            home: BTreeMap::new(),
            relay_down: BTreeSet::new(),
        })))
    }

    pub fn now(&self) -> Duration {
        self.0.borrow().now
    }

    /// Moves virtual time forward, delivering everything due by `t`.
    pub fn advance_to(&self, t: Duration) {
        let mut net = self.0.borrow_mut();
        let t = t.max(net.now);
        for key in 0..net.conns.len() {
            if net.lost_at(key).is_some_and(|at| at <= t) {
                for inb in &mut net.conns[key].inb {
                    inb.closed.get_or_insert(CloseReason::Lost);
                }
            }
            let ends = net.conns[key].ends;
            if net.down_since(ends[0], ends[1]).is_some() {
                continue;
            }
            for side in 0..2 {
                net.pump(key, side, t);
                net.deliver(key, side, t);
            }
        }
        net.now = t;
    }

    /// The Relay URL a `mem` endpoint reports.
    pub fn relay_url_of(id: PeerId) -> String {
        let hex: String = id.0[..4].iter().map(|b| format!("{b:02x}")).collect();
        format!("mem://relay/{hex}")
    }

    /// Re-homes `id` to another Relay, as iroh does when its Relay changes.
    pub fn set_home_relay(&self, id: PeerId, url: &str) {
        self.0.borrow_mut().home.insert(id, url.to_string());
    }

    /// Marks `id`'s own Relay as unreachable, or reachable again.
    pub fn set_relay_unreachable(&self, id: PeerId, down: bool) {
        let mut net = self.0.borrow_mut();
        if down {
            net.relay_down.insert(id);
        } else {
            net.relay_down.remove(&id);
        }
    }

    /// Joins the network as `id`.
    pub fn endpoint(&self, id: PeerId) -> MemEndpoint {
        self.0.borrow_mut().endpoints.entry(id).or_default();
        MemEndpoint {
            net: self.clone(),
            id,
        }
    }

    /// Takes the link between `a` and `b` down, or brings it back up.
    pub fn set_down(&self, a: PeerId, b: PeerId, down: bool) {
        let mut net = self.0.borrow_mut();
        let now = net.now;
        let key = (a.min(b), a.max(b));
        if down {
            net.down.entry(key).or_insert(now);
        } else {
            net.down.remove(&key);
        }
    }

    /// The link between `a` and `b`.
    pub fn link(&self, a: PeerId, b: PeerId) -> LinkConfig {
        self.0.borrow().link(a, b)
    }

    /// Sets the link between `a` and `b`; it applies to traffic sent from now on.
    pub fn set_link(&self, a: PeerId, b: PeerId, link: LinkConfig) {
        self.0.borrow_mut().links.insert((a.min(b), a.max(b)), link);
    }
}

pub struct MemEndpoint {
    net: MemNetwork,
    id: PeerId,
}

impl Transport for MemEndpoint {
    type Connection = MemConnection;

    fn local_id(&self) -> PeerId {
        self.id
    }

    fn relay_url(&self) -> String {
        match self.net.0.borrow().home.get(&self.id) {
            Some(url) => url.clone(),
            None => MemNetwork::relay_url_of(self.id),
        }
    }

    fn relay_unreachable(&self) -> bool {
        self.net.0.borrow().relay_down.contains(&self.id)
    }

    fn connect(&mut self, to: PeerId, _relay_url: &str) -> Result<MemConnection, Error> {
        let mut net = self.net.0.borrow_mut();
        if !net.endpoints.contains_key(&to) {
            return Err(Error::Unreachable);
        }
        let key = net.conns.len();
        let ready = net.now + net.link(self.id, to).delay;
        let down = net.down_since(self.id, to).is_some();
        let now = net.now;
        net.conns.push(Conn {
            ends: [self.id, to],
            born: now,
            doomed: down.then_some(ready),
            out: Default::default(),
            inb: Default::default(),
        });
        if !down {
            net.endpoints
                .get_mut(&to)
                .expect("checked above")
                .push_back((ready, key));
        }
        Ok(MemConnection {
            net: self.net.clone(),
            key,
            side: 0,
        })
    }

    fn accept(&mut self) -> Option<MemConnection> {
        let mut net = self.net.0.borrow_mut();
        let now = net.now;
        let incoming = net.endpoints.get_mut(&self.id)?;
        if incoming.front().is_some_and(|(at, _)| *at <= now) {
            let (_, key) = incoming.pop_front()?;
            return Some(MemConnection {
                net: self.net.clone(),
                key,
                side: 1,
            });
        }
        None
    }
}

pub struct MemConnection {
    net: MemNetwork,
    key: usize,
    side: usize,
}

impl MemConnection {
    fn link(&self) -> LinkConfig {
        let net = self.net.0.borrow();
        let ends = net.conns[self.key].ends;
        net.link(ends[0], ends[1])
    }

    fn check_open(&self) -> Result<(), Error> {
        let net = self.net.0.borrow();
        match net.conns[self.key].inb[self.side].closed {
            Some(_) => Err(Error::Closed),
            None => Ok(()),
        }
    }
}

impl Connection for MemConnection {
    fn remote_id(&self) -> PeerId {
        self.net.0.borrow().conns[self.key].ends[1 - self.side]
    }

    fn remote_relay_url(&self) -> String {
        MemNetwork::relay_url_of(self.remote_id())
    }

    fn send_control(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.check_open()?;
        let delay = self.link().delay;
        let mut net = self.net.0.borrow_mut();
        let now = net.now;
        let out = &mut net.conns[self.key].out[self.side];
        let at = out.last_control.max(now + delay);
        out.last_control = at;
        out.control.push_back((at, bytes.to_vec()));
        Ok(())
    }

    fn recv_control(&mut self) -> Option<Vec<u8>> {
        self.net.0.borrow_mut().conns[self.key].inb[self.side]
            .control
            .pop_front()
    }

    fn send_frame(
        &mut self,
        bytes: Vec<u8>,
        priority: Priority,
        deadline: Duration,
    ) -> Result<FrameId, Error> {
        self.check_open()?;
        let bandwidth = self.link().bandwidth;
        let mut net = self.net.0.borrow_mut();
        let id = FrameId(net.next_frame);
        net.next_frame += 1;
        let now = net.now;
        let left = bandwidth.map_or(Duration::ZERO, |bw| {
            Duration::from_nanos(
                (bytes.len() as u128 * 1_000_000_000 / u128::from(bw.max(1))) as u64,
            )
        });
        // Play the link up to now first: the frame exists only from now.
        net.pump(self.key, self.side, now);
        net.conns[self.key].out[self.side].queue.push(Queued {
            id,
            bytes,
            priority,
            enqueued: now,
            deadline: now + deadline,
            left,
            started: None,
        });
        net.pump(self.key, self.side, now);
        Ok(id)
    }

    fn reset_frame(&mut self, id: FrameId) {
        let mut net = self.net.0.borrow_mut();
        let out = &mut net.conns[self.key].out[self.side];
        // Once its last byte left, the reset comes too late to stop it.
        let before = out.queue.len();
        out.queue.retain(|q| q.id != id);
        if out.queue.len() < before {
            out.superseded += 1;
        }
    }

    fn recv_frame_timed(&mut self) -> Option<ReceivedFrame> {
        loop {
            let verdict = {
                let mut net = self.net.0.borrow_mut();
                let now = net.now;
                let inb = &mut net.conns[self.key].inb[self.side];
                let (bytes, first, last) = inb.frames.pop_front()?;
                match inb.limits.check_stream(&bytes) {
                    Verdict::Accept => {
                        return Some(ReceivedFrame {
                            bytes,
                            first_byte_ago: now.saturating_sub(first),
                            last_byte_ago: now.saturating_sub(last),
                        });
                    }
                    verdict => verdict,
                }
            };
            if let Verdict::Close(code) = verdict {
                self.close(code);
                return None;
            }
        }
    }

    fn send_datagram(&mut self, bytes: Vec<u8>) -> Result<(), Error> {
        self.check_open()?;
        let link = self.link();
        let mut net = self.net.0.borrow_mut();
        if net.next_f64() < link.loss {
            return Ok(());
        }
        let at = net.now + link.delay;
        net.conns[self.key].out[self.side]
            .datagrams
            .push((at, bytes));
        Ok(())
    }

    fn recv_datagram(&mut self) -> Option<Vec<u8>> {
        loop {
            let verdict = {
                let mut net = self.net.0.borrow_mut();
                let inb = &mut net.conns[self.key].inb[self.side];
                let bytes = inb.datagrams.pop_front()?;
                match inb.limits.check_datagram(bytes.len()) {
                    Verdict::Accept => return Some(bytes),
                    verdict => verdict,
                }
            };
            if let Verdict::Close(code) = verdict {
                self.close(code);
                return None;
            }
        }
    }

    fn stats(&self) -> Stats {
        let link = self.link();
        let net = self.net.0.borrow();
        let out = &net.conns[self.key].out[self.side];
        Stats {
            rtt: link.delay * 2,
            delivered_bytes: out.delivered_bytes,
            resets: out.resets,
            superseded: out.superseded,
            path: link.path,
        }
    }

    fn close(&mut self, code: CloseCode) {
        if self.check_open().is_err() {
            return;
        }
        let delay = self.link().delay;
        let mut net = self.net.0.borrow_mut();
        let now = net.now;
        let conn = &mut net.conns[self.key];
        let out = &mut conn.out[self.side];
        out.queue.clear();
        out.close = Some((out.last_control.max(now + delay), code));
        conn.inb[self.side].closed = Some(CloseReason::Closed(code));
    }

    fn close_reason(&self) -> Option<CloseReason> {
        self.net.0.borrow().conns[self.key].inb[self.side].closed
    }
}
