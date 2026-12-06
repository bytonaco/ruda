/// Why a connection closed. The UI localizes these; no reason text is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CloseCode {
    Leave = 0,
    RoomEnded = 1,
    Removed = 2,
    DroppedAfterGrace = 3,
    ProtocolIncompatible = 4,
    Declined = 5,
    RoomFull = 6,
    AdmissionTimeout = 7,
    /// Deliberately generic: bad token, unknown Room, or not allowed.
    Refused = 8,
    Superseded = 9,
    InternalError = 10,
}

impl CloseCode {
    /// The number sent on the wire.
    pub fn code(self) -> u32 {
        self as u32
    }

    pub fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            0 => CloseCode::Leave,
            1 => CloseCode::RoomEnded,
            2 => CloseCode::Removed,
            3 => CloseCode::DroppedAfterGrace,
            4 => CloseCode::ProtocolIncompatible,
            5 => CloseCode::Declined,
            6 => CloseCode::RoomFull,
            7 => CloseCode::AdmissionTimeout,
            8 => CloseCode::Refused,
            9 => CloseCode::Superseded,
            10 => CloseCode::InternalError,
            _ => return None,
        })
    }
}
