//! `attach.go`'s message: a user message as the agent gets it, the text
//! (listing any attached files) and the saved files, and how messages join
//! into one turn. M1.4 ports it with the sessions' queue, which keeps them;
//! the attachment limits, names and kinds come with it.
//!
//! Not yet Go's: `mime.TypeByExtension` reads only Go's built-in table (Go
//! also reads the system's mime.types), and `http.DetectContentType` knows
//! the kinds attachments mostly are (images, PDF, archives, markup and
//! text), not the rest of Go's sniffing table (audio, video, fonts): M1.6,
//! with attach_test, completes them.

use std::path::Path;

use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{
    Attachment, AttachmentInfo, ForwardedInfo, MessageRoute, SendMode, SessionEvent, UserMessage,
};
use buffa::{EnumValue, MessageField};
use connectrpc::ErrorCode;

use crate::{Result, cerr};

pub(crate) const MAX_ATTACHMENTS: usize = 20;
pub(crate) const MAX_ATTACHMENT_BYTES: usize = 32 << 20;
/// Larger images are only listed by path (Claude's API takes images up to
/// 5 MB base64-encoded).
pub(crate) const MAX_INLINE_IMAGE: usize = 3584 << 10;

/// `inlineImage`: the image types agents take as image input.
fn inline_image(mt: &str) -> bool {
    matches!(mt, "image/png" | "image/jpeg" | "image/gif" | "image/webp")
}

/// `message`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Message {
    pub(crate) text: String,
    pub(crate) files: Vec<AttachmentInfo>,
    /// by is who it is from (Principal.ID): the asker of the turn it is in
    /// (docs/agent-messages.md §7.2); conv is the asker's own conversation,
    /// where the turn's news goes. by_name is the name it shows (the
    /// agent's label; "" for the owner).
    pub(crate) by: String,
    pub(crate) conv: String,
    pub(crate) by_name: String,
    /// quiet: an agent's message, recorded as MessageReceived when it
    /// arrived; its turn records no UserMessage for it. answer is what of
    /// it answers a question: its text without the words Aide puts around
    /// it. events, for one joined from quiet and other messages, are what
    /// its turn records of the others (None: Go's nil).
    pub(crate) quiet: bool,
    pub(crate) answer: String,
    /// fyi: for information only (inbox Message.fyi): it starts no turn.
    pub(crate) fyi: bool,
    pub(crate) events: Option<Vec<SessionEvent>>,
    /// client_ids: the SendMessageRequest.client_message_id of each send in
    /// it, echoed on what the session records of it (工单 #115).
    pub(crate) client_ids: Vec<String>,
    /// forwarded: cross-machine/cross-session forwarding provenance (工单
    /// #263).
    pub(crate) forwarded: Option<ForwardedInfo>,
    /// mode: into the running turn or the next (SendMessageRequest.mode);
    /// route: how it got to the agent, as its UserMessage says (工单 #302).
    pub(crate) mode: EnumValue<SendMode>,
    pub(crate) route: EnumValue<MessageRoute>,
}

impl Message {
    /// A message of text alone.
    pub(crate) fn text(text: impl Into<String>) -> Message {
        Message { text: text.into(), ..Default::default() }
    }

    /// `queued`: m to wait for the next turn: as asked for, or because it
    /// could not go into the running one.
    pub(crate) fn queued(&self) -> Message {
        let mut m = self.clone();
        m.route = if m.mode == SendMode::SEND_MODE_STEER {
            MessageRoute::MESSAGE_ROUTE_STEER_FAILED.into()
        } else {
            MessageRoute::MESSAGE_ROUTE_QUEUED.into()
        };
        m
    }

    /// `input`.
    pub(crate) fn input(&self) -> aide_provider::Input {
        let mut input = aide_provider::Input { text: self.text.clone(), ..Default::default() };
        for f in &self.files {
            if f.image {
                input.images.push(aide_provider::Image { path: f.path.clone(), media_type: f.media_type.clone() });
            } else {
                input.files.push(aide_provider::File {
                    path: f.path.clone(),
                    name: f.name.clone(),
                    media_type: f.media_type.clone(),
                    size: f.size as i64,
                });
            }
        }
        input
    }

