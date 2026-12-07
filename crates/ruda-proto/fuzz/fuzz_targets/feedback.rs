#![no_main]

use libfuzzer_sys::fuzz_target;
use ruda_proto::{MAX_FEEDBACK_FRAMES, decode_feedback, encode_feedback};

fuzz_target!(|data: &[u8]| {
    if let Ok(fb) = decode_feedback(data)
        && fb.frames.len() <= MAX_FEEDBACK_FRAMES
    {
        assert_eq!(decode_feedback(&encode_feedback(&fb)), Ok(fb));
    }
});
