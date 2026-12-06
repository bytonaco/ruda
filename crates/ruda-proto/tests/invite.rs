use ruda_proto::{EndpointId, Invite, InviteError, InviteToken, RoomId};

const TEXT: &str = "agvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkueirceirceirceirceirceircejceirceirceirceirceirceircnb2hi4dthixs64tfnrqxsltfpbqw24dmmu";

fn invite() -> Invite {
    Invite {
        owner: EndpointId([0xaa; 32]),
        relay_url: "https://relay.example".into(),
        room_id: RoomId([0x11; 16]),
        token: InviteToken([0x22; 16]),
    }
}

#[test]
fn text_is_lowercase_base32_of_versioned_payload() {
    assert_eq!(invite().to_text(), TEXT);
}

#[test]
fn link_wraps_the_same_text() {
    assert_eq!(invite().to_link(), format!("ruda://join/{TEXT}"));
}

#[test]
fn link_and_text_decode_back() {
    assert_eq!(Invite::parse(&invite().to_link()), Ok(invite()));
    assert_eq!(Invite::parse(&invite().to_text()), Ok(invite()));
}

#[test]
fn parse_tolerates_whitespace_and_case() {
    let pasted = format!("  {}\n", TEXT.to_uppercase());
    assert_eq!(Invite::parse(&pasted), Ok(invite()));
}

#[test]
fn parse_rejects_bad_input() {
    assert_eq!(Invite::parse("ruda://join/!!"), Err(InviteError::Encoding));
    assert_eq!(Invite::parse(&TEXT[..8]), Err(InviteError::Truncated));
    // A stray trailing character is corruption, not relay URL bytes.
    assert_eq!(
        Invite::parse(&format!("{TEXT}a")),
        Err(InviteError::Encoding)
    );
    assert_eq!(
        Invite::parse(&format!("{TEXT}b")),
        Err(InviteError::Encoding)
    );
    // Same payload with format version 2.
    let mut v2 = String::from("ak");
    v2.push_str(&TEXT[2..]);
    assert_eq!(Invite::parse(&v2), Err(InviteError::UnsupportedVersion(2)));
}
