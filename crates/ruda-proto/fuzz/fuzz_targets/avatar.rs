#![no_main]

use libfuzzer_sys::fuzz_target;
use ruda_proto::{AVATAR_SIZE, MAX_AVATAR, decode_avatar_stream};

// Any bytes either pass the avatar limits or are refused; never a panic.
fuzz_target!(|data: &[u8]| {
    if let Ok(jpeg) = decode_avatar_stream(data) {
        assert!(data.len() <= MAX_AVATAR);
        assert!(jpeg.len() < MAX_AVATAR);
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
        let _ = AVATAR_SIZE;
    }
});