    /// `join`: m, then o, as one message of m's asker.
    pub(crate) fn join(&self, o: &Message) -> Message {
        if self.text.is_empty() && self.files.is_empty() {
            return o.clone();
        }
        let mut files = self.files.clone();
        files.extend(o.files.iter().cloned());
        let mut client_ids = self.client_ids.clone();
        client_ids.extend(o.client_ids.iter().cloned());
        let mut j = Message {
            text: format!("{}\n\n{}", self.text, o.text),
            files,
            by: self.by.clone(),
            conv: self.conv.clone(),
            by_name: self.by_name.clone(),
            quiet: self.quiet && o.quiet,
            answer: format!("{}\n\n{}", self.answer_text(), o.answer_text()),
            client_ids,
            forwarded: self.forwarded.clone(),
            // One that could not be steered is said of the whole.
            route: if self.route.to_i32() >= o.route.to_i32() { self.route } else { o.route },
            ..Default::default()
        };
        if self.quiet != o.quiet || self.events.is_some() || o.events.is_some() {
            // Go's append(m.userEvents(), o.userEvents()...): nil only when
            // both are none.
            let b = o.user_events().unwrap_or_default();
            j.events = match self.user_events() {
                None if b.is_empty() => None,
                None => Some(b),
                Some(mut a) => {
                    a.extend(b);
                    Some(a)
                }
            };
        }
        j
    }

    /// `answerText`.
    pub(crate) fn answer_text(&self) -> &str {
        if self.answer.is_empty() { &self.text } else { &self.answer }
    }

    /// `userEvents`: what the session records when the agent takes m (None:
    /// Go's nil).
    pub(crate) fn user_events(&self) -> Option<Vec<SessionEvent>> {
        if let Some(e) = &self.events {
            return Some(e.clone());
        }
        if self.quiet {
            return None;
        }
        let u = UserMessage {
            text: self.text.clone(),
            attachments: self.files.clone(),
            from: self.by.clone(),
            from_name: self.by_name.clone(),
            client_message_ids: self.client_ids.clone(),
            forwarded: self.forwarded.clone().map(MessageField::some).unwrap_or_default(),
            route: self.route,
            ..Default::default()
        };
        Some(vec![SessionEvent { kind: Some(Kind::UserMessage(Box::new(u))), ..Default::default() }])
    }

    /// `dropFiles`: removes the files new_message saved for m, for a
    /// message that was not taken.
    pub(crate) fn drop_files(&self) {
        let mut seen = std::collections::HashSet::new();
        for f in &self.files {
            if f.path.is_empty() {
                continue;
            }
            let dir = Path::new(&f.path).parent().map(Path::to_path_buf).unwrap_or_default();
            if seen.insert(dir.clone()) {
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
    }
}

/// `checkAttachments`: validates a message's files before anything is
/// saved.
pub(crate) fn check_attachments(text: &str, atts: &[Attachment]) -> Result<()> {
    if text.trim().is_empty() && atts.is_empty() {
        return Err(cerr(ErrorCode::InvalidArgument, "message is empty"));
    }
    if atts.len() > MAX_ATTACHMENTS {
        return Err(cerr(
            ErrorCode::InvalidArgument,
            format!("{} attachments; at most {MAX_ATTACHMENTS} per message", atts.len()),
        ));
    }
    let total: usize = atts.iter().map(|a| a.data.len()).sum();
    if total > MAX_ATTACHMENT_BYTES {
        return Err(cerr(
            ErrorCode::InvalidArgument,
            format!("attachments are {} MiB; at most {} MiB per message", total >> 20, MAX_ATTACHMENT_BYTES >> 20),
        ));
    }
    Ok(())
}

/// `newMessage`: saves a message's files in a new directory under dir and
/// lists them after the text. On an error nothing of it stays.
pub(crate) fn new_message(dir: &str, text: &str, atts: &[Attachment]) -> std::io::Result<Message> {
    if atts.is_empty() {
        return Ok(Message::text(text));
    }
    let dir = Path::new(dir).join(crate::sessions::new_ulid());
    let m = message_in(&dir, text, atts);
    if m.is_err() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    m
}

/// `messageIn`: new_message with the files in dir itself.
pub(crate) fn message_in(dir: &Path, text: &str, atts: &[Attachment]) -> std::io::Result<Message> {
    let mut m = Message::text(text);
    if atts.is_empty() {
        return Ok(m);
    }
    make_private_dir(dir)?;
    let mut b = format!("{}\n", aide_provider::ATTACHED_LIST);
    let mut used = std::collections::HashSet::new();
    for a in atts {
        let name = unique_name(&file_name(&a.name), &mut used);
        let path = dir.join(&name);
        write_private(&path, &a.data)?;
        let sum = sha256_hex(&a.data);
        let mt = media_type(&name, &a.media_type, &a.data);
        // An image only when its content is what it claims: a mislabeled
        // file sent as an image would fail the agent's turn.
        let img = inline_image(&mt) && a.data.len() <= MAX_INLINE_IMAGE && detect_content_type(&a.data) == mt;
        let path = path.to_string_lossy().into_owned();
        let note = if img { aide_provider::SHOWN_AS_IMAGE } else { "" };
        b.push_str(&format!("- {path} ({mt}, {}{note})\n", human_size(a.data.len())));
        m.files.push(AttachmentInfo {
            name,
            media_type: mt,
            size: a.data.len() as u64,
            path,
            sha256: sum,
            image: img,
            ..Default::default()
        });
    }
    let list = b.trim();
    m.text = if text.trim().is_empty() { list.to_string() } else { format!("{text}\n\n{list}") };
    Ok(m)
}

fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)?.write_all(data)
}

