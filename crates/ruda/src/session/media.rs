//! Glue between the Room's Shares and the media engine.

use super::{RoomDriver, problem};
use crate::avatar;
use crate::state::ShareProblem;
use ruda_media::{Backend, CodecChoice, MediaEvent, ShareSettings};
use ruda_proto::{
    Codec, Datagram, EndpointId, STREAM_AVATAR, ShareId, ShareState, ShareStatus, decode_datagram,
    encode_pong, is_avatar_clear,
};
use ruda_room::{MediaCommand, ShareEvent, Shares};
use ruda_transport::{Connection, Path, Stats, Transport};
use std::collections::BTreeMap;
use std::time::Duration;

impl<T: Transport, B: Backend> RoomDriver<T, B> {
    pub(super) fn share_event(&mut self, event: ShareEvent) {
        if let Some(shares) = &mut self.media.shares {
            shares.handle(event);
        }
    }

    /// Starts the Room's Shares once in a Room and tells them who is in it.
    pub(super) fn sync_members(&mut self) {
        let ids = self.member_ids();
        if ids.is_empty() {
            return;
        }
        let local = self.transport.local_id();
        let linked = self.linked();
        let caps = self.local_caps();
        let peer_caps = &self.media.peer_caps;
        let shares = self.media.shares.get_or_insert_with(|| {
            let mut shares = Shares::with_caps(local, caps);
            for (from, caps) in peer_caps {
                shares.handle(ShareEvent::Caps {
                    from: *from,
                    caps: *caps,
                });
            }
            shares
        });
        if ids != self.media.members {
            shares.handle(ShareEvent::Members(ids.clone()));
            self.media.members = ids;
        }
        // A dropped link keeps its Member's Share; its return resubscribes.
        if linked != self.media.linked {
            let old = std::mem::replace(&mut self.media.linked, linked.clone());
            for id in old.iter().filter(|id| !linked.contains(id)) {
                shares.handle(ShareEvent::LinkDown(*id));
            }
            for id in linked.iter().filter(|id| !old.contains(id)) {
                shares.handle(ShareEvent::LinkUp(*id));
            }
        }
    }

    /// Ends the local Share and every decode.
    pub(super) fn end_media(&mut self) {
        if let Some(handle) = self.media.engine.share() {
            self.media.engine.stop_share(handle.state().share_id);
        }
        for share_id in std::mem::take(&mut self.media.watched) {
            self.media.engine.unwatch(share_id);
        }
        while self.media.engine.poll_event().is_some() {}
        self.media.shares = None;
        self.media.decoding.clear();
        self.media.source = None;
        self.media.members.clear();
        self.media.linked.clear();
        self.media.error = None;
        self.media.audio_stopped = false;
        self.media.share_ended = false;
    }

    /// Carries out one media command from the Room's Shares.
    pub(super) fn apply_media(&mut self, cmd: MediaCommand) {
        let engine = &mut self.media.engine;
        match cmd {
            MediaCommand::StartShare {
                share_id,
                preset,
                codec,
            } => {
                let mut settings = self.media.settings;
                debug_assert_eq!(settings.preset(), preset);
                decided(&mut settings, codec);
                if let Err(e) =
                    engine.start_share_from(share_id, &settings, self.media.source.as_ref())
                {
                    self.media.error = Some(problem(&e));
                    // Let the Room's Shares forget the Share that never ran.
                    self.share_event(ShareEvent::MediaState(ShareState {
                        share_id,
                        generation: 0,
                        state: ShareStatus::Ended,
                        codec: Codec::H264,
                        preset,
                        width: 0,
                        height: 0,
                        fps: 0,
                        has_audio: false,
                    }));
                }
            }
            MediaCommand::SwitchCodec { share_id, codec } => {
                if let Err(e) = engine.switch_codec(share_id, codec) {
                    self.media.error = Some(problem(&e));
                }
            }
            MediaCommand::ApplyShare { share_id, codec } => {
                let mut settings = self.media.settings;
                decided(&mut settings, codec);
                if let Err(e) = engine.apply_settings(share_id, &settings, codec) {
                    self.media.error = Some(problem(&e));
                    // The old settings still run: show those.
                    if let Some(old) = engine.settings() {
                        self.media.settings = *old;
                    }
                }
            }
            MediaCommand::StopShare { share_id } => engine.stop_share(share_id),
            MediaCommand::AddViewer { share_id, viewer } => engine.add_viewer(share_id, viewer),
            MediaCommand::RemoveViewer { share_id, viewer } => {
                engine.remove_viewer(share_id, viewer)
            }
            MediaCommand::KeyframeRequest {
                share_id,
                viewer,
                reason,
            } => engine.keyframe_request(share_id, viewer, reason, self.media.now),
            MediaCommand::Stalled { share_id } => engine.stalled(share_id, self.media.now),
            MediaCommand::LtrRecovery {
                share_id,
                viewer,
                last_good_frame_id,
            } => engine.ltr_recovery(share_id, viewer, last_good_frame_id, self.media.now),
            MediaCommand::LtrAck {
                share_id,
                viewer,
                frame_id,
            } => engine.ltr_ack(share_id, viewer, frame_id),
        }
    }

