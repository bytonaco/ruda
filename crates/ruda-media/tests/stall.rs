//! What a Viewer's tile shows when its Share's frames stop.

use ruda_media::{STALL_UI_AFTER, StallWatch, Tile};
use std::time::Duration;

const MS: Duration = Duration::from_millis(1);
const SECOND: Duration = Duration::from_secs(1);

#[test]
fn a_flowing_share_is_live_with_sound() {
    let mut w = StallWatch::new();
    w.frame(SECOND);
    assert_eq!(w.tile(SECOND + 30 * MS), Tile::Live);
    assert!(!w.tile(SECOND).audio_muted());
}

#[test]
fn a_gap_freezes_the_tile_and_mutes_audio_at_once() {
    let mut w = StallWatch::new();
    w.frame(SECOND);
    w.gap(SECOND + 10 * MS);
    let tile = w.tile(SECOND + 10 * MS);
    assert_eq!(tile, Tile::Frozen);
    assert!(tile.audio_muted());
    assert!(!tile.dimmed());
}

#[test]
fn after_a_second_without_a_decodable_frame_it_dims_and_says_reconnecting() {
    let mut w = StallWatch::new();
    w.frame(SECOND);
    w.gap(SECOND + 10 * MS);
    assert_eq!(w.tile(SECOND + STALL_UI_AFTER - MS), Tile::Frozen);
    let tile = w.tile(SECOND + STALL_UI_AFTER);
    assert_eq!(tile, Tile::Reconnecting);
    assert!(tile.dimmed() && tile.audio_muted());
    assert_eq!(STALL_UI_AFTER, SECOND);
}

#[test]
fn frames_that_just_stop_also_end_in_reconnecting() {
    let mut w = StallWatch::new();
    w.frame(SECOND);
    assert_eq!(w.tile(2 * SECOND), Tile::Reconnecting);
}

#[test]
fn the_next_decoded_frame_makes_it_live_again() {
    let mut w = StallWatch::new();
    w.frame(SECOND);
    w.gap(SECOND);
    w.frame(5 * SECOND);
    assert_eq!(w.tile(5 * SECOND), Tile::Live);
}
