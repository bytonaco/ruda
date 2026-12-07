use crate::Command;
use ruda_proto::{
    Caps, CloseCode, ControlMessage, EndpointId, Hello, HelloKind, Incompatible, Invite, PROTO,
    Profile, Roster,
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
    state: JoinState,
    commands: VecDeque<Command>,
    incompatible: Option<Incompatible>,
}

impl Joiner {
    pub fn new(invite: Invite, profile: Profile, app_version: String, caps: Caps) -> Self {
        let owner = invite.owner;
        let hello = Hello {
            proto: PROTO,
            app_version,
            caps,
            room_id: invite.room_id,
            kind: HelloKind::Knock {
                invite_token: invite.token,
                profile,
            },
        };
        Joiner {
            owner,
            state: JoinState::Knocking,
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
    /// Show `ruda_proto::update_notice` with it.
    pub fn incompatible(&self) -> Option<&Incompatible> {
        self.incompatible.as_ref()
    }

    pub fn poll_command(&mut self) -> Option<Command> {
        self.commands.pop_front()
    }

    fn knocking(&self) -> bool {
        matches!(self.state, JoinState::Knocking | JoinState::Waiting)
    }

    pub fn handle(&mut self, event: JoinEvent) {
        if !self.knocking() {
            return;
        }
        match event {
            // Only the Room Owner's link speaks for the Room.
            JoinEvent::Received { from, .. } | JoinEvent::Closed { from, .. }
                if from != self.owner => {}
            JoinEvent::Received { msg, .. } => match msg {
                ControlMessage::Welcome(_) => self.state = JoinState::Waiting,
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
