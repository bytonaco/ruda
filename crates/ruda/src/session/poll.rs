//! The poll loop: moving bytes, timeouts, pings and leaving.

use super::{JOIN_DIAL_TIMEOUT, PING_EVERY, Role, RoomDriver};
use crate::state::JoinOutcome;
use ruda_media::Backend;
use ruda_proto::{CloseCode, EndpointId, FrameDecoder, encode_ping};
use ruda_room::{JoinEvent, JoinState, MemberEvent, MemberStatus, OwnerEvent, PeerLink};
use ruda_transport::{CloseReason, Connection, Transport};
use std::time::Duration;

impl<T: Transport, B: Backend> RoomDriver<T, B> {
    pub(super) fn owner_event(&mut self, now: Duration, event: OwnerEvent) {
        if let Role::Owner(room) = &mut self.role {
            room.handle(now, event);
        }
    }

    /// Ends whatever this Peer is doing and returns Home.
    pub(super) fn leave(&mut self) {
        let code = match &mut self.role {
            Role::Owner(room) => {
                room.handle(Duration::ZERO, OwnerEvent::EndRoom);
                CloseCode::RoomEnded
            }
            Role::Joiner { joiner, member, .. } => {
                match member {
                    Some(member) => member.handle(MemberEvent::Leave),
                    None => joiner.handle(JoinEvent::Cancel),
                }
                CloseCode::Leave
            }
            Role::Idle | Role::Ended(_) => CloseCode::Leave,
        };
        self.end_media();
        self.flush();
        for (_, (mut conn, _)) in std::mem::take(&mut self.links) {
            conn.close(code);
        }
        for (_, mut offer) in std::mem::take(&mut self.outgoing) {
            offer.conn.close(CloseCode::Leave);
        }
        self.invites.clear();
        self.requests.clear();
        self.avatars.clear();
        self.forgotten.clear();
        self.clocks.clear();
        self.notice = None;
        self.role = Role::Idle;
    }

    /// Peers this one has a working Room link to: as Room Owner, its
    /// Members; as a Member, the Room Owner and its mesh peers.
    pub fn linked(&self) -> Vec<EndpointId> {
        self.links
            .keys()
            .copied()
            .filter(|id| match &self.role {
                Role::Owner(room) => room.members().iter().any(|m| m.endpoint_id == *id),
                Role::Joiner {
                    member: Some(member),
                    ..
                } => member.peer_link(*id) == Some(PeerLink::Connected),
                _ => false,
            })
            .collect()
    }

    /// Keeps `conn` as the link to its Peer; a newer connection supersedes
    /// an older one.
    pub(super) fn store_link(&mut self, conn: T::Connection, dec: FrameDecoder) {
        let id = conn.remote_id();
        // Frame ids are per connection: the old link's queue means nothing
        // on the new one.
        self.media.queues.remove(&id);
        if let Some((mut old, _)) = self.links.insert(id, (conn, dec)) {
            old.close(CloseCode::Superseded);
        }
    }

