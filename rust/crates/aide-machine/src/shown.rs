//! Files a session keeps, given back to any device (工单
//! #156): what a user message attached, and the pictures the agent's
//! replies showed, kept when their turn ends (工单 #158). Both are known by
//! their SHA-256, so the same picture is one, however often shown. And a
//! reply's web page, previewed (工单 #295): one a reply hands over as a
//! Markdown link, read as it is now, inside the session's roots.

use std::collections::HashSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{AttachmentInfo, ReadAttachmentRequest, ReadAttachmentResponse};
use connectrpc::ErrorCode;
use regex::Regex;
use sha2::{Digest, Sha256};

use crate::sessions::{Principal, PrincipalKind, Sessions};
use crate::{Result, cerr, plain};

/// `maxShownPicture`: a picture a reply shows is kept up to this size;
/// past it, only its path stays in the reply.
pub(crate) const MAX_SHOWN_PICTURE: u64 = 10 << 20;

/// `maxShownPerTurn`: at most this many pictures are kept of one turn.
pub(crate) const MAX_SHOWN_PER_TURN: usize = 16;

/// `imageRef`: a Markdown image: ![alt](path "title"), the path maybe in
/// <>.
static IMAGE_REF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"!\[[^\]\n]*\]\(\s*(<[^>\n]+>|[^)\s]+)(?:\s+"[^"\n]*")?\s*\)"#).unwrap());

/// `linkRef`: a Markdown link or image: [label](target "title").
static LINK_REF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(!?)\[(?:\\.|[^\]\\\n])*\]\(\s*(<[^>\n]*>|[^\s)]+)(?:\s+(?:"[^"\n]*"|'[^'\n]*'))?\s*\)"#).unwrap()
});

/// The text in <>, as written without them.
fn unbracket(p: &str) -> &str {
    let p = p.strip_prefix('<').unwrap_or(p);
    p.strip_suffix('>').unwrap_or(p)
}

/// A URL's scheme that is not a drive: "http:", "data:" (C:\ is a drive).
fn has_scheme(p: &str) -> bool {
    p.find(':').is_some_and(|i| i > 1)
}

fn is_file_url(p: &str) -> bool {
    p.len() >= 5 && p[..5].eq_ignore_ascii_case("file:")
}

/// `shownPictures`: the paths of the files a reply shows as images, in the
/// order it shows them, each once: never a web address or inline data,
/// which no device loads.
pub(crate) fn shown_pictures(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for m in IMAGE_REF.captures_iter(text) {
        let p = unbracket(&m[1]);
        if p.is_empty() || seen.contains(p) {
            continue;
        }
        if has_scheme(p) && !is_file_url(p) {
            continue; // http:, https:, data: and the like
        }
        seen.insert(p.to_string());
        out.push(p.to_string());
    }
    out
}

/// `url.PathUnescape`: None for a bad escape.
pub(crate) fn path_unescape(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = b.get(i + 1..i + 3)?;
            let v = u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()?;
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// A file: URL's path (file:///C:/x as C:/x); None for one that names
/// none.
fn file_url_path(p: &str) -> Option<String> {
    let u = aide_base::gourl::Url::parse(p).ok()?;
    if u.path.is_empty() {
        return None;
    }
    let path = u.path;
    let b = path.as_bytes();
    if b.len() > 2 && b[0] == b'/' && b[2] == b':' {
        return Some(path[1..].to_string());
    }
    Some(path)
}

/// `pictureFile`: the file a reply's path names: a file: URL as its path,
/// a relative path in the session's working directory.
pub(crate) fn picture_file(written: &str, work_dir: &str) -> String {
    if is_file_url(written) {
        // A file URL names its file whole: never one in the working
        // directory.
        return file_url_path(written).map(|p| aide_base::paths::clean(&p)).unwrap_or_default();
    }
    let mut p = path_unescape(written).unwrap_or_else(|| written.to_string());
    if !Path::new(&p).is_absolute() {
        if work_dir.is_empty() {
            return String::new();
        }
        p = aide_base::paths::join(&[work_dir, &p]);
    }
    aide_base::paths::clean(&p)
}

/// `pictureType`: a picture's media type by its content, or "" for
/// anything that is not a PNG, JPEG, GIF or WebP.
pub(crate) fn picture_type(data: &[u8]) -> &'static str {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if data.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        "image/gif"
    } else if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        "image/webp"
    } else {
        ""
    }
}

