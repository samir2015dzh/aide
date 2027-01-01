//! The machine's audit log, an append-only, hash-chained JSONL
//! log, one file per month (`<data>/audit/2006-01.jsonl`). Every 100
//! records the chain head is signed with the machine key. Records are
//! written as Go writes them (its field order, omitempty and escapes), so a
//! log one program started the other continues and verifies.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use aide_cli::json::Json;
use aide_identity::{Signer, SoftwareKey};
use base64::Engine as _;
use sha2::Digest as _;

/// `AuditRecord`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AuditRecord {
    pub(crate) seq: u64,
    pub(crate) ts: String,
    pub(crate) prev: String,
    pub(crate) kind: String,
    pub(crate) subject: String,
    pub(crate) session: String,
    pub(crate) action: String,
    pub(crate) decision: String,
    pub(crate) reason: String,
    pub(crate) detail: String,
    /// A checkpoint's signature over Prev.
    pub(crate) sig: String,
    pub(crate) hash: String,
}

impl AuditRecord {
    /// json.Marshal of the record.
    fn json(&self) -> String {
        let mut j = Json::Obj(Vec::new());
        j.push("seq", Json::Uint(self.seq));
        j.push("ts", self.ts.as_str());
        j.push("prev", self.prev.as_str());
        j.push("kind", self.kind.as_str());
        for (k, v) in [
            ("subject", &self.subject),
            ("session", &self.session),
            ("action", &self.action),
            ("decision", &self.decision),
            ("reason", &self.reason),
            ("detail", &self.detail),
            ("sig", &self.sig),
        ] {
            if !v.is_empty() {
                j.push(k, v.as_str());
            }
        }
        j.push("hash", self.hash.as_str());
        crate::go_json(&j)
    }

    /// json.Unmarshal into a record: a JSON object, its known fields taken
    /// (Go matches their names without regard to case).
    fn parse(line: &[u8]) -> Option<AuditRecord> {
        let v: serde_json::Value = serde_json::from_slice(line).ok()?;
        let o = v.as_object()?;
        let mut r = AuditRecord::default();
        for (k, v) in o {
            let s = || v.as_str().map(str::to_owned);
            match k.to_ascii_lowercase().as_str() {
                "seq" => r.seq = v.as_u64()?,
                "ts" => r.ts = s()?,
                "prev" => r.prev = s()?,
                "kind" => r.kind = s()?,
                "subject" => r.subject = s()?,
                "session" => r.session = s()?,
                "action" => r.action = s()?,
                "decision" => r.decision = s()?,
                "reason" => r.reason = s()?,
                "detail" => r.detail = s()?,
                "sig" => r.sig = s()?,
                "hash" => r.hash = s()?,
                _ => {}
            }
        }
        Some(r)
    }
}

/// `recordHash`.
fn record_hash(r: &AuditRecord) -> String {
    let mut r = r.clone();
    r.hash.clear();
    let mut h = sha2::Sha256::new();
    h.update(r.prev.as_bytes());
    h.update(r.json().as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Default)]
struct Inner {
    dir: Option<PathBuf>,
    signer: Option<SoftwareKey>,
    seq: u64,
    prev: String,
    /// The open file for month (records are appended to one file per month).
    f: Option<std::fs::File>,
    month: String,
}

/// `Audit`: closed (records dropped) until opened.
#[derive(Default)]
pub(crate) struct Audit {
    inner: Mutex<Inner>,
}

/// The `*.jsonl` files of dir, in order (`filepath.Glob` sorted).
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".jsonl")))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// The lines of a file as bufio.Scanner gives them (at most 4 MiB each).
fn lines(path: &Path) -> std::io::Result<Vec<Vec<u8>>> {
    let f = std::fs::File::open(path)?;
    let mut out = Vec::new();
    for l in std::io::BufReader::new(f).split(b'\n') {
        let mut l = l?;
        if l.last() == Some(&b'\r') {
            l.pop();
        }
        if l.len() > 4 << 20 {
            return Err(std::io::Error::other("bufio.Scanner: token too long"));
        }
        out.push(l);
    }
    Ok(out)
}

/// The last record of a log's file. What a stop cut short after the last
/// line is made whole or dropped first: the next record would go on in it,
/// and the log never verify again.
fn last_record(path: &Path) -> std::io::Result<Option<AuditRecord>> {
    let b = std::fs::read(path)?;
    let end = b.iter().rposition(|c| *c == b'\n').map_or(0, |i| i + 1);
    let cut_short = AuditRecord::parse(&b[end..]);
    if end < b.len() {
        let _ = match &cut_short {
            Some(_) => std::fs::OpenOptions::new().append(true).open(path).and_then(|mut f| f.write_all(b"\n")),
            None => cut(path, end as u64),
        };
    }
    Ok(cut_short.or_else(|| b[..end].rsplit(|c| *c == b'\n').find_map(AuditRecord::parse)))
}

fn cut(path: &Path, len: u64) -> std::io::Result<()> {
    std::fs::OpenOptions::new().write(true).open(path)?.set_len(len)
}

/// Adds line to path, open as f and len long: whole, or none of it.
fn add_line(f: &mut impl Write, path: &Path, len: u64, line: &[u8]) -> std::io::Result<()> {
    f.write_all(line).inspect_err(|_| {
        let _ = cut(path, len);
    })
}

