use crate::{Command, GRACE, MAX_MEMBERS, redial_delay};
use ruda_proto::{
    Caps, CloseCode, ControlMessage, EndpointId, Hello, HelloKind, PROTO, Profile, RoomId, Roster,
    Welcome, normalize_name,
};
use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

/// Who an admitted Member is and which Room it is in.
#[derive(Clone, Debug)]
pub struct MemberConfig {
    pub id: EndpointId,
    pub owner: EndpointId,
    pub room_id: RoomId,
    pub app_version: String,
    pub caps: Caps,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemberEvent {
    /// A control message arrived, `Hello` included.
    Received {
        from: EndpointId,
        msg: ControlMessage,
    },
    /// The connection to `from` was lost: timed out, failed to dial, or
    /// closed without a code.
    Closed { from: EndpointId },
    /// The connection to `from` was closed with `code`, by either side.
    ClosedWith { from: EndpointId, code: CloseCode },
    /// This Member edited its own Profile: send it, avatar included, to
    /// every open link.
    SetProfile(Profile),
    /// This Member leaves: close every link with `Leave`.
    Leave,
    /// iroh re-homed this Member to another Relay: tell the Room Owner.
    RelayChanged(String),
}

/// Where this Member stands in the Room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberStatus {
    InRoom,
    /// The Room Owner's link is down while the mesh holds: "Owner
    /// disconnected · Room ends in …". Shares keep running over the mesh.
    OwnerAway {
        room_ends_at: Duration,
    },
    /// Every link is down; silent redials run until `until`.
    Reconnecting {
        until: Duration,
    },
    /// Out of the Room after grace: "Disconnected from Room", with Rejoin.
    Disconnected,
    /// The Room is over for this Member, for `code`.
    Ended(CloseCode),
}

/// One link as the Members sidebar shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerLink {
    /// Not linked yet since admission.
    Connecting,
    Connected,
    /// Lost, within grace: redials run silently.
    Reconnecting,
    /// Lost past grace: "Can't reach <name>". Redials still run.
    Unreachable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Hello sent, no Welcome yet.
    Dialing,
    Connected,
    /// Lost; `retry_at` is set when this side redials.
    Down {
        retry_at: Option<Duration>,
    },
}

#[derive(Clone, Copy, Debug)]
struct Link {
    state: State,
    /// When it was lost, until it works again.
    down_since: Option<Duration>,
    /// Failed redials since it was lost.
    attempt: u32,
}

impl Link {
    fn new(state: State) -> Self {
        Link {
            state,
            down_since: None,
            attempt: 0,
        }
    }

    fn up(&mut self) {
        *self = Link::new(State::Connected);
    }

    fn lost(&mut self, now: Duration, dialer: bool) {
        match self.state {
            State::Connected => self.attempt = 0,
            State::Dialing => self.attempt = self.attempt.saturating_add(1),
            State::Down { .. } => return,
        }
        self.down_since.get_or_insert(now);
        self.state = State::Down {
            retry_at: dialer.then(|| now + redial_delay(self.attempt)),
        };
    }

    fn due(&self, now: Duration) -> bool {
        matches!(self.state, State::Down { retry_at: Some(at) } if at <= now)
    }

    fn view(&self, now: Duration) -> PeerLink {
        match (self.state, self.down_since) {
            (State::Connected, _) => PeerLink::Connected,
            (_, None) => PeerLink::Connecting,
            (_, Some(since)) if now >= since + GRACE => PeerLink::Unreachable,
            (_, Some(_)) => PeerLink::Reconnecting,
        }
    }
}

/// An admitted Member keeping a direct link to every other Member the
/// Room Owner's roster lists. Only the Room Owner's link speaks for the
/// roster, and only EndpointIds in the latest roster are dialed or accepted.
///
/// A lost link is redialed with backoff ([`redial_delay`]): the Room
/// Owner's by this Member with `Resume`, a mesh link by the Peer with the
/// smaller EndpointId with `Mesh`. Time comes from [`tick`](Self::tick);
/// call it before `handle` with the current time.
pub struct Member {
    config: MemberConfig,
    roster: Roster,
    now: Duration,
    owner_link: Link,
    links: BTreeMap<EndpointId, Link>,
    /// Mesh Hellos naming a roster epoch newer than ours, by dialer.
    held: BTreeMap<EndpointId, u64>,
    /// Set once this Member is out of the Room.
    out: Option<MemberStatus>,
    /// This Member's own Profile, once known.
    profile: Option<Profile>,
    /// Profiles Members sent directly. They override the roster's names.
    profiles: BTreeMap<EndpointId, Profile>,
    commands: VecDeque<Command>,
}

