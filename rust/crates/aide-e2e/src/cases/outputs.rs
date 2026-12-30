use std::time::{Duration, Instant};

use aide_e2e::*;
use buffa::Message;
use sv1::{EventView, SessionView};

/// What the fake agent's "output n" prints.
fn fake_output(n: usize) -> String {
    let mut s: String = (1..=n / 27 + 1).map(|i| format!("line {i:07} of the output\n")).collect();
    s.truncate(n - 4);
    s + "END\n"
}

/// docs/state-sync.md, step 3: on this Mac and on another machine, a
/// conversation opened as the apps open it (BASIC) carries a tool's output as
/// a three-line preview with its size, and the row opened reads it whole
/// (ReadToolOutput): 64 KiB as printed, 3 MiB as its first and last 512 KiB;
/// the first bytes of one on this Mac come in milliseconds. Callers from
/// before views (the CLI) see what they saw: the first 16 KiB. Lists in the
/// BASIC view leave out what they do not show. Deleting the session takes its
/// outputs with it.
pub fn TestToolOutputs(t: &T) {
    let (w, vps) = OwnerMac::far_with_vps(t, millis(0));
    let app = w.app();
    w.add_project(&vps.id, "demo", &git_repo(t, &[("README.md", "# vps\n")]));
    let ask = |session: &str, call: &str| {
        let req = lv1::ReadToolOutputRequest { session_id: session.into(), call_id: call.into(), ..Default::default() };
        app.read_tool_output(req)
    };
    // A tool's output read whole: how long until its first bytes, its size
    // as they say, and all of it.
    let read_whole = |session: &str, call: &str| {
        let began = Instant::now();
        let stream = ask(session, call).or_fatal(t, "read an output");
        let first = stream.wait(t, MINUTE, call, |_| true);
        let took = began.elapsed();
        let rest = stream.all(t, MINUTE);
        let all: Vec<u8> = first.data.iter().copied().chain(rest.into_iter().flat_map(|c| c.data)).collect();
        (took, first.size, String::from_utf8_lossy(&all).into_owned())
    };
    let first_bytes = |session: &str, call: &str| -> Duration {
        let began = Instant::now();
        let stream = ask(session, call).or_fatal(t, "read an output");
        stream.wait(t, MINUTE, call, |_| true);
        began.elapsed()
    };

    let wants = [fake_output(65536), fake_output(3 << 20), fake_output(58)];
    for project in ["owner-mac/demo", "vps-1/demo"] {
        let prompt = "output 65536\noutput 3145728\noutput 58\nsay done";
        let (s, r) = w.start_session(MINUTE, &["--project", project, "--prompt", prompt, "--wait"]);
        if s.status != "idle" {
            fatal!(t, "{project}: {r:?}");
        }
        let id = s.session_id.as_str();
        let results = |view: EventView| -> Vec<sv1::ToolResult> {
            let req =
                lv1::StreamSessionEventsRequest { session_id: id.into(), view: view.into(), ..Default::default() };
            let events = app.stream_session_events(req).or_fatal(t, "its events").all(t, MINUTE);
            let result = |e: sv1::SessionEvent| match e.kind {
                Some(EventKind::ToolResult(r)) => Some(*r),
                _ => None,
            };
            events.into_iter().filter_map(result).collect()
        };
        let basic = results(EventView::EVENT_VIEW_BASIC);
        if basic.len() != 3 {
            fatal!(t, "{project}: {} tool results", basic.len());
        }
        for (i, (r, want)) in basic.iter().zip(&wants).enumerate() {
            let preview = want.lines().take(3).collect::<Vec<_>>().join("\n");
            if i < 2 && (!r.preview || r.summary != preview || r.size < 65536) {
                error!(
                    t,
                    "{project}: output {i}: preview {}, {} of {}: {:?}",
                    r.preview,
                    r.summary.len(),
                    r.size,
                    r.summary
                );
            }
            if i == 2 && (r.preview || r.summary != *want) {
                error!(t, "{project}: the short output: {r:?}");
            }
            let (mut first, size, whole) = read_whole(id, &r.call_id);
            // 3 MiB: its first and last 512 KiB.
            let half = (512 << 10) - 64;
            let right = if i == 1 {
                whole.starts_with(&want[..half])
                    && whole.ends_with(&want[want.len() - half..])
                    && whole.contains("bytes left out")
                    && whole.len() <= (1 << 20) + 64
            } else {
                whole == *want
            };
            if !right {
                error!(t, "{project}: output {i} read as {} bytes, of {}", whole.len(), want.len());
            }
            if size != whole.len() as u64 {
                error!(t, "{project}: output {i}: first chunk says {size} bytes, read {}", whole.len());
            }
            let here = project == "owner-mac/demo";
            if here {
                // Of the best of three reads: a busy machine (CI) stalls one
                // now and then, while reading it whole first, or through the
                // relay, makes each slow.
                first = first.min(first_bytes(id, &r.call_id)).min(first_bytes(id, &r.call_id));
            }
            t.log(format_args!("{project}: output {i} ({} bytes): first bytes after {first:.1?}", whole.len()));
            if here && first > millis(50) {
                error!(t, "first bytes of an output on this Mac after {first:?}, want at most 50ms");
            }
        }
        // What callers from before views see.
        let full = results(EventView::EVENT_VIEW_UNSPECIFIED);
        let r = &full[0];
        if r.preview || !r.truncated || r.summary.len() != 16 << 10 || r.size != 65536 {
            error!(t, "{project}: unspecified view: {}, truncated {}, size {}", r.summary.len(), r.truncated, r.size);
        }
        let out = w.cli(MINUTE, &["session", "events", id, "-o", "json"]);
        if out.code != 0 || !out.stdout.contains("line 0000001") {
            error!(t, "{project}: the CLI's events: {out:?}");
        }
    }

    // A BASIC list leaves out the replies, which no list shows.
    let list = |view: SessionView| {
        let req = lv1::ListSessionsRequest { limit: 50, view: view.into(), ..Default::default() };
        app.list_sessions(req).or_fatal(t, "list").sessions
    };
    let basic = list(SessionView::SESSION_VIEW_BASIC);
    if basic.len() != 2 {
        fatal!(t, "list: {basic:?}");
    }
    for s in &basic {
        if !s.result.is_empty() || !s.progress.last_message_excerpt.is_empty() {
            error!(t, "a BASIC session carries its reply: {:?} {:?}", s.result, s.progress.last_message_excerpt);
        }
    }
    let mut sizes: Vec<usize> = basic.iter().map(|s| s.encode_to_vec().len()).collect();
    sizes.sort();
    t.log(format_args!("BASIC sessions: {sizes:?} bytes"));
    if sizes[0] > 400 {
        error!(t, "a BASIC session is {} bytes, want at most 400", sizes[0]);
    }
    if list(SessionView::SESSION_VIEW_UNSPECIFIED)[0].result.is_empty() {
        t.error("an unspecified view leaves out the reply");
    }

    // Deleted, its outputs go too.
    let id = basic[0].session_id.as_str();
    let req = lv1::DeleteSessionRequest { session_id: id.into(), ..Default::default() };
    app.delete_session(req).or_fatal(t, "delete the session");
    let gone = ask(id, "call-b").map_err(|e| NoMessage::End(Some(e))).and_then(|s| s.next(MINUTE));
    if !matches!(&gone, Err(NoMessage::End(Some(e))) if e.code == ErrorCode::NotFound) {
        error!(t, "an output of a deleted session: {gone:?}");
    }
}