/// The sha256 of b, in hex.
pub(crate) fn sha256_hex(b: &[u8]) -> String {
    use sha2::Digest as _;
    use std::fmt::Write;
    let sum = sha2::Sha256::digest(b);
    sum.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

/// Go's `filepath.Base` of a slash-separated name.
fn go_base(name: &str) -> String {
    if name.is_empty() {
        return ".".into();
    }
    let t = name.trim_end_matches('/');
    if t.is_empty() {
        return "/".into();
    }
    t.rsplit('/').next().unwrap_or(t).to_string()
}

/// Go's `filepath.Ext`.
fn go_ext(name: &str) -> &str {
    match name.rfind(['.', '/']) {
        Some(i) if name.as_bytes()[i] == b'.' => &name[i..],
        _ => "",
    }
}

/// `fileName`: keeps the base name, without control characters.
pub(crate) fn file_name(name: &str) -> String {
    let name = go_base(&name.replace('\\', "/"));
    let name: String = name.chars().filter(|r| !r.is_control() && *r != '/').collect();
    let mut name = name.trim().to_string();
    if name.is_empty() || name == "." || name == ".." {
        name = "file".into();
    }
    let r: Vec<char> = name.chars().collect();
    if r.len() > 120 {
        let ext = go_ext(&name).to_string();
        let er = ext.chars().count();
        name = if er < 120 { r[..120 - er].iter().collect::<String>() + &ext } else { r[..120].iter().collect() };
    }
    name
}

/// `uniqueName`.
fn unique_name(name: &str, used: &mut std::collections::HashSet<String>) -> String {
    let ext = go_ext(name);
    let base = name.strip_suffix(ext).unwrap_or(name);
    let mut n = name.to_string();
    let mut i = 2;
    while used.contains(&n.to_lowercase()) {
        n = format!("{base}-{i}{ext}");
        i += 1;
    }
    used.insert(n.to_lowercase());
    n
}

/// `mediaType`.
fn media_type(name: &str, given: &str, data: &[u8]) -> String {
    let mut t = given.to_string();
    if t.is_empty() {
        t = type_by_extension(&go_ext(name).to_lowercase()).to_string();
    }
    if t.is_empty() {
        t = detect_content_type(data).to_string();
    }
    parse_media_type(&t).unwrap_or_else(|| "application/octet-stream".into())
}

/// `mime.TypeByExtension` from Go's built-in table.
fn type_by_extension(ext: &str) -> &'static str {
    match ext {
        ".avif" => "image/avif",
        ".css" => "text/css; charset=utf-8",
        ".gif" => "image/gif",
        ".htm" | ".html" => "text/html; charset=utf-8",
        ".jpeg" | ".jpg" => "image/jpeg",
        ".js" | ".mjs" => "text/javascript; charset=utf-8",
        ".json" => "application/json",
        ".pdf" => "application/pdf",
        ".png" => "image/png",
        ".svg" => "image/svg+xml",
        ".wasm" => "application/wasm",
        ".webp" => "image/webp",
        ".xml" => "text/xml; charset=utf-8",
        _ => "",
    }
}

