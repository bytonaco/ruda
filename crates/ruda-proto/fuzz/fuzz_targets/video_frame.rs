#![no_main]

use libfuzzer_sys::fuzz_target;
use ruda_proto::{decode_video_frame, encode_video_frame};

fuzz_target!(|data: &[u8]| {
    if let Ok((header, payload)) = decode_video_frame(data) {
        let again = encode_video_frame(&header, payload);
        assert_eq!(decode_video_frame(&again), Ok((header, payload)));
    }
});
