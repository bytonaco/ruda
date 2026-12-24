use crate::Command;
use ruda_proto::{
    Caps, Codec, ControlMessage, Delivery, EndpointId, KeyframeReason, Preset, ShareId,
    ShareSource, ShareState, ShareStatus, normalize_source_name,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// What the Room asks of the local media engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaCommand {
    StartShare {
        share_id: ShareId,
        preset: Preset,
        /// What the Room decided: HEVC only when every Member decodes it.
        codec: Codec,
    },
    /// Switch the live Share to `codec` with a new generation and an IDR.
    SwitchCodec {
        share_id: ShareId,
        codec: Codec,
    },
    /// Restarts the live Share's capture and encoder with the local
    /// Member's new settings, under the same Share and a new generation.
    ApplyShare {
        share_id: ShareId,
        /// Decided as for `StartShare`.
        codec: Codec,
    },
    StopShare {
        share_id: ShareId,
    },
    AddViewer {
        share_id: ShareId,
        viewer: EndpointId,
    },
    RemoveViewer {
        share_id: ShareId,
        viewer: EndpointId,
    },
    /// `viewer` asks for an IDR.
    KeyframeRequest {
        share_id: ShareId,
        viewer: EndpointId,
        reason: KeyframeReason,
    },
    /// The link to a watched Share's Sharer dropped: freeze its tile and
    /// mute its audio until frames come back.
    Stalled {
        share_id: ShareId,
    },
    /// A Viewer of the local Share lost a base frame: an LTR-P frame, or
    /// an IDR where the encoder has no LTR frame every Viewer acked.
    LtrRecovery {
        share_id: ShareId,
        viewer: EndpointId,
        /// The newest frame the Viewer decoded.
        last_good_frame_id: u64,
    },
    /// `viewer` decoded the local Share's LTR frame `frame_id`.
    LtrAck {
        share_id: ShareId,
        viewer: EndpointId,
        frame_id: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShareEvent {
    /// The Room's Members from the latest roster.
    Members(Vec<EndpointId>),
    /// A control message from a Member.
    Received {
        from: EndpointId,
        msg: ControlMessage,
    },
    /// The connection to a Member closed.
    Disconnected(EndpointId),
    /// A link to a Member works, for the first time or again after a drop.
    LinkUp(EndpointId),
    /// A link to a Member dropped; it may come back within grace. Its
    /// Share stays listed and watched.
    LinkDown(EndpointId),
    /// The media engine reports the local Share.
    MediaState(ShareState),
    /// The media engine reports what the local Share captures.
    MediaSource(ShareSource),
    /// A Member's capabilities, from its `Hello` or `Welcome`, which can
    /// arrive before it is in the roster.
    Caps {
        from: EndpointId,
        caps: Caps,
    },
    /// The local decoder gave up on HEVC: tell every Member.
    DecodeFailed,
    /// The local Member stops sharing.
    Stop,
    /// The local Member starts watching a Share.
    Watch(ShareId),
    Unwatch(ShareId),
    /// The local decoder needs an IDR for a watched Share.
    RequestKeyframe {
        share_id: ShareId,
        reason: KeyframeReason,
    },
    /// The local Share's layer policy changed what `viewer` gets.
    Delivery {
        share_id: ShareId,
        viewer: EndpointId,
        delivery: Delivery,
    },
    /// The local decoder lost a base frame of a watched Share.
    LtrRecovery {
        share_id: ShareId,
        last_good_frame_id: u64,
    },
    /// The local decoder decoded an LTR frame of a watched Share.
    LtrAck {
        share_id: ShareId,
        frame_id: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ShareError {
    #[error("a Member has at most one Share")]
    AlreadySharing,
}

struct Mine {
    share_id: ShareId,
    codec: Codec,
    state: Option<ShareState>,
    source: Option<ShareSource>,
    viewers: BTreeSet<EndpointId>,
}

/// One Member's view of the Room's Shares: its own Share and Viewers, and
/// the Shares other Members announce. A Member has at most one Share.
pub struct Shares {
    local: EndpointId,
    local_caps: Caps,
    /// What each Peer said it can do; none until its first `Hello`/`Welcome`.
    caps: BTreeMap<EndpointId, Caps>,
    members: BTreeSet<EndpointId>,
    mine: Option<Mine>,
    /// Live Shares by Sharer.
    remote: BTreeMap<EndpointId, ShareState>,
    /// What each Sharer says its Share captures.
    sources: BTreeMap<EndpointId, ShareSource>,
    watching: BTreeSet<ShareId>,
    /// What each watched Share's Sharer says our path gets.
    deliveries: BTreeMap<ShareId, Delivery>,
    /// Members whose link is down.
    down: BTreeSet<EndpointId>,
    /// The local Share that ended last, while no new one runs: told again
    /// to a Member whose link returns, as it may have missed the end
    /// (e.g. this Peer went to sleep).
    ended: Option<ShareState>,
    commands: VecDeque<Command>,
}

impl Shares {
    pub fn new(local: EndpointId) -> Self {
        Self::with_caps(local, Caps::empty())
    }

    /// `caps` are what this device can do: the launch-time probe.
    pub fn with_caps(local: EndpointId, caps: Caps) -> Self {
        Shares {
            local,
            local_caps: caps,
            caps: BTreeMap::new(),
            members: BTreeSet::new(),
            mine: None,
            remote: BTreeMap::new(),
            sources: BTreeMap::new(),
            watching: BTreeSet::new(),
            deliveries: BTreeMap::new(),
            down: BTreeSet::new(),
            ended: None,
            commands: VecDeque::new(),
        }
    }

    pub fn poll_command(&mut self) -> Option<Command> {
        self.commands.pop_front()
    }

    /// Starts the local Member's Share on H.264.
    pub fn start_share(&mut self, share_id: ShareId, preset: Preset) -> Result<(), ShareError> {
        self.start_share_codec(share_id, preset, Codec::H264)
    }

    /// Starts the local Member's Share on `wanted`. HEVC falls back to
    /// H.264 unless [`can_offer_hevc`](Self::can_offer_hevc).
    pub fn start_share_codec(
        &mut self,
        share_id: ShareId,
        preset: Preset,
        wanted: Codec,
    ) -> Result<(), ShareError> {
        if self.mine.is_some() {
            return Err(ShareError::AlreadySharing);
        }
        let codec = self.pick_codec(wanted);
        self.ended = None;
        self.mine = Some(Mine {
            share_id,
            codec,
            state: None,
            source: None,
            viewers: BTreeSet::new(),
        });
        self.media(MediaCommand::StartShare {
            share_id,
            preset,
            codec,
        });
        Ok(())
    }

    /// Applies new settings to the live Share, asking for `wanted`. The
    /// Share goes on: same id, and Viewers stay subscribed.
    pub fn apply_share(&mut self, wanted: Codec) {
        let codec = self.pick_codec(wanted);
        let Some(mine) = &mut self.mine else { return };
        mine.codec = codec;
        let share_id = mine.share_id;
        self.media(MediaCommand::ApplyShare { share_id, codec });
    }

    fn pick_codec(&self, wanted: Codec) -> Codec {
        if wanted == Codec::Hevc && self.can_offer_hevc() {
            Codec::Hevc
        } else {
            Codec::H264
        }
    }

    /// What this device can do now.
    pub fn local_caps(&self) -> Caps {
        self.local_caps
    }

    /// Other Members who keep HEVC from being offered: their caps lack HW
    /// HEVC decode, or are not known yet.
    pub fn hevc_blockers(&self) -> Vec<EndpointId> {
        self.members
            .iter()
            .filter(|id| {
                self.caps
                    .get(id)
                    .is_none_or(|c| !c.contains(Caps::HEVC_DECODE))
            })
            .copied()
            .collect()
    }

    /// Whether this Sharer encodes HEVC and every other Member decodes it.
    pub fn can_offer_hevc(&self) -> bool {
        self.local_caps.contains(Caps::HEVC_ENCODE) && self.hevc_blockers().is_empty()
    }

    /// A Member known to lack HEVC decode, which a live HEVC Share cannot
    /// serve. Members whose caps are not known yet are given the benefit of
    /// the doubt: their `Hello` comes before their first `Subscribe`.
    fn knows_a_blocker(&self) -> bool {
        self.members.iter().any(|id| {
            self.caps
                .get(id)
                .is_some_and(|c| !c.contains(Caps::HEVC_DECODE))
        })
    }

    fn check_codec(&mut self) {
        let blocked = self.knows_a_blocker();
        let Some(mine) = &mut self.mine else { return };
        if mine.codec == Codec::Hevc && blocked {
            mine.codec = Codec::H264;
            let share_id = mine.share_id;
            self.media(MediaCommand::SwitchCodec {
                share_id,
                codec: Codec::H264,
            });
        }
    }

    fn set_caps(&mut self, from: EndpointId, caps: Caps) {
        if self.caps.len() >= 4 * crate::MAX_MEMBERS && !self.caps.contains_key(&from) {
            let members = &self.members;
            self.caps.retain(|id, _| members.contains(id));
        }
        self.caps.insert(from, caps);
        self.check_codec();
    }

    /// Members watching the local Share.
    pub fn viewers(&self) -> Vec<EndpointId> {
        self.mine
            .as_ref()
            .map_or_else(Vec::new, |m| m.viewers.iter().copied().collect())
    }

    /// Other Members' Shares, by Sharer.
    pub fn shares(&self) -> Vec<(EndpointId, ShareState)> {
        self.remote.iter().map(|(id, s)| (*id, *s)).collect()
    }

    /// What `sharer`'s live Share captures, if it has said.
    pub fn source_of(&self, sharer: EndpointId) -> Option<&ShareSource> {
        let share_id = self.remote.get(&sharer)?.share_id;
        self.sources.get(&sharer).filter(|s| s.share_id == share_id)
    }

    /// Whether the link to this Member is down, e.g. to show its tile
    /// and sidebar row as reconnecting.
    pub fn is_reconnecting(&self, id: EndpointId) -> bool {
        self.down.contains(&id)
    }

    pub fn is_watching(&self, share_id: ShareId) -> bool {
        self.watching.contains(&share_id)
    }

    /// How much of a watched Share this Member's path gets, as its Sharer
    /// last said; every frame until it says otherwise.
    pub fn delivery(&self, share_id: ShareId) -> Delivery {
        self.deliveries
            .get(&share_id)
            .copied()
            .filter(|_| self.is_watching(share_id))
            .unwrap_or_default()
    }

    /// Whether a watched Share's frames should be arriving: it is live,
    /// its Sharer's link is up and the Sharer has not paused this
    /// Member's path. Only then may a stall ask for an IDR.
    pub fn expects_frames(&self, share_id: ShareId) -> bool {
        self.sharer_of(share_id).is_some_and(|sharer| {
            self.is_watching(share_id)
                && !self.down.contains(&sharer)
                && self.remote[&sharer].state == ShareStatus::Live
                && self.delivery(share_id) != Delivery::Paused
        })
    }

    fn media(&mut self, cmd: MediaCommand) {
        self.commands.push_back(Command::Media(cmd));
    }

    fn send(&mut self, to: EndpointId, msg: ControlMessage) {
        self.commands.push_back(Command::Send { to, msg });
    }

    fn sharer_of(&self, share_id: ShareId) -> Option<EndpointId> {
        self.remote
            .iter()
            .find(|(_, s)| s.share_id == share_id)
            .map(|(id, _)| *id)
    }

    /// The local Share id, if `share_id` names it.
    fn my_share(&self, share_id: ShareId) -> Option<ShareId> {
        self.mine
            .as_ref()
            .map(|m| m.share_id)
            .filter(|id| *id == share_id)
    }

    pub fn handle(&mut self, event: ShareEvent) {
        match event {
            ShareEvent::Members(list) => self.on_members(list),
            ShareEvent::Received { from, msg } => self.on_message(from, msg),
            ShareEvent::Disconnected(id) => self.member_gone(id),
            ShareEvent::LinkUp(id) => self.link_up(id),
            ShareEvent::LinkDown(id) => self.link_down(id),
            ShareEvent::MediaState(state) => self.on_media_state(state),
            ShareEvent::MediaSource(source) => self.on_media_source(source),
            ShareEvent::Caps { from, caps } => self.set_caps(from, caps),
            ShareEvent::DecodeFailed => {
                self.local_caps = Caps(self.local_caps.0 & !Caps::HEVC_DECODE.0);
                let caps = self.local_caps;
                for id in self.members.clone() {
                    self.send(id, ControlMessage::CapsChanged { caps });
                }
            }
            ShareEvent::Stop => {
                if let Some(mine) = &self.mine {
                    let share_id = mine.share_id;
                    self.media(MediaCommand::StopShare { share_id });
                }
            }
            ShareEvent::Watch(share_id) => {
                if let Some(sharer) = self.sharer_of(share_id)
                    && self.watching.insert(share_id)
                {
                    self.deliveries.remove(&share_id);
                    self.send(sharer, ControlMessage::Subscribe { share_id });
                }
            }
            ShareEvent::Unwatch(share_id) => {
                if self.watching.remove(&share_id)
                    && let Some(sharer) = self.sharer_of(share_id)
                {
                    self.send(sharer, ControlMessage::Unsubscribe { share_id });
                }
            }
            ShareEvent::RequestKeyframe { share_id, reason } => {
                self.send_to_sharer(
                    share_id,
                    ControlMessage::KeyframeRequest { share_id, reason },
                );
            }
            ShareEvent::LtrRecovery {
                share_id,
                last_good_frame_id,
            } => self.send_to_sharer(
                share_id,
                ControlMessage::LtrRecovery {
                    share_id,
                    last_good_frame_id,
                },
            ),
            ShareEvent::LtrAck { share_id, frame_id } => {
                self.send_to_sharer(share_id, ControlMessage::LtrAck { share_id, frame_id });
            }
            ShareEvent::Delivery {
                share_id,
                viewer,
                delivery,
            } => {
                if self.my_share(share_id).is_some() && self.viewers().contains(&viewer) {
                    self.send(viewer, ControlMessage::Delivery { share_id, delivery });
                }
            }
        }
    }

    /// Sends `msg` to the Sharer of a watched Share.
    fn send_to_sharer(&mut self, share_id: ShareId, msg: ControlMessage) {
        if self.watching.contains(&share_id)
            && let Some(sharer) = self.sharer_of(share_id)
        {
            self.send(sharer, msg);
        }
    }

    fn link_up(&mut self, id: EndpointId) {
        self.down.remove(&id);
        self.send_mine(id);
        if self.mine.is_none()
            && let Some(ended) = self.ended
        {
            self.send(id, ControlMessage::ShareState(ended));
        }
        // Reconnect means resubscribe: the Sharer starts us with an IDR.
        if let Some(share_id) = self.remote.get(&id).map(|s| s.share_id)
            && self.watching.contains(&share_id)
        {
            self.send(id, ControlMessage::Subscribe { share_id });
        }
    }

    /// Tells `to` about the local Share: its state, then its Source.
    fn send_mine(&mut self, to: EndpointId) {
        let Some(mine) = &self.mine else { return };
        let (state, source) = (mine.state, mine.source.clone());
        if let Some(state) = state {
            self.send(to, ControlMessage::ShareState(state));
            if let Some(source) = source {
                self.send(to, ControlMessage::ShareSource(source));
            }
        }
    }

    fn link_down(&mut self, id: EndpointId) {
        self.down.insert(id);
        self.remove_viewer(id);
        if let Some(share_id) = self.remote.get(&id).map(|s| s.share_id)
            && self.watching.contains(&share_id)
        {
            self.media(MediaCommand::Stalled { share_id });
        }
    }

    fn on_members(&mut self, list: Vec<EndpointId>) {
        let list: BTreeSet<_> = list.into_iter().filter(|id| *id != self.local).collect();
        for gone in self.members.difference(&list).copied().collect::<Vec<_>>() {
            self.member_gone(gone);
        }
        let joined: Vec<_> = list.difference(&self.members).copied().collect();
        self.members = list;
        for id in joined {
            self.send_mine(id);
        }
        // A joiner's caps may have come with its knock, before the roster.
        self.check_codec();
    }

    fn on_message(&mut self, from: EndpointId, msg: ControlMessage) {
        if !self.members.contains(&from) {
            return;
        }
        match msg {
            ControlMessage::ShareSource(mut source) => {
                // Only the live Share's Source counts, and the newest wins.
                let current = self.remote.get(&from).is_some_and(|s| {
                    s.share_id == source.share_id && s.generation <= source.generation
                });
                let newer = self.sources.get(&from).is_none_or(|old| {
                    old.share_id != source.share_id || old.generation <= source.generation
                });
                if current && newer {
                    source.name = normalize_source_name(&source.name);
                    self.sources.insert(from, source);
                }
            }
            ControlMessage::ShareState(state) => {
                let old = match state.state {
                    ShareStatus::Ended => {
                        self.sources.remove(&from);
                        self.remote.remove(&from)
                    }
                    _ => self.remote.insert(from, state),
                };
                if let Some(old) = old
                    && (old.share_id != state.share_id || state.state == ShareStatus::Ended)
                {
                    self.watching.remove(&old.share_id);
                }
            }
            ControlMessage::Subscribe { share_id } => {
                let Some(share_id) = self.my_share(share_id) else {
                    return;
                };
                let mine = self.mine.as_mut().expect("my_share matched");
                if mine.viewers.insert(from) {
                    self.media(MediaCommand::AddViewer {
                        share_id,
                        viewer: from,
                    });
                }
            }
            ControlMessage::Unsubscribe { share_id } => {
                if self.my_share(share_id).is_some() {
                    self.remove_viewer(from);
                }
            }
            ControlMessage::KeyframeRequest { share_id, reason }
                if self.my_share(share_id).is_some() && self.viewers().contains(&from) =>
            {
                self.media(MediaCommand::KeyframeRequest {
                    share_id,
                    viewer: from,
                    reason,
                });
            }
            ControlMessage::LtrRecovery {
                share_id,
                last_good_frame_id,
            } if self.my_share(share_id).is_some() && self.viewers().contains(&from) => {
                self.media(MediaCommand::LtrRecovery {
                    share_id,
                    viewer: from,
                    last_good_frame_id,
                });
            }
            ControlMessage::LtrAck { share_id, frame_id }
                if self.my_share(share_id).is_some() && self.viewers().contains(&from) =>
            {
                self.media(MediaCommand::LtrAck {
                    share_id,
                    viewer: from,
                    frame_id,
                });
            }
            ControlMessage::CapsChanged { caps } => self.set_caps(from, caps),
            ControlMessage::Delivery { share_id, delivery }
                if self.sharer_of(share_id) == Some(from) =>
            {
                self.deliveries.insert(share_id, delivery);
            }
            _ => {}
        }
    }

    fn remove_viewer(&mut self, viewer: EndpointId) {
        if let Some(mine) = &mut self.mine
            && mine.viewers.remove(&viewer)
        {
            let share_id = mine.share_id;
            self.media(MediaCommand::RemoveViewer { share_id, viewer });
        }
    }

    fn member_gone(&mut self, id: EndpointId) {
        self.down.remove(&id);
        self.caps.remove(&id);
        self.remove_viewer(id);
        self.sources.remove(&id);
        if let Some(old) = self.remote.remove(&id) {
            self.watching.remove(&old.share_id);
        }
    }

    fn on_media_source(&mut self, source: ShareSource) {
        let Some(mine) = &mut self.mine else { return };
        if mine.share_id != source.share_id {
            return;
        }
        mine.source = Some(source.clone());
        for id in self.members.clone() {
            self.send(id, ControlMessage::ShareSource(source.clone()));
        }
    }

    fn on_media_state(&mut self, state: ShareState) {
        let Some(mine) = &mut self.mine else { return };
        if mine.share_id != state.share_id {
            return;
        }
        if state.state == ShareStatus::Ended {
            self.mine = None;
            self.ended = Some(state);
        } else {
            // Media's word is final: an Apply may have kept the old codec.
            mine.codec = state.codec;
            mine.state = Some(state);
        }
        for id in self.members.clone() {
            self.send(id, ControlMessage::ShareState(state));
        }
    }
}