    /// Hands media events to the Room's Shares and stops decodes of
    /// Shares no longer watched.
    pub(super) fn media_events(&mut self) {
        while let Some(event) = self.media.engine.poll_event() {
            let event = match event {
                MediaEvent::ShareState(state) => ShareEvent::MediaState(state),
                MediaEvent::ShareSource {
                    share_id,
                    generation,
                    source,
                } => {
                    ShareEvent::MediaSource(ruda_media::share_source(share_id, generation, &source))
                }
                MediaEvent::KeyframeNeeded { share_id, reason } => {
                    ShareEvent::RequestKeyframe { share_id, reason }
                }
                MediaEvent::Delivery {
                    share_id,
                    viewer,
                    delivery,
                } => ShareEvent::Delivery {
                    share_id,
                    viewer,
                    delivery,
                },
                MediaEvent::LtrRecovery {
                    share_id,
                    last_good_frame_id,
                } => ShareEvent::LtrRecovery {
                    share_id,
                    last_good_frame_id,
                },
                MediaEvent::LtrAck { share_id, frame_id } => {
                    ShareEvent::LtrAck { share_id, frame_id }
                }
                MediaEvent::DecodeFailed { .. } => {
                    self.media.lost_hevc_decode = true;
                    ShareEvent::DecodeFailed
                }
                // Read from the engine when the snapshot is taken.
                MediaEvent::SharerHint(_) => continue,
                MediaEvent::AudioStopped { .. } => {
                    self.media.audio_stopped = true;
                    continue;
                }
                MediaEvent::ShareFailed { reason, .. } => {
                    self.media.error = Some(ShareProblem::EncoderFailed(reason));
                    continue;
                }
                MediaEvent::CaptureRevoked { .. } => {
                    self.media.error = Some(ShareProblem::CaptureRevoked);
                    continue;
                }
            };
            self.share_event(event);
        }
        // A Share that changed codec gets a decoder of its new one.
        let changed: Vec<_> = self
            .media
            .shares
            .as_ref()
            .map(|s| {
                s.shares()
                    .into_iter()
                    .filter(|(_, st)| {
                        self.media
                            .decoding
                            .get(&st.share_id)
                            .is_some_and(|c| *c != st.codec)
                    })
                    .map(|(_, st)| (st.share_id, st.codec))
                    .collect()
            })
            .unwrap_or_default();
        for (share_id, codec) in changed {
            self.media.decoding.insert(share_id, codec);
            if let Err(e) = self.media.engine.retarget(share_id, codec) {
                self.media.error = Some(problem(&e));
            }
        }
        let shares = &self.media.shares;
        let gone: Vec<_> = self
            .media
            .watched
            .iter()
            .copied()
            .filter(|id| !shares.as_ref().is_some_and(|s| s.is_watching(*id)))
            .collect();
        for share_id in gone {
            // Gone from the Room, not just unwatched: "Share ended".
            if !shares
                .as_ref()
                .is_some_and(|s| s.shares().iter().any(|(_, st)| st.share_id == share_id))
            {
                self.media.share_ended = true;
            }
            self.media.watched.remove(&share_id);
            self.media.engine.unwatch(share_id);
        }
    }

