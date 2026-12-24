//! Read-only views of the driver: roster, Snapshot, diagnostics.

use super::{Role, RoomDriver};
use crate::diagnostics::ClockSync;
use crate::peers::display_name;
use crate::state::{
    HevcView, InviteOfferView, Joining, KnownPeerView, MemberLink, PeerDiag, Phase, RoomView,
    ShareView, Snapshot, SourceView,
};
use ruda_media::{Backend, GpuFrame, Slot, SourceKind};
use ruda_proto::{Caps, Codec, EndpointId, ShareId, normalize_source_name};
use ruda_room::{JoinState, MemberStatus, PeerLink};
use ruda_transport::{Connection, Transport};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

impl<T: Transport, B: Backend> RoomDriver<T, B> {
    /// Room Members and their Profile names, Room Owner first, apart from
    /// this Peer; empty outside a Room.
    fn roster_names(&self) -> Vec<(EndpointId, String)> {
        let local = self.transport.local_id();
        let named = |members: &[ruda_proto::RosterEntry]| {
            members
                .iter()
                .map(|m| (m.endpoint_id, m.name.clone()))
                .collect::<Vec<_>>()
        };
        let all = match &self.role {
            Role::Owner(room) => named(room.members()),
            Role::Joiner {
                member: Some(member),
                ..
            } => member
                .roster()
                .members
                .iter()
                .map(|m| {
                    (
                        m.endpoint_id,
                        member.name_of(m.endpoint_id).unwrap_or_default(),
                    )
                })
                .collect(),
            Role::Joiner { joiner, .. } => match joiner.state() {
                JoinState::Admitted(roster) => named(&roster.members),
                _ => Vec::new(),
            },
            Role::Idle | Role::Ended(_) => Vec::new(),
        };
        all.into_iter().filter(|(id, _)| *id != local).collect()
    }

    /// Every Peer in the Room this one reached is a Known Peer with its
    /// latest Profile; roster entries never connected to are not.
    pub(super) fn sync_known(&mut self) {
        let linked = self.linked();
        for (id, name) in self.roster_names() {
            if linked.contains(&id) && !self.forgotten.contains(&id) {
                let avatar = self.avatars.get(&id).map(Vec::as_slice);
                self.known.record(id, &name, avatar);
            }
        }
    }

    /// The home Relay the Room's roster lists for `id`.
    pub fn home_relay_of(&self, id: EndpointId) -> Option<String> {
        let find = |members: &[ruda_proto::RosterEntry]| {
            members
                .iter()
                .find(|m| m.endpoint_id == id)
                .map(|m| m.relay_url.clone())
        };
        match &self.role {
            Role::Owner(room) => find(room.members()),
            Role::Joiner {
                member: Some(member),
                ..
            } => find(&member.roster().members),
            Role::Joiner { joiner, .. } => match joiner.state() {
                JoinState::Admitted(roster) => find(&roster.members),
                _ => None,
            },
            Role::Idle | Role::Ended(_) => None,
        }
    }

    /// Peers whose connection to this Peer goes through a Relay.
    fn relayed_peers(&self) -> BTreeSet<EndpointId> {
        self.linked()
            .into_iter()
            .filter(|id| {
                self.links
                    .get(id)
                    .is_some_and(|(conn, _)| conn.stats().path == ruda_transport::Path::Relayed)
            })
            .collect()
    }

    /// Decoded frames of a watched Share, newest wins.
    pub fn display(&self, share_id: ShareId) -> Option<Arc<Slot<GpuFrame>>> {
        self.media.engine.display(share_id)
    }

    /// Whether a Share is live or watched, so the driver polls faster.
    pub fn media_active(&self) -> bool {
        self.media.engine.share().is_some() || !self.media.watched.is_empty()
    }

    /// Room Member ids, Room Owner first; empty outside a Room.
    pub(super) fn member_ids(&self) -> Vec<EndpointId> {
        let ids = |members: &[ruda_proto::RosterEntry]| {
            members.iter().map(|m| m.endpoint_id).collect::<Vec<_>>()
        };
        match &self.role {
            Role::Owner(room) => ids(room.members()),
            Role::Joiner {
                member: Some(member),
                ..
            } => ids(&member.roster().members),
            Role::Joiner { joiner, .. } => match joiner.state() {
                JoinState::Admitted(roster) => ids(&roster.members),
                _ => Vec::new(),
            },
            Role::Idle | Role::Ended(_) => Vec::new(),
        }
    }

