//! The 12-byte header: version, type, flags, stream id, length (big endian).

pub(crate) const HEADER_LEN: usize = 12;
pub(crate) const VERSION: u8 = 0;

pub(crate) const TYPE_DATA: u8 = 0;
pub(crate) const TYPE_WINDOW_UPDATE: u8 = 1;
pub(crate) const TYPE_PING: u8 = 2;
pub(crate) const TYPE_GO_AWAY: u8 = 3;

pub(crate) const FLAG_SYN: u16 = 1;
pub(crate) const FLAG_ACK: u16 = 2;
pub(crate) const FLAG_FIN: u16 = 4;
pub(crate) const FLAG_RST: u16 = 8;

pub(crate) const GO_AWAY_NORMAL: u32 = 0;
pub(crate) const GO_AWAY_PROTO_ERR: u32 = 1;
pub(crate) const GO_AWAY_INTERNAL_ERR: u32 = 2;

/// Both ends start every stream with this window.
pub(crate) const INITIAL_STREAM_WINDOW: u32 = 256 * 1024;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Header {
    pub version: u8,
    pub typ: u8,
    pub flags: u16,
    pub stream_id: u32,
    pub length: u32,
}

impl Header {
    pub fn new(typ: u8, flags: u16, stream_id: u32, length: u32) -> Self {
        Header { version: VERSION, typ, flags, stream_id, length }
    }

    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut b = [0u8; HEADER_LEN];
        b[0] = self.version;
        b[1] = self.typ;
        b[2..4].copy_from_slice(&self.flags.to_be_bytes());
        b[4..8].copy_from_slice(&self.stream_id.to_be_bytes());
        b[8..12].copy_from_slice(&self.length.to_be_bytes());
        b
    }

    pub fn decode(b: &[u8; HEADER_LEN]) -> Self {
        Header {
            version: b[0],
            typ: b[1],
            flags: u16::from_be_bytes([b[2], b[3]]),
            stream_id: u32::from_be_bytes([b[4], b[5], b[6], b[7]]),
            length: u32::from_be_bytes([b[8], b[9], b[10], b[11]]),
        }
    }
}