    /// Moves video frames between the transport and the media engine.
    pub(super) fn pump_media(&mut self, now: Duration) {
        let now_us = now.as_micros() as u64;
        for (id, (conn, _)) in self.links.iter_mut() {
            while let Some(frame) = conn.recv_frame_timed() {
                let bytes = &frame.bytes;
                if bytes.first() == Some(&(STREAM_AVATAR as u8)) {
                    if is_avatar_clear(bytes) {
                        self.avatars.remove(id);
                        self.known.clear_avatar(id);
                    // Invalid or oversize avatars are dropped without a word.
                    } else if let Some(jpeg) = avatar::accept_stream(bytes) {
                        self.avatars.insert(*id, jpeg);
                    }
                } else {
                    self.media.engine.receive_frame(now, &frame);
                }
            }
            // The one place datagrams are read: Ping/Pong here, the rest
            // (Feedback) is media's.
            while let Some(bytes) = conn.recv_datagram() {
                match decode_datagram(&bytes) {
                    Some(Datagram::Ping { t0 }) => {
                        let _ = conn.send_datagram(encode_pong(t0, now_us, now_us));
                    }
                    Some(Datagram::Pong { t0, t1, t2 }) => {
                        self.clocks
                            .entry(*id)
                            .or_default()
                            .observe(t0, t1, t2, now_us);
                    }
                    None => self.media.engine.receive_datagram(now, *id, &bytes),
                }
            }
            let stats = conn.stats();
            log_link(&mut self.media.link_log, now, *id, &stats);
            self.media.engine.link_stats(now, *id, stats);
        }
        let sharers: BTreeMap<ShareId, EndpointId> = self
            .media
            .shares
            .as_ref()
            .map(|s| {
                s.shares()
                    .into_iter()
                    .map(|(sharer, state)| (state.share_id, sharer))
                    .collect()
            })
            .unwrap_or_default();
        // A watched Share frozen while it should be live asks for one IDR.
        if let Some(shares) = &self.media.shares {
            for &share_id in &self.media.watched {
                let expect = shares.expects_frames(share_id);
                self.media.engine.expect_frames(share_id, expect, now);
            }
        }
        self.media.engine.tick(now);
        for (share_id, bytes) in self.media.engine.poll_feedback(now) {
            if let Some((conn, _)) = sharers.get(&share_id).and_then(|s| self.links.get_mut(s)) {
                let _ = conn.send_datagram(bytes);
            }
        }
        if let Err(e) = self.media.engine.step(now) {
            self.media.error = Some(problem(&e));
            if let Some(handle) = self.media.engine.share() {
                self.media.engine.stop_share(handle.state().share_id);
            }
        }
        // Audio first: it never waits behind video.
        for (to, bytes) in self.media.engine.outgoing_audio() {
            if let Some((conn, _)) = self.links.get_mut(&to) {
                let _ = conn.send_datagram(bytes);
            }
        }
        for (to, out) in self.media.engine.outgoing(now) {
            if let Some((conn, _)) = self.links.get_mut(&to) {
                let queue = self.media.queues.entry(to).or_default();
                let _ = queue.send(now, out, conn);
            }
        }
    }
}

/// The Room decided the codec: HEVC only if every Member decodes it.
fn decided(settings: &mut ShareSettings, codec: Codec) {
    if codec == Codec::Hevc {
        settings.codec = CodecChoice::Hevc;
    } else if settings.codec == CodecChoice::Hevc {
        // Asked for HEVC, but not every Member decodes it.
        settings.codec = CodecChoice::H264;
    }
}

/// How often a link's stats are logged while it is up.
const LINK_LOG_EVERY: Duration = Duration::from_secs(10);

/// Logs a link's path whenever it changes, and its round trip and traffic
/// every [`LINK_LOG_EVERY`]: the log is where a user finds out whether a
/// connection went direct or stayed on a Relay.
fn log_link(
    log: &mut BTreeMap<EndpointId, (Path, Duration)>,
    now: Duration,
    id: EndpointId,
    stats: &Stats,
) {
    let name = |p: Path| match p {
        Path::Direct => "direct",
        Path::Relayed => "relayed",
    };
    let short: String = id.0.iter().take(4).map(|b| format!("{b:02x}")).collect();
    let rtt = stats.rtt.as_millis();
    match log.get_mut(&id) {
        None => {
            tracing::info!("link {short}: {}, rtt {rtt} ms", name(stats.path));
            log.insert(id, (stats.path, now));
        }
        Some((path, at)) if *path != stats.path => {
            tracing::info!(
                "link {short}: {} -> {}, rtt {rtt} ms",
                name(*path),
                name(stats.path)
            );
            *path = stats.path;
            *at = now;
        }
        Some((path, at)) if now.saturating_sub(*at) >= LINK_LOG_EVERY => {
            tracing::info!(
                "link {short}: {}, rtt {rtt} ms, {} KB delivered, {} deadline resets, {} superseded",
                name(*path),
                stats.delivered_bytes / 1024,
                stats.resets,
                stats.superseded
            );
            *at = now;
        }
        Some(_) => {}
    }
}
