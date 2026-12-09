//! Invite payload and its one text encoding (`ruda://` link or bare base32).

use crate::bytes::split_array;
use crate::{EndpointId, InviteToken, RoomId};

/// Format version of the Invite payload.
pub const INVITE_VERSION: u8 = 1;
const LINK_PREFIX: &str = "ruda://join/";
const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
const FIXED_LEN: usize = 1 + 32 + 16 + 16;

impl<C> minicbor::Encode<C> for Invite {
    /// An Invite inside a control message is its binary layout as one byte
    /// string.
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut minicbor::Encoder<W>,
        _: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        e.bytes(&self.to_bytes())?.ok()
    }
}

impl<'b, C> minicbor::Decode<'b, C> for Invite {
    fn decode(d: &mut minicbor::Decoder<'b>, _: &mut C) -> Result<Self, minicbor::decode::Error> {
        Invite::from_bytes(d.bytes()?).map_err(|e| minicbor::decode::Error::message(e.to_string()))
    }
}

/// What a joiner needs to knock. Holds no IP address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invite {
    pub owner: EndpointId,
    /// The Room Owner's home Relay.
    pub relay_url: String,
    pub room_id: RoomId,
    pub token: InviteToken,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum InviteError {
    #[error("not base32")]
    Encoding,
    #[error("invite too short")]
    Truncated,
    #[error("unsupported invite version {0}")]
    UnsupportedVersion(u8),
    #[error("relay URL is not UTF-8")]
    RelayUrl,
}

impl Invite {
    /// Binary layout: version, owner, room id, token, relay URL (rest).
    fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(FIXED_LEN + self.relay_url.len());
        out.push(INVITE_VERSION);
        out.extend(self.owner.0);
        out.extend(self.room_id.0);
        out.extend(self.token.0);
        out.extend(self.relay_url.as_bytes());
        out
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, InviteError> {
        let (&version, rest) = bytes.split_first().ok_or(InviteError::Truncated)?;
        if version != INVITE_VERSION {
            return Err(InviteError::UnsupportedVersion(version));
        }
        if bytes.len() < FIXED_LEN {
            return Err(InviteError::Truncated);
        }
        let (owner, rest) = split_array(rest).ok_or(InviteError::Truncated)?;
        let (room_id, rest) = split_array(rest).ok_or(InviteError::Truncated)?;
        let (token, relay) = split_array(rest).ok_or(InviteError::Truncated)?;
        Ok(Invite {
            owner: EndpointId(owner),
            room_id: RoomId(room_id),
            token: InviteToken(token),
            relay_url: String::from_utf8(relay.to_vec()).map_err(|_| InviteError::RelayUrl)?,
        })
    }

    /// Copyable text: lowercase base32 without padding.
    pub fn to_text(&self) -> String {
        base32_encode(&self.to_bytes())
    }

    pub fn to_link(&self) -> String {
        format!("{LINK_PREFIX}{}", self.to_text())
    }

    /// Accepts a link or bare text, any case, surrounding whitespace ignored.
    pub fn parse(input: &str) -> Result<Self, InviteError> {
        let input = input.trim();
        let text = input
            .get(..LINK_PREFIX.len())
            .filter(|p| p.eq_ignore_ascii_case(LINK_PREFIX))
            .map_or(input, |_| &input[LINK_PREFIX.len()..]);
        Self::from_bytes(&base32_decode(text).ok_or(InviteError::Encoding)?)
    }
}

fn base32_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &b in bytes {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((acc >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((acc << (5 - bits)) & 31) as usize] as char);
    }
    out
}

fn base32_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 5 / 8);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        let v = ALPHABET.iter().position(|&a| a == c.to_ascii_lowercase())? as u32;
        acc = (acc << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    // Canonical unpadded base32 leaves under 5 spare bits, all zero.
    if bits >= 5 || acc & ((1 << bits) - 1) != 0 {
        return None;
    }
    Some(out)
}