/// A regular file of at most MAX_SHOWN_PICTURE (empty allowed or not).
fn read_small(path: &Path, empty_ok: bool) -> Option<Vec<u8>> {
    let f = std::fs::File::open(path).ok()?;
    let md = f.metadata().ok()?;
    if !md.is_file() || !empty_ok && md.len() == 0 || md.len() > MAX_SHOWN_PICTURE {
        return None;
    }
    let mut data = Vec::new();
    f.take(MAX_SHOWN_PICTURE + 1).read_to_end(&mut data).ok()?;
    (data.len() as u64 <= MAX_SHOWN_PICTURE).then_some(data)
}

/// `readPicture`: the picture at path: a regular file (links followed) of
/// at most MAX_SHOWN_PICTURE whose content is a picture. None for anything
/// else, without saying why: a path that is not a picture tells nothing
/// about the file.
pub(crate) fn read_picture(path: &Path) -> Option<(Vec<u8>, &'static str)> {
    let real = aide_base::paths::real(path).ok()?;
    let data = read_small(&real, false)?;
    let mt = picture_type(&data);
    (!mt.is_empty()).then_some((data, mt))
}

/// `readPictureIn`: read_picture, only when path, resolved, lies strictly
/// inside one of the session's roots (resolved too).
pub(crate) fn read_picture_in(path: &str, roots: &[String]) -> Option<(Vec<u8>, &'static str)> {
    let real = in_roots(path, roots)?;
    read_picture(&real)
}

/// `inRoots`: path resolved, when that lies strictly inside one of roots
/// (resolved too).
pub(crate) fn in_roots(path: &str, roots: &[String]) -> Option<PathBuf> {
    if path.is_empty() || roots.is_empty() {
        return None;
    }
    let real = aide_base::paths::real(path).ok()?;
    for root in roots.iter().filter(|r| !r.is_empty()) {
        let Ok(real_root) = aide_base::paths::real(root) else { continue };
        if let Ok(rel) = real.strip_prefix(&real_root)
            && !rel.as_os_str().is_empty()
        {
            return Some(real);
        }
    }
    None
}

/// `isPage`: a path that names a web page, by its name.
pub(crate) fn is_page(path: &str) -> bool {
    let p = path.trim_end_matches(['/', '\\']);
    let ext = Path::new(p).extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    ext == "html" || ext == "htm"
}

/// `linkedPages`: the web pages a reply links to (not as an image), as it
/// wrote their paths (a file: URL as its path, without a #part).
pub(crate) fn linked_pages(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for m in LINK_REF.captures_iter(text) {
        if &m[1] == "!" {
            continue;
        }
        let mut p = unbracket(&m[2]).to_string();
        if let Some(i) = p.find('#') {
            p.truncate(i);
        }
        if is_file_url(&p) {
            let Some(fp) = file_url_path(&p) else { continue };
            p = fp;
        } else if has_scheme(&p) {
            continue; // http:, https: and the like
        }
        if is_page(&p) {
            out.push(p);
        }
    }
    out
}

/// `readPageIn`: the web page at path when it lies inside roots: a regular
/// file of at most MAX_SHOWN_PICTURE.
pub(crate) fn read_page_in(path: &str, roots: &[String]) -> Option<Vec<u8>> {
    let real = in_roots(path, roots)?;
    if !is_page(&real.to_string_lossy()) {
        return None;
    }
    read_small(&real, true)
}

/// `writeKept`: a kept file, written whole or not at all.
pub(crate) fn write_kept(dst: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = dst.parent() {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
    }
    let mut tmp = dst.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, dst)
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

fn base_name(p: &str) -> String {
    Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string())
}

/// `isSHA256`.
pub(crate) fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `samePath`: two ways of writing one path, as written and as a Markdown
/// renderer gives it (its URL encoding), with either separator, case on
/// Windows, or a trailing separator (工单 #297).
pub(crate) fn same_path(a: &str, b: &str) -> bool {
    if aide_base::paths::same_folder(a, b) {
        return true;
    }
    match (path_unescape(a), path_unescape(b)) {
        (Some(ua), Some(ub)) => aide_base::paths::same_folder(&ua, &ub),
        _ => false,
    }
}

