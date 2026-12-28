//! What one connection to the relay may make it hold (`pkg/transport`'s
//! limits.go, 工单 #309), shared by both ends. What a session says (events,
//! attachments, outputs, however large) is bytes inside a tunnel, which the
//! relay passes on as the reader takes them, a window at a time: none of
//! these limits bounds it.

use aide_proto::aide::relay::v1::{StreamHeader, StreamRefusal};
use tokio::io::{AsyncWrite, AsyncWriteExt};

use crate::Error;
use crate::frame::write_frame;

/// `maxFrame`: a framed message (Hello, StreamHeader), some KB of
/// credentials. Past it, `FrameError::TooLarge` ("frame too large: N",
/// Go's `ErrFrameTooLarge`).
pub use crate::frame::MAX_FRAME;
/// `maxWebSocketMessage`: one WebSocket message. yamux writes a frame's
/// header and its body as one each, the body at most a stream's window.
pub use crate::ws::MAX_MESSAGE as MAX_WEBSOCKET_MESSAGE;

/// `MaxStreams`: how many streams a peer may hold open on its connection.
/// A device or an agent opens one to each machine and one to the relay,
/// however many calls it makes at a time.
pub const MAX_STREAMS: i32 = 128;
/// `MaxControlCall`: one call to the relay by an admitted peer. The largest
/// is a sealed message (256 KiB); the rest are cards, certs and lists.
pub const MAX_CONTROL_CALL: usize = 4 << 20;
/// `MaxPublicCall`: one by anybody (logging in, setting up).
pub const MAX_PUBLIC_CALL: usize = 1 << 20;
/// `MaxControlCalls`: calls one control stream carries at a time; more wait
/// for one to end.
pub const MAX_CONTROL_CALLS: u32 = 256;

/// The reasons the relay gives (StreamRefusal.reason, ErrorReason.reason):
/// the apps have words for them.
pub const REASON_BUSY: &str = "relay_busy";
pub const REASON_TOO_BIG: &str = "relay_too_big";

/// `tooBig`: what a connection ended for a WebSocket message past
/// `MAX_WEBSOCKET_MESSAGE` is, at either end.
pub fn too_big() -> Error {
    Error::Refused {
        reason: REASON_TOO_BIG.into(),
        message: format!(
            "a message on the connection to the server was larger than {} MiB",
            MAX_WEBSOCKET_MESSAGE >> 20
        ),
    }
}

/// `Refuse`: closes a stream that is not taken, saying why to an opener that
/// reads it (one whose header asks for it); the opener's tunnel then fails
/// with the reason in place of its first bytes.
pub async fn refuse<S: AsyncWrite + Unpin>(st: &mut S, h: &StreamHeader, key: &str, message: &str) {
    if h.takes_refusal {
        let r = StreamRefusal { reason: key.into(), message: message.into(), ..Default::default() };
        let _ = write_frame(st, &r).await;
    }
    // A yamux stream's shutdown is its Close: FIN, once what was written went.
    let _ = st.shutdown().await;
}
