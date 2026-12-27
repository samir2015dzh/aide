//! Framed messages (`transport.WriteFrame`/`ReadFrame`): a 4-byte big-endian
//! length, then the message. Admission and stream headers.

use std::io;

use buffa::Message;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// `transport.maxFrame`: some KB of credentials, at most.
pub const MAX_FRAME: usize = 1 << 20;

#[derive(Debug)]
pub enum FrameError {
    /// Past `MAX_FRAME`, written or read: "frame too large: N".
    TooLarge(usize),
    Io(io::Error),
    Decode(buffa::DecodeError),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::TooLarge(n) => write!(f, "frame too large: {n}"),
            FrameError::Io(e) => e.fmt(f),
            FrameError::Decode(e) => write!(f, "proto: {e}"),
        }
    }
}

impl From<io::Error> for FrameError {
    fn from(e: io::Error) -> Self {
        FrameError::Io(e)
    }
}

/// Writes m as one frame, in one write.
pub async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, m: &impl Message) -> Result<(), FrameError> {
    let b = m.encode_to_vec();
    if b.len() > MAX_FRAME {
        return Err(FrameError::TooLarge(b.len()));
    }
    let mut out = Vec::with_capacity(4 + b.len());
    out.extend_from_slice(&(b.len() as u32).to_be_bytes());
    out.extend_from_slice(&b);
    w.write_all(&out).await?;
    w.flush().await?;
    Ok(())
}

pub async fn read_frame<M: Message, R: AsyncRead + Unpin>(r: &mut R) -> Result<M, FrameError> {
    let mut hdr = [0u8; 4];
    r.read_exact(&mut hdr).await?;
    let n = u32::from_be_bytes(hdr) as usize;
    if n > MAX_FRAME {
        return Err(FrameError::TooLarge(n));
    }
    let mut b = vec![0u8; n];
    r.read_exact(&mut b).await?;
    M::decode_from_slice(&b).map_err(FrameError::Decode)
}
