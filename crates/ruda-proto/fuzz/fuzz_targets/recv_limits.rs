#![no_main]

use libfuzzer_sys::fuzz_target;
use ruda_proto::RecvLimits;

// Streams, datagrams and stream churn in any order never panic.
fuzz_target!(|data: &[u8]| {
    let mut limits = RecvLimits::default();
    for (i, &b) in data.iter().enumerate() {
        match b % 4 {
            0 => {
                limits.stream_opened();
            }
            1 => limits.stream_finished(),
            2 => {
                limits.check_datagram(usize::from(b) * 11);
            }
            _ => {
                limits.check_stream(&data[i..]);
            }
        }
    }
});
