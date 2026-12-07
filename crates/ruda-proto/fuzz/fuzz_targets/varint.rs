#![no_main]

use libfuzzer_sys::fuzz_target;
use ruda_proto::varint;

fuzz_target!(|data: &[u8]| {
    if let Some((value, used)) = varint::read(data) {
        assert!(used <= data.len());
        let mut again = Vec::new();
        varint::write(value, &mut again);
        assert_eq!(varint::read(&again), Some((value, again.len())));
    }
});