/// `mime.ParseMediaType`'s media type: lowercase, without parameters; None
/// when it is no type/subtype of token characters.
fn parse_media_type(t: &str) -> Option<String> {
    let mt = t.split(';').next().unwrap_or("").trim().to_lowercase();
    let token =
        |s: &str| !s.is_empty() && s.bytes().all(|c| c > 0x20 && c < 0x7f && !b"()<>@,;:\\\"/[]?=".contains(&c));
    match mt.split_once('/') {
        Some((a, b)) if token(a) && token(b) => Some(mt),
        None if token(&mt) => Some(mt),
        _ => None,
    }
}

/// `http.DetectContentType`, for the kinds attachments mostly are.
pub(crate) fn detect_content_type(data: &[u8]) -> &'static str {
    let data = &data[..data.len().min(512)];
    let sigs: [(&[u8], &str); 10] = [
        (b"%PDF-", "application/pdf"),
        (b"\x89PNG\x0D\x0A\x1A\x0A", "image/png"),
        (b"\xFF\xD8\xFF", "image/jpeg"),
        (b"GIF87a", "image/gif"),
        (b"GIF89a", "image/gif"),
        (b"BM", "image/bmp"),
        (b"PK\x03\x04", "application/zip"),
        (b"\x1F\x8B\x08", "application/x-gzip"),
        (b"\x00\x00\x01\x00", "image/x-icon"),
        (b"%!PS-Adobe-", "application/postscript"),
    ];
    if data.len() >= 14 && &data[..4] == b"RIFF" && &data[8..14] == b"WEBPVP" {
        return "image/webp";
    }
    for (sig, t) in sigs {
        if data.starts_with(sig) {
            return t;
        }
    }
    if data.starts_with(b"\xFE\xFF") {
        return "text/plain; charset=utf-16be";
    }
    if data.starts_with(b"\xFF\xFE") {
        return "text/plain; charset=utf-16le";
    }
    if data.starts_with(b"\xEF\xBB\xBF") {
        return "text/plain; charset=utf-8";
    }
    let ws = data.iter().position(|c| !b"\t\n\x0c\r ".contains(c)).unwrap_or(data.len());
    let rest = &data[ws..];
    let html = [
        "<!DOCTYPE HTML",
        "<HTML",
        "<HEAD",
        "<SCRIPT",
        "<IFRAME",
        "<H1",
        "<DIV",
        "<FONT",
        "<TABLE",
        "<A",
        "<STYLE",
        "<TITLE",
        "<B",
        "<BODY",
        "<BR",
        "<P",
        "<!--",
    ];
    for tag in html {
        let t = tag.as_bytes();
        if rest.len() > t.len()
            && rest[..t.len()].eq_ignore_ascii_case(t)
            && (rest[t.len()] == b' ' || rest[t.len()] == b'>')
        {
            return "text/html; charset=utf-8";
        }
    }
    if rest.starts_with(b"<?xml") {
        return "text/xml; charset=utf-8";
    }
    if data.iter().any(|&c| c <= 0x08 || c == 0x0B || (0x0E..=0x1A).contains(&c) || (0x1C..=0x1F).contains(&c)) {
        return "application/octet-stream";
    }
    "text/plain; charset=utf-8"
}

/// `filesDetail`: the audit detail of attached files.
pub(crate) fn files_detail(files: &[AttachmentInfo]) -> String {
    files.iter().map(|f| format!(" file={}:{}:{}", f.name, f.size, f.sha256)).collect()
}

