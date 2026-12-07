use crate::{Command, MAX_MEMBERS};
use ruda_proto::{
    Caps, CloseCode, ControlMessage, EndpointId, Hello, HelloKind, PROTO, Profile, RoomId, Roster,
    Welcome, normalize_name,
};
use std::collections::{BTreeMap, VecDeque};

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
    /// The connection to `from` closed.
    Closed { from: EndpointId },
    /// This Member edited its own Profile: send it, avatar included, to
    /// every open link.
    SetProfile(Profile),
    /// This Member leaves: close every link with `Leave`.
    Leave,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Link {
    /// Hello sent, no Welcome yet.
    Dialing,
    Connected,
}

/// An admitted Member keeping a direct link to every other Member the
/// Room Owner's roster lists. Only the Room Owner's link speaks for the
/// roster, and only EndpointIds in the latest roster are dialed or accepted.
pub struct Member {
    config: MemberConfig,
    roster: Roster,
    links: BTreeMap<EndpointId, Link>,
    /// Mesh Hellos naming a roster epoch newer than ours, by dialer.
    held: BTreeMap<EndpointId, u64>,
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
            links: BTreeMap::new(),
            held: BTreeMap::new(),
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
            .filter(|(_, l)| **l == Link::Connected)
            .map(|(id, _)| *id)
            .collect()
    }

    pub fn poll_command(&mut self) -> Option<Command> {
        self.commands.pop_front()
    }

    pub fn handle(&mut self, event: MemberEvent) {
        match event {
            MemberEvent::Received { from, msg } => match msg {
                ControlMessage::Hello(hello) => self.on_hello(from, hello),
                ControlMessage::Welcome(_) => {
                    if let Some(link) = self.links.get_mut(&from) {
                        *link = Link::Connected;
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
            MemberEvent::Closed { from } => {
                self.links.remove(&from);
                self.held.remove(&from);
                self.profiles.remove(&from);
            }
            MemberEvent::SetProfile(profile) => {
                self.profile = Some(clean(profile));
                let mut to: Vec<_> = self.connected();
                to.push(self.config.owner);
                for id in to {
                    self.introduce(id);
                }
            }
            MemberEvent::Leave => {
                let mut to: Vec<_> = self.links.keys().copied().collect();
                to.extend(self.held.keys().copied());
                to.push(self.config.owner);
                to.sort();
                to.dedup();
                self.links.clear();
                self.held.clear();
                for to in to {
                    self.commands.push_back(Command::Close {
                        to,
                        code: CloseCode::Leave,
                    });
                }
            }
        }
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
        self.links.insert(to, Link::Connected);
        self.introduce(to);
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
            .filter(|m| m.endpoint_id > self.config.id && self.is_peer(m.endpoint_id))
            .filter(|m| !self.links.contains_key(&m.endpoint_id))
            .map(|m| (m.endpoint_id, m.relay_url.clone()))
            .collect();
        for (to, relay_url) in to_dial {
            self.links.insert(to, Link::Dialing);
            self.commands.push_back(Command::Connect { to, relay_url });
            self.commands.push_back(Command::Send {
                to,
                msg: ControlMessage::Hello(Hello {
                    proto: PROTO,
                    app_version: self.config.app_version.clone(),
                    caps: self.config.caps,
                    room_id: self.config.room_id,
                    kind: HelloKind::Mesh {
                        roster_epoch: self.roster.epoch,
                    },
                }),
            });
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
