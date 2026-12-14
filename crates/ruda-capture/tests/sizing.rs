//! Sizing of a Windows capture frame pool against the content it shows.

use ruda_capture::sizing::{pool_size_for, readable_input};

#[test]
fn a_pool_keeps_its_size_while_the_content_matches() {
    assert_eq!(pool_size_for((800, 600), (800, 600)), None);
}

#[test]
fn a_pool_is_recreated_when_the_content_grows() {
    assert_eq!(pool_size_for((800, 600), (1600, 900)), Some((1600, 900)));
}

#[test]
fn a_pool_is_recreated_when_the_content_shrinks() {
    assert_eq!(pool_size_for((1600, 900), (800, 600)), Some((800, 600)));
}

#[test]
fn a_pool_is_never_recreated_at_zero_size() {
    assert_eq!(pool_size_for((800, 600), (0, 0)), Some((1, 1)));
    assert_eq!(pool_size_for((1, 1), (0, 0)), None);
}

#[test]
fn conversion_never_reads_past_the_texture() {
    // Content grew to 1600x900 but the frame is still 800x600.
    assert_eq!(readable_input((1600, 900), (800, 600)), (800, 600));
    assert_eq!(readable_input((1600, 400), (800, 600)), (800, 400));
}

#[test]
fn conversion_reads_all_the_content_when_it_fits() {
    assert_eq!(readable_input((640, 360), (800, 600)), (640, 360));
}
