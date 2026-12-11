//! Invite offers and first-message classification of new connections.

use super::{APP_VERSION, AVATAR_DEADLINE, FIRST_MESSAGE_TIMEOUT, OFFER_TIMEOUT, Role, RoomDriver};
use crate::state::{InviteOfferView, InviteState, UpdateNotice};
use ruda_media::Backend;
use ruda_proto::{
    CloseCode, Compat, ControlMessage, EndpointId, FrameDecoder, Hello, HelloKind, Incompatible,
    PROTO, Welcome, encode_avatar_clear, encode_avatar_stream, encode_frame, negotiate,
    normalize_name,
};
use ruda_transport::{Connection, Priority, Transport};
use std::time::Duration;

impl<T: Transport, B: Backend> RoomDriver<T, B> {
    /// Reads the acks of the offers this Room Owner sent: `Welcome` means
    /// delivered, and the dialer then closes with `Leave`.
    pub(super) fn poll_outgoing(&mut self, now: Duration) {
        let peers: Vec<_> = self.outgoing.keys().copied().collect();
        for peer in peers {
            let Some(offer) = self.outgoing.get_mut(&peer) else {
                continue;
            };
            while let Some(bytes) = offer.conn.recv_control() {
                offer.dec.push(&bytes);
            }
            let mut result = None;
            while result.is_none() {
                match offer.dec.next_message() {
                    Ok(Some(ControlMessage::Welcome(_))) => result = Some(InviteState::Sent),
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => result = Some(InviteState::Failed),
                }
            }
            if result.is_none() && (offer.conn.close_reason().is_some() || offer.deadline <= now) {
                result = Some(InviteState::Failed);
            }
            if let Some(state) = result {
                if let Some(mut offer) = self.outgoing.remove(&peer) {
                    offer.conn.close(CloseCode::Leave);
                }
                self.invites.insert(peer, state);
            }
        }
        self.lingering
            .retain_mut(|(conn, deadline)| match conn.close_reason() {
                Some(_) => false,
                None if *deadline <= now => {
                    conn.close(CloseCode::Leave);
                    false
                }
                None => true,
            });
    }

    /// Decides what each newly accepted connection is from its first message.
    pub(super) fn poll_incoming(&mut self, now: Duration) {
        while let Some(conn) = self.transport.accept() {
            self.incoming.push((conn, FrameDecoder::default(), now));
        }
        for (mut conn, mut dec, since) in std::mem::take(&mut self.incoming) {
            while let Some(bytes) = conn.recv_control() {
                dec.push(&bytes);
            }
            match dec.next_message() {
                Ok(Some(msg)) => self.classify(now, conn, dec, msg),
                Ok(None) if conn.close_reason().is_none() => {
                    if now.saturating_sub(since) >= FIRST_MESSAGE_TIMEOUT {
                        conn.close(CloseCode::Refused);
                    } else {
                        self.incoming.push((conn, dec, since));
                    }
                }
                Ok(None) => {}
                Err(_) => conn.close(CloseCode::InternalError),
            }
        }
    }

    /// An Invite offer is answered whatever this Peer is doing. Any other
    /// connection is a Room link, or refused outside a Room.
    fn classify(
        &mut self,
        now: Duration,
        mut conn: T::Connection,
        dec: FrameDecoder,
        msg: ControlMessage,
    ) {
        match msg {
            ControlMessage::Hello(hello) if matches!(hello.kind, HelloKind::InviteOffer { .. }) => {
                self.on_offer(now, conn, hello)
            }
            msg if matches!(self.role, Role::Owner(_) | Role::Joiner { .. }) => {
                // A joiner may be dialed by a Member that saw it admitted first.
                let from = conn.remote_id();
                let relay_url = conn.remote_relay_url();
                self.store_link(conn, dec);
                self.on_message(now, from, &relay_url, msg);
            }
            _ => conn.close(CloseCode::Refused),
        }
    }

    /// A Known Peer's Invite: acked and shown. Anyone else's, or one for a
    /// Room its sender does not own, is refused.
    fn on_offer(&mut self, now: Duration, mut conn: T::Connection, hello: Hello) {
        let from = conn.remote_id();
        let HelloKind::InviteOffer { invite, profile } = hello.kind else {
            return;
        };
        if self.known.get(&from).is_none()
            || invite.owner != from
            || invite.room_id != hello.room_id
        {
            conn.close(CloseCode::Refused);
            return;
        }
        if let Compat::Incompatible { .. } = negotiate(PROTO, hello.proto) {
            let msg = ControlMessage::Incompatible(Incompatible {
                proto: PROTO,
                app_version: APP_VERSION.into(),
            });
            let _ = conn.send_control(&encode_frame(&msg));
            conn.close(CloseCode::ProtocolIncompatible);
            let name = normalize_name(&profile.name);
            self.notice = Some(UpdateNotice::new(Some(name), &hello.app_version));
            return;
        }
        let welcome = ControlMessage::Welcome(Welcome {
            proto: PROTO,
            app_version: APP_VERSION.into(),
            caps: self.local_caps(),
        });
        let _ = conn.send_control(&encode_frame(&welcome));
        let mut name = normalize_name(&profile.name);
        if name.is_empty() {
            name = self
                .known
                .get(&from)
                .map(|p| p.name.clone())
                .unwrap_or_default();
        }
        self.offers.retain(|o| o.from != from);
        self.offers.push(InviteOfferView { from, name, invite });
        self.lingering.push((conn, now + OFFER_TIMEOUT));
    }

    /// Sends our avatar to `to`, or, without one, the stream that says so:
    /// a cleared avatar must not linger on the other side.
    pub(super) fn send_avatar(&mut self, to: EndpointId) {
        let stream = match &self.avatar {
            Some(jpeg) => match encode_avatar_stream(jpeg) {
                Ok(stream) => stream,
                Err(_) => return,
            },
            None => encode_avatar_clear(),
        };
        if let Some((conn, _)) = self.links.get_mut(&to) {
            let _ = conn.send_frame(stream, Priority::Base, AVATAR_DEADLINE);
        }
    }
}