    /// Moves bytes between the transport and the Room state machine.
    pub fn poll(&mut self, now: Duration) {
        self.media.now = now;
        if let Role::Joiner {
            member: Some(member),
            ..
        } = &mut self.role
        {
            member.tick(now);
        }
        self.watch_home_relay(now);
        self.poll_incoming(now);
        self.poll_outgoing(now);
        let ids: Vec<_> = self.links.keys().copied().collect();
        for id in ids {
            let Some((conn, dec)) = self.links.get_mut(&id) else {
                continue;
            };
            while let Some(bytes) = conn.recv_control() {
                dec.push(&bytes);
            }
            let relay_url = conn.remote_relay_url();
            let mut msgs = Vec::new();
            let mut malformed = false;
            loop {
                match dec.next_message() {
                    Ok(Some(msg)) => msgs.push(msg),
                    Ok(None) => break,
                    Err(_) => {
                        malformed = true;
                        break;
                    }
                }
            }
            let closed = conn.close_reason();
            for msg in msgs {
                self.on_message(now, id, &relay_url, msg);
            }
            if malformed && let Some((mut conn, _)) = self.links.remove(&id) {
                conn.close(CloseCode::InternalError);
                self.on_closed(now, id, None);
            } else if let Some(reason) = closed {
                self.links.remove(&id);
                if let (Role::Owner(room), CloseReason::Closed(CloseCode::Leave)) =
                    (&mut self.role, &reason)
                {
                    room.handle(now, OwnerEvent::Left(id));
                    continue;
                }
                let code = match reason {
                    CloseReason::Closed(code) => Some(code),
                    CloseReason::Lost => None,
                };
                self.on_closed(now, id, code);
            }
        }
        match &mut self.role {
            Role::Owner(room) => room.tick(now),
            Role::Joiner {
                member: Some(member),
                ..
            } => member.tick(now),
            _ => {}
        }
        self.flush();
        self.send_pings(now);
        self.pump_media(now);
        self.flush();
        self.sync_known();
        self.end_if_out();
        self.end_if_dial_stuck(now);
    }

    /// When iroh re-homes this Peer, the Room hears of it: a Member tells
    /// the Room Owner, which resends the roster.
    fn watch_home_relay(&mut self, now: Duration) {
        let url = self.transport.relay_url();
        if url.is_empty() || url == self.home_relay {
            return;
        }
        let first = self.home_relay.is_empty();
        self.home_relay = url.clone();
        if first {
            return;
        }
        match &mut self.role {
            Role::Owner(room) => room.handle(now, OwnerEvent::RelayChanged(url)),
            Role::Joiner {
                member: Some(member),
                ..
            } => member.handle(MemberEvent::RelayChanged(url)),
            _ => {}
        }
    }

    /// A knock that got no `Welcome` within [`JOIN_DIAL_TIMEOUT`] ends as
    /// "Can't reach this Room".
    fn end_if_dial_stuck(&mut self, now: Duration) {
        let Role::Joiner {
            joiner,
            member: None,
            started,
            ..
        } = &self.role
        else {
            return;
        };
        if *joiner.state() != JoinState::Knocking
            || now.saturating_sub(*started) < JOIN_DIAL_TIMEOUT
        {
            return;
        }
        if let Role::Joiner { joiner, .. } = &mut self.role {
            joiner.handle(JoinEvent::Cancel);
        }
        self.flush();
        for (_, (mut conn, _)) in std::mem::take(&mut self.links) {
            conn.close(CloseCode::Leave);
        }
        self.role = Role::Ended(JoinOutcome::Unreachable);
    }

    /// Ends the Room for this Member once its state machine is out of it:
    /// past grace, or closed by the Room Owner.
    fn end_if_out(&mut self) {
        let Role::Joiner {
            member: Some(member),
            ..
        } = &self.role
        else {
            return;
        };
        let outcome = match member.status() {
            MemberStatus::Disconnected => JoinOutcome::Disconnected,
            MemberStatus::Ended(CloseCode::Removed) => JoinOutcome::Removed,
            MemberStatus::Ended(CloseCode::Leave) => return,
            MemberStatus::Ended(_) => JoinOutcome::RoomEnded,
            _ => return,
        };
        self.flush();
        for (_, (mut conn, _)) in std::mem::take(&mut self.links) {
            conn.close(CloseCode::Leave);
        }
        self.role = Role::Ended(outcome);
    }

    /// Sends our own Pings; answering and learning is in `pump_media`.
    fn send_pings(&mut self, now: Duration) {
        let now_us = now.as_micros() as u64;
        if now < self.next_ping {
            return;
        }
        self.next_ping = now + PING_EVERY;
        for id in self.linked() {
            if let Some((conn, _)) = self.links.get_mut(&id) {
                let _ = conn.send_datagram(encode_ping(now_us));
            }
        }
    }
}
