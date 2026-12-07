#![no_main]

use libfuzzer_sys::fuzz_target;
use ruda_proto::Invite;

fuzz_target!(|text: &str| {
    if let Ok(invite) = Invite::parse(text) {
        assert_eq!(Invite::parse(&invite.to_link()), Ok(invite));
    }
});
