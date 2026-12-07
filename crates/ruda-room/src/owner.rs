use crate::{ADMISSION_TIMEOUT, Command, MAX_MEMBERS, Remote};
use ruda_proto::{
    Admitted, Caps, CloseCode, Compat, ControlMessage, EndpointId, Hello, HelloKind, Incompatible,
    Invite, InviteToken, PROTO, Profile, RoomId, Roster, RosterEntry, Welcome, negotiate,
    normalize_name,
};
use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

/// Everything a Room Owner needs to open a Room. The caller supplies the
/// random `room_id` and `token`.
#[derive(Clone, Debug)]
pub struct OwnerConfig {
    pub id: EndpointId,
    pub relay_url: String,
    pub profile: Profile,
    pub room_id: RoomId,
    pub token: InviteToken,
    pub app_version: String,
    pub caps: Caps,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnerEvent {
    /// First control message on an incoming connection.
    Hello { from: Remote, hello: Hello },
    /// The Room Owner admits a pending joiner.
    Admit(EndpointId),
    /// The Room Owner declines a pending joiner.
    Decline(EndpointId),
    /// The connection to a Peer closed.
    Disconnected(EndpointId),
    /// A control message other than a `Hello` arrived from a Peer.
    Received {
        from: EndpointId,
        msg: ControlMessage,
    },
    /// The Room Owner edited its own Profile.
    SetProfile(Profile),
    /// A Member closed its link with `Leave`.
    Left(EndpointId),
    /// The Room Owner removes a Member.
    Remove(EndpointId),
    /// The Room Owner ends the Room, or leaves it.
    EndRoom,
    /// The Room Owner swaps the Invite token; the caller supplies it.
    ResetInvite(InviteToken),
}

struct Pending {
    relay_url: String,
    name: String,
    deadline: Duration,
}

/// The Room as its Room Owner runs it.
pub struct OwnerRoom {
    config: OwnerConfig,
    members: Vec<RosterEntry>,
    epoch: u64,
    pending: BTreeMap<EndpointId, Pending>,
    commands: VecDeque<Command>,
    ended: bool,
}

impl OwnerRoom {
    pub fn new(mut config: OwnerConfig) -> Self {
        config.profile.name = normalize_name(&config.profile.name);
        let owner = RosterEntry {
            endpoint_id: config.id,
            relay_url: config.relay_url.clone(),
            name: config.profile.name.clone(),
        };
        OwnerRoom {
            config,
            members: vec![owner],
            epoch: 1,
            pending: BTreeMap::new(),
            commands: VecDeque::new(),
            ended: false,
        }
    }

    /// The Room was ended; it refuses every knock.
    pub fn is_ended(&self) -> bool {
        self.ended
    }

    pub fn invite(&self) -> Invite {
        Invite {
            owner: self.config.id,
            relay_url: self.config.relay_url.clone(),
            room_id: self.config.room_id,
            token: self.config.token,
        }
    }

    /// Members in admission order, Room Owner first.
    pub fn members(&self) -> &[RosterEntry] {
        &self.members
    }

    pub fn roster(&self) -> Roster {
        Roster {
            epoch: self.epoch,
            members: self.members.clone(),
        }
    }

    pub fn poll_command(&mut self) -> Option<Command> {
        self.commands.pop_front()
    }

    /// When `tick` next has work to do.
    pub fn next_timeout(&self) -> Option<Duration> {
        self.pending.values().map(|p| p.deadline).min()
    }

    pub fn tick(&mut self, now: Duration) {
        let expired: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| p.deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            self.reject(id, CloseCode::AdmissionTimeout);
        }
    }

    pub fn handle(&mut self, now: Duration, event: OwnerEvent) {
        self.tick(now);
        match event {
            OwnerEvent::Hello { from, hello } => self.on_hello(now, from, hello),
            OwnerEvent::Admit(id) => self.admit(id),
            OwnerEvent::Decline(id) => self.reject(id, CloseCode::Declined),
            OwnerEvent::Disconnected(id) => {
                if self.pending.remove(&id).is_some() {
                    self.commands.push_back(Command::DropRequest { peer: id });
                }
            }
            OwnerEvent::Received {
                from,
                msg: ControlMessage::Profile(profile),
            } => self.rename(from, &profile.name),
            OwnerEvent::Received { .. } => {}
            OwnerEvent::SetProfile(profile) => {
                self.config.profile.name = normalize_name(&profile.name);
                let me = self.config.id;
                let name = self.config.profile.name.clone();
                self.rename(me, &name);
                let others: Vec<_> = self.members[1..].iter().map(|m| m.endpoint_id).collect();
                for to in others {
                    self.introduce(to);
                }
            }
            OwnerEvent::Left(id) => {
                self.disconnected_pending(id);
                self.drop_member(id, None);
            }
            OwnerEvent::Remove(id) => self.drop_member(id, Some(CloseCode::Removed)),
            OwnerEvent::EndRoom => self.end_room(),
            OwnerEvent::ResetInvite(token) => self.config.token = token,
        }
    }

    fn disconnected_pending(&mut self, id: EndpointId) {
        if self.pending.remove(&id).is_some() {
            self.commands.push_back(Command::DropRequest { peer: id });
        }
    }

    /// Takes a Member out of the roster and tells the others. `close` is
    /// the code to close its link with; `None` when it already closed.
    fn drop_member(&mut self, id: EndpointId, close: Option<CloseCode>) {
        let Some(at) = self
            .members
            .iter()
            .skip(1)
            .position(|m| m.endpoint_id == id)
        else {
            return;
        };
        self.members.remove(at + 1);
        self.epoch += 1;
        if let Some(code) = close {
            self.commands.push_back(Command::Close { to: id, code });
        }
        let roster = self.roster();
        for m in &self.members[1..] {
            self.commands.push_back(Command::Send {
                to: m.endpoint_id,
                msg: ControlMessage::Roster(roster.clone()),
            });
        }
    }

