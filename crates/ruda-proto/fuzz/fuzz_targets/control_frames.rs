#![no_main]

use libfuzzer_sys::fuzz_target;
use ruda_proto::{FrameDecoder, encode_frame};

// The control stream arrives in arbitrary chunks. Whatever decodes must
// survive a re-encode and decode unchanged.
fuzz_target!(|data: &[u8]| {
    let mut decoder = FrameDecoder::default();
    for chunk in data.chunks(7) {
        decoder.push(chunk);
        while let Ok(Some(msg)) = decoder.next_message() {
            let mut again = FrameDecoder::default();
            again.push(&encode_frame(&msg));
            assert_eq!(again.next_message(), Ok(Some(msg)));
        }
    }
});