/// `readKept`: a kept file, which must still be what was recorded.
fn read_kept(path: &Path, f: &AttachmentInfo) -> Result<ReadAttachmentResponse> {
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(cerr(ErrorCode::NotFound, format!("{} is no longer kept on this machine", f.name)));
        }
        Err(e) => return Err(plain(e)),
    };
    if sha256_hex(&data) != f.sha256 {
        return Err(cerr(ErrorCode::NotFound, format!("{} has changed on this machine since it was kept", f.name)));
    }
    Ok(ReadAttachmentResponse {
        name: f.name.clone(),
        media_type: f.media_type.clone(),
        size: data.len() as u64,
        sha256: f.sha256.clone(),
        data,
        ..Default::default()
    })
}

impl Sessions {
    /// `shownRoots`: where a reply's pictures and pages may be read.
    pub(crate) fn shown_roots(&self, id: &str, work_dir: &str) -> Vec<String> {
        vec![
            work_dir.to_string(),
            aide_base::paths::join(&[&self.data_dir, "sessions", id, "tmp"]),
            self.attachments_dir(id),
        ]
    }

    /// `shownDir`.
    pub(crate) fn shown_dir(&self, id: &str) -> String {
        aide_base::paths::join(&[&self.attachments_dir(id), "shown"])
    }

    /// `keepShown`: the pictures a turn's replies showed (their paths as
    /// written) are kept with the session, by their SHA-256, and said: the
    /// same picture once; a path that names no picture is left out.
    pub(crate) fn keep_shown(&self, id: &str, work_dir: &str, written: &[String]) -> Vec<AttachmentInfo> {
        let mut out = Vec::new();
        let mut have = HashSet::new();
        let roots = self.shown_roots(id, work_dir);
        for w in written {
            if out.len() == MAX_SHOWN_PER_TURN {
                break;
            }
            let path = picture_file(w, work_dir);
            if path.is_empty() {
                continue;
            }
            let Some((data, mt)) = read_picture_in(&path, &roots) else { continue };
            let sha = sha256_hex(&data);
            if !have.contains(&sha) {
                let dst = Path::new(&self.shown_dir(id)).join(&sha);
                if !dst.exists()
                    && let Err(e) = write_kept(&dst, &data)
                {
                    self.warn("shown picture not kept", &[("session", id.into()), ("err", e.to_string())]);
                    continue;
                }
            }
            have.insert(sha.clone());
            out.push(AttachmentInfo {
                name: base_name(&path),
                media_type: mt.into(),
                size: data.len() as u64,
                path: w.clone(),
                sha256: sha,
                image: true,
                ..Default::default()
            });
        }
        out
    }