impl Member {
    /// `roster` is the one that came with `Admitted`.
    pub fn new(config: MemberConfig, mut roster: Roster) -> Self {
        clean_names(&mut roster);
        let mut member = Member {
            config,
            roster,
            now: Duration::ZERO,
            owner_link: Link::new(State::Connected),
            links: BTreeMap::new(),
            held: BTreeMap::new(),
            out: None,
            profile: None,
            profiles: BTreeMap::new(),
            commands: VecDeque::new(),
        };
        member.dial_roster();
        member
    }

    /// The latest roster from the Room Owner.
    pub fn roster(&self) -> &Roster {
        &self.roster
    }

    /// Sets this Member's own Profile, sent to every link made from now on.
    pub fn set_profile(&mut self, profile: Profile) {
        self.profile = Some(clean(profile));
    }

    /// The name to show for `id`: the Profile it sent directly, else the
    /// Room Owner's roster.
    pub fn name_of(&self, id: EndpointId) -> Option<String> {
        self.profiles.get(&id).map(|p| p.name.clone()).or_else(|| {
            self.roster
                .members
                .iter()
                .find(|m| m.endpoint_id == id)
                .map(|m| m.name.clone())
        })
    }

    /// Members this one has a working direct link to.
    pub fn connected(&self) -> Vec<EndpointId> {
        self.links
            .iter()
            .filter(|(_, l)| l.state == State::Connected)
            .map(|(id, _)| *id)
            .collect()
    }

    /// The link to a Member of the roster, Room Owner included.
    pub fn peer_link(&self, id: EndpointId) -> Option<PeerLink> {
        if id == self.config.owner {
            return Some(self.owner_link.view(self.now));
        }
        match self.links.get(&id) {
            Some(link) => Some(link.view(self.now)),
            None => self.is_peer(id).then_some(PeerLink::Connecting),
        }
    }

    pub fn status(&self) -> MemberStatus {
        if let Some(out) = self.out {
            return out;
        }
        let Some(since) = self.owner_link.down_since else {
            return MemberStatus::InRoom;
        };
        let until = since + GRACE;
        if self.mesh_holds() || !self.has_peers() {
            MemberStatus::OwnerAway {
                room_ends_at: until,
            }
        } else {
            MemberStatus::Reconnecting { until }
        }
    }

    pub fn poll_command(&mut self) -> Option<Command> {
        self.commands.pop_front()
    }

    /// When `tick` next has work to do.
    pub fn next_timeout(&self) -> Option<Duration> {
        if self.out.is_some() {
            return None;
        }
        let retry = |l: &Link| match l.state {
            State::Down { retry_at } => retry_at,
            _ => None,
        };
        let grace = |l: &Link| l.down_since.map(|s| s + GRACE).filter(|t| *t > self.now);
        std::iter::once(&self.owner_link)
            .chain(self.links.values())
            .flat_map(|l| [retry(l), grace(l)])
            .flatten()
            .min()
    }

    /// Moves time to `now`: redials what is due and ends the grace of a
    /// Room Owner that did not come back.
    pub fn tick(&mut self, now: Duration) {
        self.now = self.now.max(now);
        if self.out.is_some() {
            return;
        }
        if self
            .owner_link
            .down_since
            .is_some_and(|since| since + GRACE <= self.now)
        {
            let status = if self.mesh_holds() {
                MemberStatus::Ended(CloseCode::RoomEnded)
            } else {
                MemberStatus::Disconnected
            };
            self.quit(status, CloseCode::Leave);
            return;
        }
        if self.owner_link.due(self.now) {
            self.redial_owner();
        }
        let due: Vec<_> = self
            .links
            .iter()
            .filter(|(_, l)| l.due(self.now))
            .map(|(id, _)| *id)
            .collect();
        for to in due {
            self.dial(to);
        }
    }

