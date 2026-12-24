//! Intents from the UI: the `handle` entry point and its helpers.

use super::{APP_VERSION, OFFER_TIMEOUT, OutgoingOffer, Role, RoomDriver, problem};
use crate::avatar;
use crate::state::{Intent, InviteState, JoinOutcome};
use ruda_media::{Backend, ShareSettings};
use ruda_proto::{
    CloseCode, Codec, ControlMessage, EndpointId, FrameDecoder, Hello, HelloKind, InviteToken,
    PROTO, Profile, RoomId, ShareId, encode_frame, normalize_name,
};
use ruda_room::{Joiner, MemberEvent, OwnerConfig, OwnerEvent, OwnerRoom, ShareEvent};
use ruda_transport::{Connection, Transport};
use std::time::Duration;

impl<T: Transport, B: Backend> RoomDriver<T, B> {
    pub fn handle(&mut self, now: Duration, intent: Intent) {
        match intent {
            Intent::CreateRoom { name } => {
                self.leave();
                let name = self.own_name(name);
                let room = OwnerRoom::new(OwnerConfig {
                    id: self.transport.local_id(),
                    relay_url: self.transport.relay_url(),
                    profile: Profile { name },
                    room_id: RoomId((self.entropy)()),
                    token: InviteToken((self.entropy)()),
                    app_version: APP_VERSION.into(),
                    caps: self.local_caps(),
                });
                self.role = Role::Owner(Box::new(room));
            }
            Intent::Join { invite, name } => {
                self.leave();
                self.offers.retain(|o| o.invite.owner != invite.owner);
                let name = self.own_name(name);
                self.last_knock = Some((invite.clone(), name.clone()));
                let owner = invite.owner;
                let text = invite.to_link();
                let joiner = Joiner::new(
                    invite,
                    Profile { name },
                    APP_VERSION.into(),
                    self.local_caps(),
                );
                self.role = Role::Joiner {
                    joiner: Box::new(joiner),
                    member: None,
                    owner,
                    invite: text,
                    deadline: None,
                    started: now,
                };
            }
            Intent::Admit(id) => self.owner_event(now, OwnerEvent::Admit(id)),
            Intent::Deny(id) => self.owner_event(now, OwnerEvent::Decline(id)),
            Intent::SetProfile { name, avatar } => self.set_profile(now, name, avatar),
            Intent::SetNickname { peer, nickname } => {
                self.known.set_nickname(peer, &nickname);
            }
            Intent::Forget(peer) => {
                self.known.forget(&peer);
                self.forgotten.insert(peer);
                self.offers.retain(|o| o.from != peer);
            }
            Intent::InviteKnownPeer(peer) => self.invite_known_peer(now, peer),
            Intent::DismissInvite(peer) => self.offers.retain(|o| o.from != peer),
            Intent::Remove(id) => self.owner_event(now, OwnerEvent::Remove(id)),
            Intent::ResetInvite => {
                let token = InviteToken((self.entropy)());
                self.owner_event(now, OwnerEvent::ResetInvite(token));
            }
            Intent::Leave => self.leave(),
            Intent::Rejoin => {
                if let (Role::Ended(JoinOutcome::Disconnected), Some((invite, name))) =
                    (&self.role, self.last_knock.clone())
                {
                    self.handle(now, Intent::Join { invite, name });
                }
            }
            Intent::ShareScreen => self.handle(now, Intent::StartShare(ShareSettings::default())),
            Intent::ApplyShare(settings) => {
                // The same settings change nothing: the Share goes on, so a
                // Change Source alone never restarts it.
                if self.media.engine.share().is_some() && settings == self.media.settings {
                    return;
                }
                if self.media.engine.share().is_none() {
                    self.handle(now, Intent::StartShare(settings));
                    return;
                }
                // The Share goes on under the same id: Viewers stay.
                self.media.audio_stopped = false;
                self.media.error = None;
                self.media.settings = settings;
                self.sync_members();
                if let Some(shares) = &mut self.media.shares {
                    shares.apply_share(settings.requested_codec());
                }
            }
            Intent::PickSource(source) => {
                self.media.source = Some(source.clone());
                if let Some(handle) = self.media.engine.share() {
                    let share_id = handle.state().share_id;
                    match self.media.engine.change_source(share_id, &source) {
                        Ok(()) => self.media.error = None,
                        Err(e) => self.media.error = Some(problem(&e)),
                    }
                }
            }
            Intent::StartShare(settings) => {
                self.media.audio_stopped = false;
                self.media.settings = settings;
                self.media.started = Some(now);
                self.sync_members();
                let bytes = (self.entropy)();
                let [b0, b1, b2, b3, b4, b5, b6, b7, ..] = bytes;
                let share_id = ShareId(u64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7]));
                if let Some(shares) = &mut self.media.shares
                    && shares
                        .start_share_codec(share_id, settings.preset(), settings.requested_codec())
                        .is_ok()
                {
                    self.media.error = None;
                }
            }
            Intent::StopSharing => {
                self.media.audio_stopped = false;
                self.media.source = None;
                self.share_event(ShareEvent::Stop);
            }
            Intent::Watch(share_id) => {
                let codec = self
                    .media
                    .shares
                    .as_ref()
                    .and_then(|s| {
                        s.shares()
                            .into_iter()
                            .find(|(_, st)| st.share_id == share_id)
                    })
                    .map_or(Codec::H264, |(_, st)| st.codec);
                // "Can't play this Share": a codec this build does not know.
                if codec != Codec::Unknown {
                    match self.media.engine.watch_codec(share_id, codec) {
                        Ok(()) => {
                            self.media.error = None;
                            self.media.watched.insert(share_id);
                            self.media.decoding.insert(share_id, codec);
                            self.share_event(ShareEvent::Watch(share_id));
                        }
                        Err(e) => self.media.error = Some(problem(&e)),
                    }
                }
            }
            Intent::Unwatch(share_id) => self.share_event(ShareEvent::Unwatch(share_id)),
            Intent::RetryWatch(share_id) => {
                if let Err(e) = self.media.engine.retry(share_id) {
                    self.media.error = Some(problem(&e));
                }
            }
            Intent::MuteShare(share_id, muted) => {
                self.media.engine.set_audio_muted(share_id, muted);
            }
            Intent::DismissAudioStopped => self.media.audio_stopped = false,
            Intent::SetAudioApps(apps) => {
                self.media.audio_stopped = false;
                self.media.engine.set_audio_apps(apps);
            }
            Intent::DismissShareEnded => self.media.share_ended = false,
            Intent::SystemSleep => self.sleep(now),
            Intent::SystemWake { asleep } => {
                // Members dropped this Room Owner after grace: the Room
                // is over.
                if matches!(self.role, Role::Owner(_)) && asleep > ruda_room::GRACE {
                    self.leave();
                }
            }
        }
        self.flush();
    }

    /// The system is going to sleep: the local Share stops (Viewers see
    /// "Share ended") and is not restarted on wake. Every link drops into
    /// the normal grace; Members redial after wake.
    fn sleep(&mut self, now: Duration) {
        self.media.audio_stopped = false;
        self.share_event(ShareEvent::Stop);
        self.flush();
        let ids: Vec<_> = self.links.keys().copied().collect();
        for id in ids {
            if let Some((mut conn, _)) = self.links.remove(&id) {
                // Not `Leave`: the other side keeps this Peer through grace.
                conn.close(CloseCode::InternalError);
                self.on_closed(now, id, None);
            }
        }
    }

    /// The Profile name to knock or open a Room with: the one the UI set,
    /// else the one the intent carries.
    fn own_name(&self, fallback: String) -> String {
        if self.name.is_empty() {
            fallback
        } else {
            self.name.clone()
        }
    }

    /// Stores the Profile and, in a Room, tells everyone live.
    fn set_profile(&mut self, now: Duration, name: String, avatar: Option<Vec<u8>>) {
        self.name = normalize_name(&name);
        self.avatar = avatar.filter(|a| avatar::check_decodes(a));
        let profile = Profile {
            name: self.name.clone(),
        };
        match &mut self.role {
            Role::Owner(room) => room.handle(now, OwnerEvent::SetProfile(profile)),
            Role::Joiner {
                member: Some(member),
                ..
            } => member.handle(MemberEvent::SetProfile(profile)),
            _ => {}
        }
    }

    /// Offers `peer` this Room's Invite over its own short connection,
    /// dialled by EndpointId alone: the Relay and addresses come from lookup.
    fn invite_known_peer(&mut self, now: Duration, peer: EndpointId) {
        let Role::Owner(room) = &self.role else {
            return;
        };
        if room.is_ended()
            || self.known.get(&peer).is_none()
            || room.members().iter().any(|m| m.endpoint_id == peer)
            || self.outgoing.contains_key(&peer)
        {
            return;
        }
        let invite = room.invite();
        let hello = ControlMessage::Hello(Hello {
            proto: PROTO,
            app_version: APP_VERSION.into(),
            caps: self.local_caps(),
            room_id: invite.room_id,
            kind: HelloKind::InviteOffer {
                invite,
                profile: Profile {
                    name: room.members()[0].name.clone(),
                },
            },
        });
        let sent = self.transport.connect(peer, "").and_then(|mut conn| {
            conn.send_control(&encode_frame(&hello))?;
            Ok(conn)
        });
        match sent {
            Ok(conn) => {
                self.invites.insert(peer, InviteState::Sending);
                self.outgoing.insert(
                    peer,
                    OutgoingOffer {
                        conn,
                        dec: FrameDecoder::default(),
                        deadline: now + OFFER_TIMEOUT,
                    },
                );
            }
            Err(_) => {
                self.invites.insert(peer, InviteState::Failed);
            }
        }
    }
}