    /// `ReadAttachment` (SessionService.ReadAttachment): a file the session
    /// keeps.
    pub(crate) fn read_attachment(&self, p: &Principal, req: &ReadAttachmentRequest) -> Result<ReadAttachmentResponse> {
        let (l, r) = self.find(p, &req.session_id, false)?;
        let work_dir = match &l {
            Some(l) => l.mu.lock().unwrap().row.worktree.clone(),
            None => r.worktree.clone(),
        };
        let sha = req.sha256.to_ascii_lowercase();
        if sha.is_empty() && req.path.is_empty() || !sha.is_empty() && !is_sha256(&sha) {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                "a file is asked for by its sha256, or a picture or a web page by its path",
            ));
        }
        let mut found: Option<AttachmentInfo> = None; // the file, as recorded
        let mut kept = false; // in shown_dir
        let mut shown = false; // a reply showed req.path
        let mut linked = false; // a reply linked req.path, a web page
        let page = sha.is_empty() && is_page(&req.path);
        let mut after = 0;
        while found.is_none() {
            let evs = self.st.events(&req.session_id, after, 500)?;
            let Some(last) = evs.last() else { break };
            after = last.seq;
            for e in &evs {
                match &e.kind {
                    Some(Kind::UserMessage(u)) => {
                        for f in &u.attachments {
                            if !sha.is_empty() && f.sha256 == sha && found.is_none() {
                                found = Some(f.clone());
                            }
                        }
                    }
                    Some(Kind::TurnCompleted(tc)) => {
                        for f in &tc.shown {
                            let hit =
                                !sha.is_empty() && f.sha256 == sha || sha.is_empty() && same_path(&f.path, &req.path);
                            if hit && (found.is_none() || !kept) {
                                found = Some(f.clone());
                                kept = true;
                            }
                        }
                    }
                    Some(Kind::AgentMessage(m)) => {
                        if sha.is_empty() && !shown && m.text.contains("![") {
                            shown = shown_pictures(&m.text).iter().any(|w| same_path(w, &req.path));
                        }
                        if page && !linked && m.text.contains("](") {
                            linked = linked_pages(&m.text).iter().any(|w| same_path(w, &req.path));
                        }
                    }
                    _ => {}
                }
            }
        }
        let owner = p.kind == PrincipalKind::Owner;
        if let Some(f) = &found {
            if kept {
                return read_kept(&Path::new(&self.shown_dir(&req.session_id)).join(&f.sha256), f);
            }
            return read_kept(Path::new(&f.path), f);
        }
        if sha.is_empty() && shown && owner {
            // Not kept yet (its turn runs) or never (a turn from before):
            // the picture as it is now.
            let path = picture_file(&req.path, &work_dir);
            if let Some((data, mt)) = read_picture_in(&path, &self.shown_roots(&req.session_id, &work_dir)) {
                return Ok(ReadAttachmentResponse {
                    name: base_name(&path),
                    media_type: mt.into(),
                    size: data.len() as u64,
                    sha256: sha256_hex(&data),
                    data,
                    ..Default::default()
                });
            }
        } else if linked && owner {
            // A page a reply handed over, as it is now (工单 #295).
            let path = picture_file(&req.path, &work_dir);
            if let Some(data) = read_page_in(&path, &self.shown_roots(&req.session_id, &work_dir)) {
                return Ok(ReadAttachmentResponse {
                    name: base_name(&path),
                    media_type: "text/html".into(),
                    size: data.len() as u64,
                    sha256: sha256_hex(&data),
                    data,
                    ..Default::default()
                });
            }
        }
        Err(cerr(ErrorCode::NotFound, format!("session {} keeps no such file", req.session_id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TestShownPictures.
    #[test]
    fn shown_pictures_are_found() {
        let got = shown_pictures(concat!(
            "see ![a](/tmp/a.png) and ![b](<shots/b c.png> \"title\") ![](https://example.com/x.png)\n",
            "![d](data:image/png;base64,AAAA) ![e](file:///tmp/e.png) ![a again](/tmp/a.png) ![w](C:\\shots\\w.png) [link](/tmp/l.png)"
        ));
        assert_eq!(got, ["/tmp/a.png", "shots/b c.png", "file:///tmp/e.png", r"C:\shots\w.png"]);
        let native = |p: &str| p.replace('/', std::path::MAIN_SEPARATOR_STR);
        assert_eq!(picture_file("shots/b.png", "/work"), native("/work/shots/b.png"));
        assert_eq!(picture_file("file:///tmp/e%20f.png", "/work"), native("/tmp/e f.png"));
        assert_eq!(picture_file("shots/b.png", ""), "");
    }

    /// TestLinkedPages.
    #[test]
    fn linked_pages_are_found() {
        let got = linked_pages(concat!(
            "交付：[报告](out/report.html)、[页](<docs/a b.htm#top>) [网](https://example.com/x.html) ![图](shot.html) ",
            "[本地](file:///work/demo/c.html) [盘](file:///C:/work/d.html) [源](src/main.go) [说明](README.md)"
        ));
        assert_eq!(got, ["out/report.html", "docs/a b.htm", "/work/demo/c.html", "C:/work/d.html"]);
    }

    #[test]
    fn picture_types_and_shas() {
        assert_eq!(picture_type(b"\x89PNG\r\n\x1a\nrest"), "image/png");
        assert_eq!(picture_type(b"GIF89a.."), "image/gif");
        assert_eq!(picture_type(b"RIFF\0\0\0\0WEBPVP8 "), "image/webp");
        assert_eq!(picture_type(b"text"), "");
        assert!(is_sha256(&"a".repeat(64)) && !is_sha256("../../etc/passwd"));
        assert!(same_path("/a/b c.png", "/a/b%20c.png") && same_path("/a/b/", "/a/b"));
    }
}