    pub fn handle(&mut self, event: MemberEvent) {
        if self.out.is_some() {
            return;
        }
        match event {
            MemberEvent::Received { from, msg } => match msg {
                ControlMessage::Hello(hello) => self.on_hello(from, hello),
                ControlMessage::Welcome(_) if from == self.config.owner => {
                    if self.owner_link.state == State::Dialing {
                        self.owner_link.up();
                        self.introduce(from);
                    }
                }
                ControlMessage::Welcome(_) => {
                    if let Some(link) = self.links.get_mut(&from)
                        && link.state == State::Dialing
                    {
                        link.up();
                        self.introduce(from);
                    }
                }
                ControlMessage::Profile(profile)
                    if from == self.config.owner || self.is_peer(from) =>
                {
                    self.profiles.insert(from, clean(profile));
                }
                ControlMessage::Roster(roster) if from == self.config.owner => {
                    self.on_roster(roster)
                }
                _ => {}
            },
            MemberEvent::Closed { from } => self.lost(from),
            MemberEvent::ClosedWith { from, code } => match code {
                // A newer connection took over, or the old one broke.
                CloseCode::Superseded | CloseCode::InternalError => self.lost(from),
                // Mesh peers send `Removed` only to a removed Member, so
                // once admitted again it is about an older link: the new
                // dial stands.
                CloseCode::Removed
                    if from != self.config.owner
                        && self
                            .links
                            .get(&from)
                            .is_some_and(|l| l.state == State::Dialing) => {}
                CloseCode::Removed if from != self.config.owner => self.lost(from),
                _ if from == self.config.owner => {
                    let status = match code {
                        CloseCode::DroppedAfterGrace => MemberStatus::Disconnected,
                        code => MemberStatus::Ended(code),
                    };
                    // The Room Owner tells the mesh, which closes our links.
                    self.out = Some(status);
                    self.links.clear();
                    self.held.clear();
                }
                _ => {
                    self.links.remove(&from);
                    self.held.remove(&from);
                    self.profiles.remove(&from);
                }
            },
            MemberEvent::SetProfile(profile) => {
                self.profile = Some(clean(profile));
                let mut to: Vec<_> = self.connected();
                to.push(self.config.owner);
                for id in to {
                    self.introduce(id);
                }
            }
            MemberEvent::RelayChanged(url) => self.commands.push_back(Command::Send {
                to: self.config.owner,
                msg: ControlMessage::RelayChanged { url },
            }),
            MemberEvent::Leave => {
                let mut to: Vec<_> = self.links.keys().copied().collect();
                to.extend(self.held.keys().copied());
                to.push(self.config.owner);
                to.sort();
                to.dedup();
                self.links.clear();
                self.held.clear();
                self.out = Some(MemberStatus::Ended(CloseCode::Leave));
                for to in to {
                    self.commands.push_back(Command::Close {
                        to,
                        code: CloseCode::Leave,
                    });
                }
            }
        }
    }

    fn lost(&mut self, from: EndpointId) {
        let now = self.now;
        if from == self.config.owner {
            self.owner_link.lost(now, true);
            return;
        }
        let dialer = from > self.config.id;
        if let Some(link) = self.links.get_mut(&from) {
            link.lost(now, dialer);
        }
        self.held.remove(&from);
    }

    /// Leaves the Room as `status`, closing every mesh link with `code`.
    fn quit(&mut self, status: MemberStatus, code: CloseCode) {
        self.out = Some(status);
        let to: Vec<_> = self.links.keys().copied().collect();
        self.links.clear();
        self.held.clear();
        for to in to {
            self.commands.push_back(Command::Close { to, code });
        }
    }

    /// Some mesh link works.
    fn mesh_holds(&self) -> bool {
        self.links.values().any(|l| l.state == State::Connected)
    }

    /// The roster lists Members besides the Room Owner and this one.
    fn has_peers(&self) -> bool {
        self.roster
            .members
            .iter()
            .any(|m| self.is_peer(m.endpoint_id))
    }

    fn on_hello(&mut self, from: EndpointId, hello: Hello) {
        let close = |code| Command::Close { to: from, code };
        if hello.proto.major != PROTO.major {
            self.commands
                .push_back(close(CloseCode::ProtocolIncompatible));
            return;
        }
        let HelloKind::Mesh { roster_epoch } = hello.kind else {
            self.commands.push_back(close(CloseCode::Refused));
            return;
        };
        if hello.room_id != self.config.room_id || from == self.config.owner {
            self.commands.push_back(close(CloseCode::Refused));
        } else if self.is_peer(from) {
            self.welcome(from);
        } else if roster_epoch > self.roster.epoch {
            // The dialer saw a roster that has not reached us yet.
            self.held.insert(from, roster_epoch);
        } else {
            self.commands.push_back(close(CloseCode::Refused));
        }
    }

