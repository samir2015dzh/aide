//! `spool.go`: the relay's one way of sending notifications here, for tests
//! (`--push-spool DIR`): each is written to a file in the directory as JSON
//! (`{"environment","payload","service","token","urgent"}`), as Go's
//! encoding/json writes it.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::push::Push;

/// `Spool`.
pub(crate) struct Spool {
    pub dir: PathBuf,
}

/// Appends s as encoding/json does: quoted, with `<`, `>`, `&`, U+2028 and
/// U+2029 escaped as well (its HTML-safe default).
pub(crate) fn json_string(out: &mut String, s: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '<' || c == '>' || c == '&' => {
                let b = c as u32 as u8;
                out.push_str("\\u00");
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0xf) as usize] as char);
            }
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// The file's content: the keys in encoding/json's order for a map (sorted).
pub(crate) fn spool_json(p: &Push) -> Vec<u8> {
    let mut out = String::from("{\"environment\":");
    json_string(&mut out, &p.environment);
    out.push_str(",\"payload\":");
    out.push_str(std::str::from_utf8(&p.payload).unwrap_or("null"));
    out.push_str(",\"service\":");
    json_string(&mut out, &p.service);
    out.push_str(",\"token\":");
    json_string(&mut out, &p.token);
    out.push_str(",\"urgent\":");
    out.push_str(if p.urgent { "true" } else { "false" });
    out.push('}');
    out.into_bytes()
}

/// `spoolSafe`: the thread with all but `[A-Za-z0-9_-]` left out.
fn spool_safe(thread: &str) -> String {
    thread.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect()
}

impl Spool {
    /// `Spool.Push`: written to `.<name>.tmp` and renamed, so a reader sees
    /// whole files only.
    pub fn push(&self, p: &Push) -> std::io::Result<()> {
        mkdir_all(&self.dir)?;
        let b = spool_json(p);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let name = format!("{nanos}-{}.json", spool_safe(&p.thread));
        let tmp = self.dir.join(format!(".{name}.tmp"));
        write_private(&tmp, &b)?;
        std::fs::rename(tmp, self.dir.join(name))
    }
}

fn mkdir_all(dir: &std::path::Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

/// `os.WriteFile(path, b, 0o600)`.
fn write_private(path: &std::path::Path, b: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)?.write_all(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_as_go_writes_them() {
        let mut s = String::new();
        json_string(&mut s, "a\"\\\u{8}\u{c}\n\r\t\u{1}\u{1f}<>&\u{2028}\u{2029}é😀\u{7f}");
        assert_eq!(s, r#""a\"\\\b\f\n\r\t\u0001\u001f\u003c\u003e\u0026\u2028\u2029é😀"#.to_string() + "\u{7f}\"");
    }

    #[test]
    fn spool_file() {
        let dir = tempfile::tempdir().unwrap();
        let sp = Spool { dir: dir.path().join("spool") };
        let p = Push {
            service: String::new(),
            token: "t<1>".into(),
            environment: "production".into(),
            payload: br#"{"aps":{}}"#.to_vec(),
            urgent: true,
            thread: "ab/c.d_e-f".into(),
        };
        sp.push(&p).unwrap();
        let files: Vec<_> = std::fs::read_dir(&sp.dir).unwrap().map(|e| e.unwrap()).collect();
        assert_eq!(files.len(), 1);
        let name = files[0].file_name().into_string().unwrap();
        let (nanos, rest) = name.split_once('-').unwrap();
        assert!(nanos.parse::<u128>().is_ok() && rest == "abcd_e-f.json", "{name}");
        let b = std::fs::read(files[0].path()).unwrap();
        assert_eq!(
            String::from_utf8(b).unwrap(),
            r#"{"environment":"production","payload":{"aps":{}},"service":"","token":"t\u003c1\u003e","urgent":true}"#
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(files[0].metadata().unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(&sp.dir).unwrap().permissions().mode() & 0o777, 0o700);
        }
    }
}
