//! `attached.go`: the list of a message's attached files, after its words.

use std::sync::LazyLock;

use aide_proto::aide::session::v1::AttachmentInfo;
use regex::Regex;

/// `AttachedList`: starts the list of a message's files, after its words,
/// by the paths they are saved under on the agent's machine: "- path
/// (type, size)" each (the clients leave it out of the words they show).
pub const ATTACHED_LIST: &str = "[Aide] Attached files, saved on this machine outside the worktree:";

/// `ShownAsImage`: how the text listing attached files marks an image the
/// agent is also shown; an agent that turns out to take no images drops
/// it.
pub const SHOWN_AS_IMAGE: &str = ", shown as an image";

static ATTACHED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^- (.+) \(([^\t\n\f\r (),]+), ([0-9.]+) (bytes|KiB|MiB)({})?\)$",
        regex::escape(SHOWN_AS_IMAGE)
    ))
    .unwrap()
});

/// `AttachedFiles`: the files the list ending text names, for a transcript
/// that keeps a message's text alone: their sizes as rounded there. None
/// when text ends with no such list.
pub fn attached_files(text: &str) -> Vec<AttachmentInfo> {
    let from = text.rfind(ATTACHED_LIST).unwrap_or(0);
    let marker = format!("{ATTACHED_LIST}\n");
    let Some((_, list)) = text[from..].split_once(&marker) else { return Vec::new() };
    let mut out = Vec::new();
    for line in list.trim().split('\n') {
        let Some(m) = ATTACHED_RE.captures(line) else {
            return Vec::new(); // not Aide's list: the person's own words
        };
        let mut size: f64 = m[3].parse().unwrap_or(0.0);
        match &m[4] {
            "KiB" => size *= 1024.0,
            "MiB" => size *= 1024.0 * 1024.0,
            _ => {}
        }
        let p = m[1].to_string();
        let slashed = p.replace('\\', "/");
        let name = slashed.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
        out.push(AttachmentInfo {
            name: if name.is_empty() { "/".into() } else { name },
            path: p,
            media_type: m[2].to_string(),
            size: size as u64,
            image: m.get(5).is_some(),
            ..Default::default()
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attached_files_as_go() {
        let text = format!(
            "look at these\n\n{ATTACHED_LIST}\n- /home/a/files/x.png (image/png, 1.5 KiB{SHOWN_AS_IMAGE})\n- C:\\Users\\a\\r.pdf (application/pdf, 2 MiB)\n- /t/n.txt (text/plain, 12 bytes)"
        );
        let got = attached_files(&text);
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!((got[0].name.as_str(), got[0].size, got[0].image), ("x.png", 1536, true));
        assert_eq!(
            (got[1].name.as_str(), got[1].path.as_str(), got[1].size),
            ("r.pdf", "C:\\Users\\a\\r.pdf", 2 << 20)
        );
        assert_eq!((got[2].media_type.as_str(), got[2].size, got[2].image), ("text/plain", 12, false));
        assert!(attached_files("no list here").is_empty());
        assert!(attached_files(&format!("{ATTACHED_LIST}\n- just words")).is_empty(), "not Aide's list");
    }
}
