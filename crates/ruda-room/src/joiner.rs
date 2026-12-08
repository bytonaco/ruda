use crate::{Command, MAX_MEMBERS, Member, MemberConfig, MemberEvent};
use ruda_proto::{
    Caps, CloseCode, ControlMessage, EndpointId, Hello, HelloKind, Incompatible, Invite, PROTO,
    Profile, RoomId, Roster, normalize_name,
};
use std::collections::VecDeque;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JoinEvent {
    /// A control message arrived.
    Received {
        from: EndpointId,
        msg: ControlMessage,
    },
    /// A connection closed; `code` is `None` when it was lost, not closed.
    Closed {
        from: EndpointId,
        code: Option<CloseCode>,
    },
    /// The joiner backs out.
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JoinState {
    /// Hello sent, no reply yet.
    Knocking,
    /// The Room Owner has the request.
    Waiting,
    Admitted(Roster),
    Ended(JoinEnd),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JoinEnd {
    Closed(CloseCode),
    ConnectionLost,
    Cancelled,
}

/// A Peer knocking on a Room with an Invite.
pub struct Joiner {
    owner: EndpointId,
    room_id: RoomId,
    app_version: String,
    caps: Caps,
    state: JoinState,
    /// Hellos from other Peers before admission, for the Member to answer.
    early: Vec<(EndpointId, Hello)>,
    member_taken: bool,
    profile: Profile,
    commands: VecDeque<Command>,
    incompatible: Option<Incompatible>,
}

impl Joiner {
    pub fn new(invite: Invite, mut profile: Profile, app_version: String, caps: Caps) -> Self {
        profile.name = normalize_name(&profile.name);
        let owner = invite.owner;
        let room_id = invite.room_id;
        let hello = Hello {
            proto: PROTO,
            app_version: app_version.clone(),
            caps,
            room_id: invite.room_id,
            kind: HelloKind::Knock {
                invite_token: invite.token,
                profile: profile.clone(),
            },
        };
        Joiner {
            owner,
            room_id,
            app_version,
            caps,
            state: JoinState::Knocking,
            early: Vec::new(),
            member_taken: false,
            profile,
            incompatible: None,
            commands: VecDeque::from([
                Command::Connect {
                    to: owner,
                    relay_url: invite.relay_url,
                },
                Command::Send {
                    to: owner,
                    msg: ControlMessage::Hello(hello),
                },
            ]),
        }
    }

    pub fn state(&self) -> &JoinState {
        &self.state
    }

    /// The Room Owner's version, when it refused this one as incompatible.
    /// Show "uses Rudá X.Y · update" with it (`ruda_proto::short_version`).
    pub fn incompatible(&self) -> Option<&Incompatible> {
        self.incompatible.as_ref()
    }

    pub fn poll_command(&mut self) -> Option<Command> {
        self.commands.pop_front()
    }

    /// Once admitted, the Member that keeps this Peer's mesh links,
    /// handed out once. `id` is this Peer's own EndpointId.
    pub fn take_member(&mut self, id: EndpointId) -> Option<Member> {
        let JoinState::Admitted(roster) = &self.state else {
            return None;
        };
        if self.member_taken {
            return None;
        }
        self.member_taken = true;
        let config = MemberConfig {
            id,
            owner: self.owner,
            room_id: self.room_id,
            app_version: self.app_version.clone(),
            caps: self.caps,
        };
        let mut member = Member::new(config, roster.clone());
        member.set_profile(self.profile.clone());
        for (from, hello) in self.early.drain(..) {
            member.handle(MemberEvent::Received {
                from,
                msg: ControlMessage::Hello(hello),
            });
        }
        Some(member)
    }

    fn knocking(&self) -> bool {
        matches!(self.state, JoinState::Knocking | JoinState::Waiting)
    }

    pub fn handle(&mut self, event: JoinEvent) {
        if !self.knocking() {
            return;
        }
        match event {
            // A Member that saw us in a newer roster dialed early.
            JoinEvent::Received {
                from,
                msg: ControlMessage::Hello(hello),
            } if from != self.owner => {
                if self.early.len() < MAX_MEMBERS {
                    self.early.push((from, hello));
                }
            }
            // Only the Room Owner's link speaks for the Room.
            JoinEvent::Received { from, .. } if from != self.owner => {}
            JoinEvent::Closed { from, .. } if from != self.owner => {
                self.early.retain(|(id, _)| *id != from);
            }
            JoinEvent::Received { msg, .. } => match msg {
                ControlMessage::Welcome(_) => {
                    self.state = JoinState::Waiting;
                    // The knock carried the name; the avatar follows.
                    self.commands
                        .push_back(Command::SendAvatar { to: self.owner });
                }
                ControlMessage::Admitted(a) => self.state = JoinState::Admitted(a.roster),
                ControlMessage::Incompatible(i) => self.incompatible = Some(i),
                _ => {}
            },
            JoinEvent::Closed { code, .. } => {
                self.state =
                    JoinState::Ended(code.map_or(JoinEnd::ConnectionLost, JoinEnd::Closed));
            }
            JoinEvent::Cancel => {
                self.commands.push_back(Command::Close {
                    to: self.owner,
                    code: CloseCode::Leave,
                });
                self.state = JoinState::Ended(JoinEnd::Cancelled);
            }
        }
    }
}