    /// Adds what the Room's Shares look like from here.
    fn with_shares(&self, mut view: RoomView) -> RoomView {
        view.local = Some(self.transport.local_id());
        view.sharing = self.media.engine.share().is_some();
        view.share_error = self.media.error.clone();
        view.audio_stopped = self.media.audio_stopped && view.sharing;
        view.share_ended = self.media.share_ended;
        view.share_settings = view.sharing.then_some(self.media.settings);
        view.share_audio_apps = self.media.engine.audio_apps().cloned();
        view.share_started = self.media.started.filter(|_| view.sharing);
        view.share_source = self
            .media
            .engine
            .source()
            .map(|s| source_view(s.kind, &s.name));
        view.share_status = self.media.engine.share().map(|h| h.state().state);
        view.invites = self.invites.iter().map(|(id, st)| (*id, *st)).collect();
        if let Some(shares) = &self.media.shares {
            view.viewers = shares.viewers().len();
            view.audio_shares = shares
                .shares()
                .into_iter()
                .filter(|(_, state)| state.has_audio)
                .map(|(_, state)| state.share_id)
                .collect();
            view.muted_shares = view
                .audio_shares
                .iter()
                .copied()
                .filter(|id| self.media.engine.audio_muted(*id))
                .collect();
            view.shares = shares
                .shares()
                .into_iter()
                .map(|(sharer, state)| ShareView {
                    share_id: state.share_id,
                    sharer,
                    name: view
                        .member_ids
                        .iter()
                        .position(|id| *id == sharer)
                        .and_then(|i| view.members.get(i).cloned())
                        .unwrap_or_default(),
                    watching: shares.is_watching(state.share_id),
                    stall: self
                        .media
                        .engine
                        .tile(state.share_id, self.media.now)
                        .unwrap_or(ruda_media::Tile::Live),
                    delivery: shares.delivery(state.share_id),
                    codec: state.codec,
                    unsupported: state.codec == Codec::Unknown,
                    failed: self.media.engine.decode_failed(state.share_id),
                })
                .collect();
            view.statuses = shares
                .shares()
                .into_iter()
                .map(|(sharer, state)| (sharer, state.state))
                .collect();
            view.sources = shares
                .shares()
                .into_iter()
                .filter_map(|(sharer, _)| {
                    let s = shares.source_of(sharer)?;
                    Some((
                        sharer,
                        SourceView {
                            kind: s.kind,
                            name: s.name.clone(),
                        },
                    ))
                })
                .collect();
            view.hevc = HevcView {
                available: shares.can_offer_hevc(),
                encoder_missing: !shares.local_caps().contains(Caps::HEVC_ENCODE),
                blockers: shares
                    .hevc_blockers()
                    .into_iter()
                    .map(|id| {
                        view.member_ids
                            .iter()
                            .position(|m| *m == id)
                            .and_then(|i| view.members.get(i).cloned())
                            .unwrap_or_default()
                    })
                    .collect(),
                store_extension_missing: ruda_media::hevc_extension_missing(),
            };
        }
        view.hint = self.media.engine.hint();
        let relayed = self.relayed_peers();
        view.relayed = view
            .member_ids
            .iter()
            .map(|id| relayed.contains(id))
            .collect();
        view
    }

