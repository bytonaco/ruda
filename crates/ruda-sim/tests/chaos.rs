//! Chaos: random joins, drops, link loss and Shares against Room and media
//! invariants. Runs a few seeds on every PR; the nightly job sweeps fresh
//! seeds with `RUDA_SIM_SEEDS` and `RUDA_SIM_SEED_START`.

use ruda_media::preset_fps;
use ruda_proto::Preset;
use ruda_room::{JoinState, MAX_MEMBERS};
use ruda_sim::{PeerIx, Sim, check};
use ruda_transport::mem::LinkConfig;
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);
const MS: Duration = Duration::from_millis(1);

/// Small seeded generator for the script; the Sim keeps its own.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn frame_interval() -> Duration {
    Duration::from_secs(1) / preset_fps(Preset::Balanced)
}

#[test]
fn random_drops_joins_and_loss_keep_the_invariants() {
    check("random_drops_joins_and_loss_keep_the_invariants", |sim| {
        let mut dice = Dice(sim.seed() ^ 0xc4a0_5);
        let owner = sim.add_owner("Owner");
        let invite = sim.invite(owner);
        let mut joined: Vec<PeerIx> = Vec::new();
        let mut sharing: Option<(PeerIx, ruda_proto::ShareId)> = None;
        let mut epoch = 0;
        for step in 0..40 {
            match dice.below(6) {
                // A new Peer knocks; the Owner admits it if there is room.
                0 | 1 => {
                    let joiner = sim.add_joiner(&format!("Peer {step}"), invite.clone());
                    if sim.run_until(SECOND, |s| s.requests(owner).contains(&joiner)) {
                        if joined.len() + 1 < MAX_MEMBERS {
                            sim.admit(owner, joiner);
                            if sim.run_until(2 * SECOND, |s| {
                                matches!(s.join_state(joiner), JoinState::Admitted(_))
                            }) {
                                joined.push(joiner);
                            }
                        } else {
                            sim.decline(owner, joiner);
                        }
                    }
                }
                // A Member's connectivity drops, then returns.
                2 if !joined.is_empty() => {
                    let p = joined[dice.below(joined.len())];
                    sim.set_offline(p, true);
                    sim.run_for((dice.below(3000) as u32) * MS);
                    sim.set_offline(p, false);
                }
                // Link loss and delay between two Peers.
                3 if joined.len() >= 2 => {
                    let a = joined[dice.below(joined.len())];
                    let b = joined[dice.below(joined.len())];
                    if a != b {
                        sim.set_link(
                            a,
                            b,
                            LinkConfig {
                                delay: (10 + dice.below(70) as u32) * MS,
                                loss: dice.below(20) as f64 / 100.0,
                                ..LinkConfig::default()
                            },
                        );
                    }
                }
                // The Owner starts a Share and Members watch it.
                4 if sharing.is_none() => {
                    if let Ok(share) = sim.start_share(owner) {
                        sharing = Some((owner, share));
                        sim.run_for(200 * MS);
                        for &p in &joined {
                            sim.watch(p, share);
                        }
                    }
                }
                _ => {}
            }
            sim.run_for(500 * MS);

            if let Some(roster) = sim.roster(owner) {
                assert!(roster.members.len() <= MAX_MEMBERS, "Room over capacity");
                assert!(roster.epoch >= epoch, "roster epoch went back");
                epoch = roster.epoch;
            }
            assert!(
                sim.max_slot_wait() <= frame_interval(),
                "a frame waited {:?} in a slot",
                sim.max_slot_wait()
            );
        }
        // No queue ran away: frames pile up on a link only while it is
        // down (at most 3 s here) or delayed (at most 80 ms).
        let bound = (3080 * MS).div_duration_f64(frame_interval()).ceil() as u64 + 2;
        assert!(
            sim.max_frames_in_flight() <= bound,
            "{} frames in flight",
            sim.max_frames_in_flight()
        );
        assert_eq!(sim.decode_errors(owner), 0);
        let _ = sharing;
    });
}