    fn on_roster(&mut self, roster: Roster) {
        if roster.epoch <= self.roster.epoch || roster.members.len() > MAX_MEMBERS {
            return;
        }
        let mut roster = roster;
        clean_names(&mut roster);
        self.roster = roster;
        self.profiles.retain(|id, _| {
            *id == self.config.owner || self.roster.members.iter().any(|m| m.endpoint_id == *id)
        });
        let removed: Vec<_> = self
            .links
            .keys()
            .copied()
            .filter(|id| !self.is_peer(*id))
            .collect();
        for to in removed {
            self.links.remove(&to);
            self.commands.push_back(Command::Close {
                to,
                code: CloseCode::Removed,
            });
        }
        let due: Vec<_> = self
            .held
            .iter()
            .filter(|(_, epoch)| **epoch <= self.roster.epoch)
            .map(|(id, _)| *id)
            .collect();
        for from in due {
            self.held.remove(&from);
            if self.is_peer(from) {
                self.welcome(from);
            } else {
                self.commands.push_back(Command::Close {
                    to: from,
                    code: CloseCode::Refused,
                });
            }
        }
        self.dial_roster();
    }

    /// Another Member, not the Room Owner, in the latest roster.
    fn is_peer(&self, id: EndpointId) -> bool {
        id != self.config.owner
            && id != self.config.id
            && self.roster.members.iter().any(|m| m.endpoint_id == id)
    }

    fn welcome(&mut self, to: EndpointId) {
        self.commands.push_back(Command::Send {
            to,
            msg: ControlMessage::Welcome(Welcome {
                proto: PROTO,
                app_version: self.config.app_version.clone(),
                caps: self.config.caps,
            }),
        });
        self.links
            .entry(to)
            .or_insert(Link::new(State::Connected))
            .up();
        self.introduce(to);
    }

    fn hello(&self, kind: HelloKind) -> ControlMessage {
        ControlMessage::Hello(Hello {
            proto: PROTO,
            app_version: self.config.app_version.clone(),
            caps: self.config.caps,
            room_id: self.config.room_id,
            kind,
        })
    }

    fn relay_url(&self, id: EndpointId) -> String {
        self.roster
            .members
            .iter()
            .find(|m| m.endpoint_id == id)
            .map(|m| m.relay_url.clone())
            .unwrap_or_default()
    }

    /// Redials the Room Owner: `Resume`, no token.
    fn redial_owner(&mut self) {
        let to = self.config.owner;
        self.owner_link.state = State::Dialing;
        self.commands.push_back(Command::Connect {
            to,
            relay_url: self.relay_url(to),
        });
        let msg = self.hello(HelloKind::Resume {
            roster_epoch: self.roster.epoch,
        });
        self.commands.push_back(Command::Send { to, msg });
    }

    /// Dials a mesh peer with `Mesh`.
    fn dial(&mut self, to: EndpointId) {
        self.links
            .entry(to)
            .or_insert(Link::new(State::Dialing))
            .state = State::Dialing;
        self.commands.push_back(Command::Connect {
            to,
            relay_url: self.relay_url(to),
        });
        let msg = self.hello(HelloKind::Mesh {
            roster_epoch: self.roster.epoch,
        });
        self.commands.push_back(Command::Send { to, msg });
    }

    /// Our Profile, then our avatar, as the first things `to` hears after
    /// the handshake.
    fn introduce(&mut self, to: EndpointId) {
        if let Some(profile) = self.profile.clone() {
            self.commands.push_back(Command::Send {
                to,
                msg: ControlMessage::Profile(profile),
            });
            self.commands.push_back(Command::SendAvatar { to });
        }
    }

    /// Of each pair, the Peer with the smaller EndpointId dials.
    fn dial_roster(&mut self) {
        let to_dial: Vec<_> = self
            .roster
            .members
            .iter()
            .map(|m| m.endpoint_id)
            .filter(|id| *id > self.config.id && self.is_peer(*id))
            .filter(|id| !self.links.contains_key(id))
            .collect();
        for to in to_dial {
            self.dial(to);
        }
    }
}

/// Applies the name rules a receiver applies to anything it is sent.
fn clean(mut profile: Profile) -> Profile {
    profile.name = normalize_name(&profile.name);
    profile
}

fn clean_names(roster: &mut Roster) {
    for m in &mut roster.members {
        m.name = normalize_name(&m.name);
    }
}