    fn end_room(&mut self) {
        self.ended = true;
        let waiting: Vec<_> = std::mem::take(&mut self.pending).into_keys().collect();
        for id in waiting {
            self.commands.push_back(Command::DropRequest { peer: id });
            self.commands.push_back(Command::Close {
                to: id,
                code: CloseCode::RoomEnded,
            });
        }
        for m in self.members.split_off(1) {
            self.commands.push_back(Command::Close {
                to: m.endpoint_id,
                code: CloseCode::RoomEnded,
            });
        }
    }

    fn welcome(&self) -> ControlMessage {
        ControlMessage::Welcome(Welcome {
            proto: PROTO,
            app_version: self.config.app_version.clone(),
            caps: self.config.caps,
        })
    }

    /// Our Profile, then our avatar, to a Member.
    fn introduce(&mut self, to: EndpointId) {
        self.commands.push_back(Command::Send {
            to,
            msg: ControlMessage::Profile(self.config.profile.clone()),
        });
        self.commands.push_back(Command::SendAvatar { to });
    }

    /// A Member's name changed: the roster follows and every other Member
    /// hears the new one.
    fn rename(&mut self, id: EndpointId, name: &str) {
        let name = normalize_name(name);
        let Some(entry) = self.members.iter_mut().find(|m| m.endpoint_id == id) else {
            return;
        };
        if entry.name == name {
            return;
        }
        entry.name = name;
        self.epoch += 1;
        let roster = self.roster();
        let to: Vec<_> = self.members[1..].iter().map(|m| m.endpoint_id).collect();
        for to in to {
            self.commands.push_back(Command::Send {
                to,
                msg: ControlMessage::Roster(roster.clone()),
            });
        }
    }

    fn is_member(&self, id: EndpointId) -> bool {
        self.members.iter().any(|m| m.endpoint_id == id)
    }

    fn on_hello(&mut self, now: Duration, from: Remote, hello: Hello) {
        let close = |code| Command::Close { to: from.id, code };
        let HelloKind::Knock {
            invite_token,
            mut profile,
        } = hello.kind
        else {
            // Members never dial the Room Owner: they reach it by knocking.
            self.commands.push_back(close(CloseCode::Refused));
            return;
        };
        profile.name = normalize_name(&profile.name);
        if let Compat::Incompatible { .. } = negotiate(PROTO, hello.proto) {
            self.commands.push_back(Command::Send {
                to: from.id,
                msg: ControlMessage::Incompatible(Incompatible {
                    proto: PROTO,
                    app_version: self.config.app_version.clone(),
                }),
            });
            self.commands.push_back(Command::NotifyIncompatible {
                peer: from.id,
                name: profile.name,
                proto: hello.proto,
                app_version: hello.app_version,
            });
            self.commands
                .push_back(close(CloseCode::ProtocolIncompatible));
            return;
        }
        if self.ended || hello.room_id != self.config.room_id || invite_token != self.config.token {
            self.commands.push_back(close(CloseCode::Refused));
            return;
        }
        // A repeat knock arrives on a new connection that supersedes the
        // old one. Answer on it; the request and its deadline stay as they were.
        let pending = self.pending.contains_key(&from.id);
        let member = self.is_member(from.id);
        if pending || member {
            self.commands.push_back(Command::Send {
                to: from.id,
                msg: self.welcome(),
            });
            if member {
                self.commands.push_back(Command::Send {
                    to: from.id,
                    msg: ControlMessage::Admitted(Admitted {
                        roster: self.roster(),
                    }),
                });
                self.introduce(from.id);
            }
            return;
        }
        if self.members.len() >= MAX_MEMBERS {
            self.commands.push_back(close(CloseCode::RoomFull));
            return;
        }
        let deadline = now + ADMISSION_TIMEOUT;
        self.commands.push_back(Command::Send {
            to: from.id,
            msg: self.welcome(),
        });
        self.commands.push_back(Command::AskOwner {
            peer: from.id,
            profile: profile.clone(),
            deadline,
        });
        self.pending.insert(
            from.id,
            Pending {
                relay_url: from.relay_url,
                name: profile.name,
                deadline,
            },
        );
    }

    fn admit(&mut self, id: EndpointId) {
        if self.members.len() >= MAX_MEMBERS {
            self.reject(id, CloseCode::RoomFull);
            return;
        }
        let Some(p) = self.pending.remove(&id) else {
            return;
        };
        self.commands.push_back(Command::DropRequest { peer: id });
        self.members.push(RosterEntry {
            endpoint_id: id,
            relay_url: p.relay_url,
            name: p.name,
        });
        self.epoch += 1;
        let roster = self.roster();
        for m in &self.members[1..] {
            let msg = if m.endpoint_id == id {
                ControlMessage::Admitted(Admitted {
                    roster: roster.clone(),
                })
            } else {
                ControlMessage::Roster(roster.clone())
            };
            self.commands.push_back(Command::Send {
                to: m.endpoint_id,
                msg,
            });
        }
        self.introduce(id);
        if self.members.len() >= MAX_MEMBERS {
            let waiting: Vec<_> = self.pending.keys().copied().collect();
            for id in waiting {
                self.reject(id, CloseCode::RoomFull);
            }
        }
    }

    fn reject(&mut self, id: EndpointId, code: CloseCode) {
        if self.pending.remove(&id).is_some() {
            self.commands.push_back(Command::Close { to: id, code });
            self.commands.push_back(Command::DropRequest { peer: id });
        }
    }
}