impl Audit {
    /// `OpenAudit`: the log in dir, going on from its last record.
    pub(crate) fn open(&self, dir: &Path, signer: Option<SoftwareKey>) -> crate::Result<()> {
        aide_base::gofile::mkdir_all(dir, 0o700).map_err(|e| crate::plain(e.to_string()))?;
        let mut a = Inner { dir: Some(dir.to_path_buf()), signer, ..Default::default() };
        // A file may hold no record: its first one was never written whole.
        for path in files(dir).iter().rev() {
            if let Some(r) = last_record(path).map_err(|e| crate::plain(e.to_string()))? {
                a.seq = r.seq;
                a.prev = r.hash;
                break;
            }
        }
        *self.inner.lock().unwrap() = a;
        Ok(())
    }

    /// `Log`: appends r, and a checkpoint every 100 records.
    pub(crate) fn log(&self, r: AuditRecord) {
        let mut a = self.inner.lock().unwrap();
        if a.dir.is_none() {
            return;
        }
        if let Err(e) = append(&mut a, r) {
            eprintln!("audit: {e}");
            return;
        }
        if a.seq.is_multiple_of(100)
            && let Some(k) = &a.signer
            && let Ok(sig) = k.sign_message(format!("{}{}", aide_base::legacy::AUDIT, a.prev).as_bytes())
        {
            let sig = base64::engine::general_purpose::STANDARD.encode(sig);
            let _ = append(&mut a, AuditRecord { kind: "checkpoint".into(), sig, ..Default::default() });
        }
    }

    /// `Close`: closes the month's file; later records are dropped.
    pub(crate) fn close(&self) {
        let mut a = self.inner.lock().unwrap();
        a.f = None;
        a.dir = None;
    }
}

/// `appendLocked`.
fn append(a: &mut Inner, mut r: AuditRecord) -> std::io::Result<()> {
    let now = jiff::Timestamp::now();
    r.seq = a.seq + 1;
    r.ts = now.to_string();
    r.prev = a.prev.clone();
    r.hash = record_hash(&r);
    let mut b = r.json().into_bytes();
    b.push(b'\n');
    let month = now.strftime("%Y-%m").to_string();
    let path = a.dir.clone().unwrap_or_default().join(format!("{month}.jsonl"));
    if a.f.is_none() || month != a.month {
        let mut o = std::fs::OpenOptions::new();
        o.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let f = o.open(&path)?;
        a.f = Some(f);
        a.month = month;
    }
    let f = a.f.as_mut().expect("opened");
    let len = f.metadata()?.len();
    add_line(f, &path, len, &b)?;
    a.seq = r.seq;
    a.prev = r.hash;
    Ok(())
}

/// `VerifyAudit`: checks the whole chain and every checkpoint signature,
/// made by one of keys (the machine's, and those it had before; none:
/// chain only), and counts the records.
pub(crate) fn verify_audit(dir: &Path, keys: &[SoftwareKey]) -> (usize, Option<String>) {
    let mut prev = String::new();
    let mut records = 0;
    for path in files(dir) {
        let p = path.to_string_lossy().into_owned();
        let ls = match lines(&path) {
            Ok(l) => l,
            Err(e) => return (records, Some(format!("open {p}: {e}"))),
        };
        for l in ls {
            let Some(r) = AuditRecord::parse(&l) else {
                let why = match serde_json::from_slice::<serde_json::Value>(&l) {
                    Err(_) => "invalid character in JSON".to_string(),
                    Ok(_) => "json: cannot unmarshal into Go value of type machine.AuditRecord".to_string(),
                };
                return (records, Some(format!("{p}: bad record: {why}")));
            };
            if r.prev != prev || record_hash(&r) != r.hash {
                return (records, Some(format!("{p}: chain broken at seq {}", r.seq)));
            }
            if r.kind == "checkpoint" && !keys.is_empty() {
                let sig = base64::engine::general_purpose::STANDARD.decode(&r.sig).unwrap_or_default();
                let msg = format!("{}{}", aide_base::legacy::AUDIT, r.prev);
                if !keys.iter().any(|k| aide_identity::verify_raw(&k.public(), msg.as_bytes(), &sig).is_ok()) {
                    return (records, Some(format!("bad checkpoint signature at seq {}", r.seq)));
                }
            }
            prev = r.hash;
            records += 1;
        }
    }
    (records, None)
}

/// `sha`: the start of s's SHA-256, as the audit log records what was
/// sent without its text.
pub(crate) fn sha(s: &str) -> String {
    sha2::Sha256::digest(s.as_bytes())[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// `retiredKeys`: the keys this machine had before (keys/retired).
pub(crate) fn retired_keys(data_dir: &Path) -> Vec<SoftwareKey> {
    let key = crate::open::key_path(data_dir);
    let dir = key.parent().map(|p| p.join("retired")).unwrap_or_default();
    files_with(&dir, ".key").iter().filter_map(|p| SoftwareKey::load(p).ok()).collect()
}

fn files_with(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(ext)))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

impl crate::Machine {
    /// `audit.Log`.
    pub(crate) fn audit_log(&self, r: AuditRecord) {
        self.audit.log(r);
    }

    /// `VerifyAudit`: the machine's audit log, checked with its key and
    /// those it had before.
    pub fn verify_audit(&self) -> (usize, Option<String>) {
        let mut keys = vec![self.key.clone()];
        keys.extend(retired_keys(&self.cfg.data_dir));
        verify_audit(&self.cfg.data_dir.join("audit"), &keys)
    }
}

impl crate::sessions::Sessions {
    /// `audit.Log`, through the machine the sessions are of.
    pub(crate) fn audit_log(&self, r: AuditRecord) {
        if let Some(n) = self.machine() {
            n.audit.log(r);
        }
    }
}

#[cfg(test)]
mod tests;
