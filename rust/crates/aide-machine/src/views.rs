//! The machine's views (AIP-157, docs/state-sync.md §3.1). The pure helpers
//! (BasicSession, BasicEvent, Preview) are aide-session's `machineviews`,
//! which the owner uses too; here are the machine's sizes and its tool
//! output's reading from the store. M1.4 wraps [`read_tool_output`] in
//! `Sessions.ReadToolOutput`, after finding the session for its caller.

use std::io::Read;

use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::ToolOutputChunk;
use connectrpc::ErrorCode;

use crate::store::Store;
use crate::{Result, cerr};

/// `inlineOutput`: bytes of a tool's output that stay in its event (FULL);
/// a longer output is kept whole beside it (tool_outputs).
pub(crate) const INLINE_OUTPUT: usize = 16 << 10;

/// `outputChunk`: bytes at most in one ToolOutputChunk.
pub(crate) const OUTPUT_CHUNK: usize = 64 << 10;

/// `ReadToolOutput`'s reading: sends a tool's whole output, as recorded, in
/// chunks: from beside its event when it is longer than its event holds,
/// else from its event. The first chunk goes before the rest is read.
pub(crate) fn read_tool_output(
    st: &Store,
    session_id: &str,
    call_id: &str,
    mut send: impl FnMut(ToolOutputChunk) -> Result<()>,
) -> Result<()> {
    let (size, mut out): (u64, Box<dyn Read + Send>) = match st.tool_output(session_id, call_id)? {
        Some(v) => v,
        None => {
            let mut found: Option<(u64, Box<dyn Read + Send>)> = None;
            let mut after = 0u64;
            while found.is_none() {
                let evs = st.events(session_id, after, 500)?;
                let Some(last) = evs.last() else {
                    return Err(cerr(ErrorCode::NotFound, format!("no output of {call_id} in session {session_id}")));
                };
                after = last.seq;
                for e in evs {
                    if let Some(Kind::ToolResult(r)) = e.kind
                        && r.call_id == call_id
                    {
                        let s = r.summary.into_bytes();
                        found = Some((s.len() as u64, Box::new(std::io::Cursor::new(s))));
                    }
                }
            }
            found.unwrap()
        }
    };
    let mut first = Some(ToolOutputChunk { size, ..Default::default() });
    loop {
        let mut data = vec![0u8; OUTPUT_CHUNK];
        let mut n = 0;
        while n < OUTPUT_CHUNK {
            match out.read(&mut data[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(crate::plain(e.to_string())),
            }
        }
        if n == 0 && first.is_none() {
            return Ok(());
        }
        let mut c = first.take().unwrap_or_default();
        data.truncate(n);
        c.data = data;
        send(c)?;
        if n < OUTPUT_CHUNK {
            return Ok(());
        }
    }
}
