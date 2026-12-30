use std::collections::HashMap;

use aide_e2e::http::ask;
use aide_e2e::mcp::McpSession;
use aide_e2e::*;

/// Sends files through the gateway as an agent in a container does (工单
/// #240): file_upload, its shell PUTting each file, then session_start and
/// message_send naming them in attach. The agent gets the picture as an
/// image and the other files saved on the machine, byte for byte; the
/// session's events list each with its name, type and size.
#[track_caller]
pub fn check_attach(t: &T, session: &McpSession) {
    let shot = &png(64, |_, _| [0, 0x80, 0, 0xff])[..];
    let (notes, more) = (&b"The secret number is 4217.\n"[..], &b"build failed at step 3\n"[..]);
    let mut want = HashMap::from([("shot.png", shot), ("notes.txt", notes), ("build.log", more)]);
    let upload = |name: &str| {
        let doc = session.call("file_upload", json!({"name": name}));
        let up = &doc["upload"];
        if doc["ok"] != true || text(&up["url"]).is_empty() {
            fatal!(t, "file_upload {name}: {doc}");
        }
        let a = ask("PUT", text(&up["url"]), &[], want[name]).or_fatal(t, format_args!("PUT {name}"));
        if a.status != 200 {
            fatal!(t, "PUT {name}: {} {}", a.status, a.text());
        }
        up["file"].clone()
    };

    let doc = session.call(
        "session_start",
        json!({"project": "demo", "prompt": "images", "wait": true, "timeout": "45s",
            "attach": [upload("shot.png"), upload("notes.txt")]}),
    );
    if doc["ok"] != true || !text(&doc["session"]["result"]).contains("images: shot.png") {
        fatal!(t, "session_start with files: {doc}");
    }
    let id = &doc["session"]["session_id"];
    let sent = session.call(
        "message_send",
        json!({"to": id, "message": "files", "wait": true, "timeout": "45s", "attach": [upload("build.log")]}),
    );
    if sent["ok"] != true || !sent.to_string().contains("files: build.log") {
        fatal!(t, "message_send with a file: {sent}");
    }
    // A file goes once: named again, it is refused, saying why.
    let again = session.call("message_send", json!({"to": id, "message": "files", "attach": ["up_gone"]}));
    if again["ok"] == true
        || again["error"]["kind"] != "usage"
        || !text(&again["error"]["message"]).contains("file_upload")
    {
        fatal!(t, "attach of no upload: {again}");
    }

    let doc = session.call("session_events", json!({"session_id": id, "limit": 100}));
    if doc["ok"] != true {
        fatal!(t, "session_events: {doc}");
    }
    for a in list(&doc["events"]).iter().flat_map(|e| list(&e["attachments"])) {
        let name = text(&a["name"]);
        let Some(data) = want.remove(name) else { fatal!(t, "listed: {a}") };
        if a["size"] != data.len()
            || (a["image"] == true) != (name == "shot.png")
            || (name == "notes.txt" && a["media_type"] != "text/plain")
        {
            fatal!(t, "listed: {a}");
        }
        let saved = std::fs::read(text(&a["path"])).or_fatal(t, name);
        if saved != data {
            fatal!(t, "{name} as the machine saved it: {:?}", String::from_utf8_lossy(&saved));
        }
    }
    if !want.is_empty() {
        fatal!(t, "not listed: {:?} in {doc}", want.keys());
    }
}
