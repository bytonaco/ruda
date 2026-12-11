//! Handling of Room messages, closed links and outgoing flush.

use super::{Role, RoomDriver};
use crate::state::{JoinOutcome, JoinRequest, UpdateNotice};
use ruda_media::Backend;
use ruda_proto::{CloseCode, ControlMessage, EndpointId, FrameDecoder, Profile, encode_frame};
use ruda_room::{
    ADMISSION_TIMEOUT, Command, JoinEnd, JoinEvent, JoinState, MemberEvent, OwnerEvent, Remote,
    ShareEvent, Shares,
};
use ruda_transport::{Connection, Transport};
use std::time::Duration;

impl<T: Transport, B: Backend> RoomDriver<T, B> {
    pub(super) fn on_message(
        &mut self,
        now: Duration,
        from: EndpointId,
        relay_url: &str,
        msg: ControlMessage,
    ) {
        // Whatever a Peer says it can do is kept from its first `Hello` or
        // `Welcome`, even before the Room's Shares exist.
        let caps = match &msg {
            ControlMessage::Hello(h) => Some(h.caps),
            ControlMessage::Welcome(w) => Some(w.caps),
            ControlMessage::CapsChanged { caps } => Some(*caps),
            _ => None,
        };
        if let Some(caps) = caps {
            self.media.peer_caps.insert(from, caps);
            if !matches!(msg, ControlMessage::CapsChanged { .. }) {
                self.share_event(ShareEvent::Caps { from, caps });
            }
        }
        if matches!(
            msg,
            ControlMessage::CapsChanged { .. }
                | ControlMessage::ShareState(_)
                | ControlMessage::ShareSource(_)
                | ControlMessage::Subscribe { .. }
                | ControlMessage::Unsubscribe { .. }
                | ControlMessage::KeyframeRequest { .. }
        ) {
            self.sync_members();
            self.share_event(ShareEvent::Received { from, msg });
            return;
        }
        match &mut self.role {
            Role::Owner(room) => {
                if let ControlMessage::Hello(hello) = msg {
                    let from = Remote {
                        id: from,
                        relay_url: relay_url.to_string(),
                    };
                    room.handle(now, OwnerEvent::Hello { from, hello });
                } else {
                    room.handle(now, OwnerEvent::Received { from, msg });
                }
            }
            Role::Joiner {
                member: Some(member),
                ..
            } => member.handle(MemberEvent::Received { from, msg }),
            Role::Joiner {
                joiner,
                member,
                deadline,
                ..
            } => {
                joiner.handle(JoinEvent::Received { from, msg });
                if *joiner.state() == JoinState::Waiting && deadline.is_none() {
                    *deadline = Some(now + ADMISSION_TIMEOUT);
                }
                *member = joiner.take_member(self.transport.local_id()).map(|mut m| {
                    // An edit made while knocking has not reached the knock.
                    if !self.name.is_empty() {
                        m.set_profile(Profile {
                            name: self.name.clone(),
                        });
                    }
                    Box::new(m)
                });
            }
            Role::Idle | Role::Ended(_) => {}
        }
    }

    pub(super) fn on_closed(&mut self, now: Duration, from: EndpointId, code: Option<CloseCode>) {
        self.clocks.remove(&from);
        match &mut self.role {
            Role::Owner(room) => room.handle(now, OwnerEvent::Disconnected(from)),
            Role::Joiner {
                joiner,
                member,
                owner,
                ..
            } => {
                if let Some(member) = member {
                    // Admitted: the Member keeps every link through grace.
                    member.handle(match code {
                        Some(code) => MemberEvent::ClosedWith { from, code },
                        None => MemberEvent::Closed { from },
                    });
                    if *owner != from {
                        joiner.handle(JoinEvent::Closed { from, code });
                    }
                    return;
                }
                if *owner != from {
                    joiner.handle(JoinEvent::Closed { from, code });
                    return;
                }
                joiner.handle(JoinEvent::Closed { from, code });
                let outcome = match joiner.state() {
                    JoinState::Ended(end) => outcome(end),
                    _ => return,
                };
                if outcome == JoinOutcome::Incompatible
                    && let Some(theirs) = joiner.incompatible()
                {
                    self.notice = Some(UpdateNotice::new(None, &theirs.app_version));
                }
                // The Room is over for this Peer: let go of the mesh too.
                if let Some(member) = member {
                    member.handle(MemberEvent::Leave);
                }
                self.flush();
                for (_, (mut conn, _)) in std::mem::take(&mut self.links) {
                    conn.close(CloseCode::Leave);
                }
                self.role = Role::Ended(outcome);
            }
            Role::Idle | Role::Ended(_) => {}
        }
    }

    pub(super) fn flush(&mut self) {
        loop {
            let cmd = match &mut self.role {
                Role::Owner(room) => room.poll_command(),
                Role::Joiner { joiner, member, .. } => joiner
                    .poll_command()
                    .or_else(|| member.as_mut().and_then(|m| m.poll_command())),
                Role::Idle | Role::Ended(_) => None,
            };
            let cmd = match cmd {
                Some(cmd) => Some(cmd),
                None => {
                    // Roster changes reach the Shares before their commands.
                    self.sync_members();
                    self.media_events();
                    self.media.shares.as_mut().and_then(Shares::poll_command)
                }
            };
            let Some(cmd) = cmd else { return };
            match cmd {
                Command::Connect { to, relay_url } => {
                    match self.transport.connect(to, &relay_url) {
                        Ok(conn) => self.store_link(conn, FrameDecoder::default()),
                        Err(_) => match &mut self.role {
                            Role::Joiner {
                                member: Some(member),
                                ..
                            } => member.handle(MemberEvent::Closed { from: to }),
                            _ => self.role = Role::Ended(JoinOutcome::Unreachable),
                        },
                    }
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
                Command::AskOwner {
                    peer,
                    profile,
                    deadline,
                } => self.requests.push(JoinRequest {
                    peer,
                    name: profile.name,
                    deadline,
                }),
                Command::DropRequest { peer } => self.requests.retain(|r| r.peer != peer),
                Command::NotifyIncompatible {
                    name, app_version, ..
                } => self.notice = Some(UpdateNotice::new(Some(name), &app_version)),
                Command::SendAvatar { to } => self.send_avatar(to),
                Command::Media(cmd) => self.apply_media(cmd),
            }
        }
    }
}

fn outcome(end: &JoinEnd) -> JoinOutcome {
    match end {
        JoinEnd::Closed(code) => JoinOutcome::from_close(*code),
        JoinEnd::ConnectionLost | JoinEnd::Cancelled => JoinOutcome::Unreachable,
    }
}