/// `humanSize`.
pub(crate) fn human_size(n: usize) -> String {
    if n >= 1 << 20 {
        format!("{:.1} MiB", n as f64 / (1u64 << 20) as f64)
    } else if n >= 1 << 10 {
        format!("{:.1} KiB", n as f64 / 1024.0)
    } else {
        format!("{n} bytes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn um(m: &Message) -> Vec<String> {
        m.user_events()
            .unwrap_or_default()
            .into_iter()
            .map(|e| match e.kind {
                Some(Kind::UserMessage(u)) => u.text,
                _ => "?".into(),
            })
            .collect()
    }

    // TestJoinRecordsEachMessageOnce: a quiet message joined with others
    // records only the others, each once, and its answer is its own.
    #[test]
    fn join_records_each_message_once() {
        let quiet =
            Message { text: "[Aide] from x: hi".into(), answer: "hi".into(), quiet: true, ..Default::default() };
        let a = Message::text("one");
        let b = Message::text("two");
        let j = quiet.join(&a).join(&b);
        assert_eq!(um(&j), ["one", "two"]);
        assert_eq!(j.answer_text(), "hi\n\none\n\ntwo");
        assert!(!j.quiet);
        let plain = a.join(&b);
        assert_eq!(um(&plain), ["one\n\ntwo"], "two plain messages are one");
        assert!(Message::default().join(&a) == a, "nothing joined with a is a");
    }

    #[test]
    fn queued_says_how_it_waits() {
        let mut m = Message::text("x");
        assert_eq!(m.queued().route, MessageRoute::MESSAGE_ROUTE_QUEUED);
        m.mode = SendMode::SEND_MODE_STEER.into();
        assert_eq!(m.queued().route, MessageRoute::MESSAGE_ROUTE_STEER_FAILED);
        let mut s = Message::text("y");
        s.route = MessageRoute::MESSAGE_ROUTE_STEER_FAILED.into();
        assert_eq!(m.queued().join(&s).route, MessageRoute::MESSAGE_ROUTE_STEER_FAILED);
    }

    // TestAttachmentLimits.
    #[test]
    fn attachment_limits() {
        let one = |n: usize| Attachment { name: "a".into(), data: vec![0; n], ..Default::default() };
        assert_eq!(crate::text(&check_attachments(" ", &[]).unwrap_err()), "message is empty");
        let many: Vec<_> = (0..21).map(|_| one(1)).collect();
        assert_eq!(crate::text(&check_attachments("", &many).unwrap_err()), "21 attachments; at most 20 per message");
        let big = [one(20 << 20), one(13 << 20)];
        assert_eq!(
            crate::text(&check_attachments("", &big).unwrap_err()),
            "attachments are 33 MiB; at most 32 MiB per message"
        );
        assert!(check_attachments("", &[one(1)]).is_ok());
    }

    // TestAttachmentsAreSavedAndShown's saving: names kept apart, the list
    // after the text, an image only when it is one.
    #[test]
    fn attachments_are_saved_and_listed() {
        let dir = tempfile::tempdir().unwrap();
        let png = b"\x89PNG\x0D\x0A\x1A\x0A rest".to_vec();
        let atts = [
            Attachment { name: "../x.png".into(), data: png.clone(), ..Default::default() },
            Attachment { name: "X.png".into(), data: b"not a png".to_vec(), ..Default::default() },
            Attachment { name: "notes".into(), data: b"hello".to_vec(), ..Default::default() },
        ];
        let m = new_message(dir.path().to_str().unwrap(), "look", &atts).unwrap();
        let names: Vec<_> = m.files.iter().map(|f| (f.name.as_str(), f.media_type.as_str(), f.image)).collect();
        assert_eq!(
            names,
            [("x.png", "image/png", true), ("X-2.png", "image/png", false), ("notes", "text/plain", false)]
        );
        let p0 = &m.files[0].path;
        assert_eq!(std::fs::read(p0).unwrap(), png);
        assert_eq!(
            m.text,
            format!(
                "look\n\n{}\n- {p0} (image/png, 13 bytes{})\n- {} (image/png, 9 bytes)\n- {} (text/plain, 5 bytes)",
                aide_provider::ATTACHED_LIST,
                aide_provider::SHOWN_AS_IMAGE,
                m.files[1].path,
                m.files[2].path
            )
        );
        assert_eq!(m.files[2].sha256, "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824");
        m.drop_files();
        assert!(!Path::new(p0).exists());
    }

    #[test]
    fn file_names_and_sizes() {
        assert_eq!(file_name("a\\b\\c.txt"), "c.txt");
        assert_eq!(file_name(" \u{7}.. "), "file");
        assert_eq!(file_name(""), "file");
        let long = "x".repeat(130) + ".md";
        assert_eq!(file_name(&long), "x".repeat(117) + ".md");
        assert_eq!(human_size(12), "12 bytes");
        assert_eq!(human_size(1536), "1.5 KiB");
        assert_eq!(human_size(2 << 20), "2.0 MiB");
    }
}