    pub fn snapshot(&self) -> Snapshot {
        let phase = match &self.role {
            Role::Idle => Phase::Home,
            Role::Ended(outcome) => Phase::JoinEnded(*outcome),
            Role::Owner(room) => Phase::Room(RoomView {
                owner: true,
                members: room.members().iter().map(|m| m.name.clone()).collect(),
                member_ids: room.members().iter().map(|m| m.endpoint_id).collect(),
                invite: room.invite().to_link(),
                requests: self.requests.clone(),
                links: room
                    .members()
                    .iter()
                    .map(|m| {
                        if room.reconnecting().contains(&m.endpoint_id) {
                            MemberLink::Reconnecting
                        } else {
                            MemberLink::Ok
                        }
                    })
                    .collect(),
                owner_away: None,
                reconnecting: false,
                ..Default::default()
            }),
            Role::Joiner {
                joiner,
                member,
                invite,
                deadline,
                ..
            } => match (member, joiner.state()) {
                (Some(member), _) => Phase::Room(RoomView {
                    owner: false,
                    members: member
                        .roster()
                        .members
                        .iter()
                        .map(|m| member.name_of(m.endpoint_id).unwrap_or_default())
                        .collect(),
                    member_ids: member
                        .roster()
                        .members
                        .iter()
                        .map(|m| m.endpoint_id)
                        .collect(),
                    invite: invite.clone(),
                    requests: Vec::new(),
                    links: member
                        .roster()
                        .members
                        .iter()
                        .map(|m| match member.peer_link(m.endpoint_id) {
                            Some(PeerLink::Reconnecting) => MemberLink::Reconnecting,
                            Some(PeerLink::Unreachable) => MemberLink::CantReach,
                            _ => MemberLink::Ok,
                        })
                        .collect(),
                    owner_away: match member.status() {
                        MemberStatus::OwnerAway { room_ends_at } => Some(room_ends_at),
                        _ => None,
                    },
                    reconnecting: matches!(member.status(), MemberStatus::Reconnecting { .. }),
                    ..Default::default()
                }),
                (None, JoinState::Admitted(roster)) => Phase::Room(RoomView {
                    owner: false,
                    members: roster.members.iter().map(|m| m.name.clone()).collect(),
                    member_ids: roster.members.iter().map(|m| m.endpoint_id).collect(),
                    invite: invite.clone(),
                    requests: Vec::new(),
                    links: vec![MemberLink::Ok; roster.members.len()],
                    owner_away: None,
                    reconnecting: false,
                    ..Default::default()
                }),
                _ => Phase::Joining(Joining {
                    deadline: *deadline,
                }),
            },
        };
        let phase = match phase {
            Phase::Room(view) => Phase::Room(self.with_shares(view)),
            other => other,
        };
        // Nicknames show wherever this device displays a Peer.
        let phase = match phase {
            Phase::Room(mut view) => {
                for (name, id) in view.members.iter_mut().zip(&view.member_ids) {
                    if let Some(known) = self.known.get(id) {
                        *name = display_name(known.nickname.as_deref(), name);
                    }
                }
                for share in &mut view.shares {
                    if let Some(known) = self.known.get(&share.sharer) {
                        share.name = display_name(known.nickname.as_deref(), &share.name);
                    }
                }
                Phase::Room(view)
            }
            other => other,
        };
        // Saved avatars first; what Peers sent this time is newer.
        let mut avatars: BTreeMap<EndpointId, Arc<[u8]>> = self
            .known
            .iter()
            .filter_map(|(id, peer)| Some((*id, peer.avatar.clone()?)))
            .collect();
        avatars.extend(
            self.avatars
                .iter()
                .map(|(id, jpeg)| (*id, Arc::from(jpeg.as_slice()))),
        );
        // Our own, so the Room shows it like anyone's.
        if let Some(jpeg) = &self.avatar {
            avatars.insert(self.transport.local_id(), Arc::from(jpeg.as_slice()));
        }
        Snapshot {
            phase,
            offline: None,
            notice: self.notice.clone(),
            avatars,
            known: self
                .known
                .iter()
                .map(|(id, peer)| KnownPeerView {
                    id: *id,
                    name: peer.name.clone(),
                    nickname: peer.nickname.clone(),
                    last_seen: peer.last_seen,
                })
                .collect(),
            local: Some(self.transport.local_id()),
            offers: self
                .offers
                .iter()
                .map(|offer| {
                    let nickname = self
                        .known
                        .get(&offer.from)
                        .and_then(|p| p.nickname.as_deref());
                    InviteOfferView {
                        name: display_name(nickname, &offer.name),
                        ..offer.clone()
                    }
                })
                .collect(),
            diagnostics: self.diagnostics(),
            relay_unreachable: self.transport.relay_unreachable(),
        }
    }

    /// What Ping/Pong and the transport know of each Peer in the Room.
    fn diagnostics(&self) -> Vec<PeerDiag> {
        self.linked()
            .into_iter()
            .filter_map(|id| {
                let (conn, _) = self.links.get(&id)?;
                let best = self.clocks.get(&id).and_then(ClockSync::best);
                Some(PeerDiag {
                    peer: id,
                    path: conn.stats().path,
                    rtt: best.map(|s| Duration::from_micros(s.rtt_us)),
                    offset_us: best.map(|s| s.offset_us),
                })
            })
            .collect()
    }
}

/// How a Source shows in the views.
fn source_view(kind: SourceKind, name: &str) -> SourceView {
    SourceView {
        kind: match kind {
            SourceKind::Display => ruda_proto::SourceKind::Display,
            SourceKind::Window => ruda_proto::SourceKind::Window,
        },
        name: normalize_source_name(name),
    }
}
