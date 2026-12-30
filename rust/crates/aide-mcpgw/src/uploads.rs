//! Files an agent attaches through the gateway (工单 #240):
//! file_upload gives an address, which the agent's shell PUTs the file to
//! (curl -T), and session_start and message_send name the file in attach,
//! passed on as the CLI's --file. An upload is its connection's alone,
//! waits 30 minutes, and is gone once a message carried it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use bytes::Bytes;
use http::StatusCode;

use crate::gateway::{Gateway, random_token};
use crate::goval::{Val, val_obj};
use crate::mcp::CallResult;
use crate::store::{Connection, STATE_ACTIVE};
use crate::tools::failure;
use crate::web::{Resp, write_json};

pub(crate) const UPLOAD_TTL: i64 = 30 * 60 * 1000;
/// What a message carries at most, as the machine takes it: 20 files,
/// 32 MiB in all. A connection's waiting uploads stay within the same.
pub(crate) const MAX_UPLOADS: usize = 20;
pub(crate) const MAX_UPLOAD_BYTES: i64 = 32 << 20;

pub(crate) const UPLOAD_LIMITS: &str = "a message carries at most 20 files, 32 MiB in all";

pub(crate) const ATTACH_DESCRIPTION: &str = "To attach images or other files (documents, logs, archives), upload each first: call file_upload with its name, PUT the file's bytes to the url it returns (curl -T <file> '<url>'), then pass the returned file ids in attach. At most 20 files, 32 MiB in all, per message. The agent gets each file saved on its machine (images as images when it takes them); session_events lists them.";

/// `attachTools`: the tools that take attach.
pub(crate) fn attach_tools(name: &str) -> bool {
    matches!(name, "session_start" | "message_send")
}

struct Upload {
    conn: String,
    name: String,
    /// The file, once it came.
    path: Option<PathBuf>,
    size: i64,
    receiving: bool,
    expires: i64,
}

#[derive(Default)]
pub(crate) struct Uploads {
    /// Made on first use.
    dir: Option<PathBuf>,
    m: HashMap<String, Upload>,
}

impl Uploads {
    /// What expired goes.
    fn sweep(&mut self, now: i64) {
        let gone: Vec<String> =
            self.m.iter().filter(|(_, u)| now > u.expires && !u.receiving).map(|(id, _)| id.clone()).collect();
        for id in gone {
            self.forget(&id);
        }
    }

    fn forget(&mut self, id: &str) {
        if let Some(u) = self.m.remove(id)
            && let Some(p) = u.path
            && let Some(dir) = p.parent()
        {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    pub(crate) fn close(&mut self) {
        if let Some(d) = self.dir.take() {
            let _ = std::fs::remove_dir_all(d);
        }
        self.m.clear();
    }
}

/// `time.Time.UTC().Format(time.RFC3339)` of a time in ms.
pub(crate) fn rfc3339(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem / 60 % 60, rem % 60)
}

/// `filepath.Base` (on Unix).
fn base(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let t = p.trim_end_matches('/');
    if t.is_empty() {
        return "/".into();
    }
    t.rsplit('/').next().unwrap_or(t).to_string()
}

/// `sizeWords`.
fn size_words(n: i64) -> String {
    if n >= 1 << 20 { format!("{:.1} MiB", n as f64 / (1 << 20) as f64) } else { format!("{} KiB", n >> 10) }
}

impl Gateway {
    /// `uploadTool`: file_upload, an address to PUT one file to.
    pub(crate) fn upload_tool(self: &Arc<Self>, c: &Connection, args: Option<&[u8]>) -> CallResult {
        if c.state != STATE_ACTIVE {
            return CallResult::doc(failure(3, "revoked", &crate::connections::status_next(c), "", false));
        }
        let why = self.limits.check(&c.id, false, self.now());
        if !why.is_empty() {
            return CallResult::doc(failure(7, "rate_limit", why, "wait a little, then try again", true));
        }
        let raw = args.map(|a| crate::goval::field_str(a, "name")).unwrap_or_default();
        let name = base(&raw.trim().replace('\\', "/"));
        // Not local: Windows reads "C:" as its root and NUL as a device.
        if name == "." || name == "/" || name == ".." || name.len() > 255 || name.contains('\0') {
            return CallResult::doc(failure(
                2,
                "usage",
                "name is required: the file's name, such as screenshot.png",
                "",
                false,
            ));
        }
        let now = self.now();
        let id = {
            let mut f = self.files.lock().unwrap();
            f.sweep(now);
            let n = f.m.values().filter(|u| u.conn == c.id).count();
            if n >= MAX_UPLOADS {
                return CallResult::doc(failure(
                    2,
                    "usage",
                    &format!("{n} uploads wait already: {UPLOAD_LIMITS}"),
                    "attach them to a message first, or wait until they expire, 30 minutes after file_upload",
                    false,
                ));
            }
            let id = format!("up_{}", random_token(24));
            f.m.insert(
                id.clone(),
                Upload {
                    conn: c.id.clone(),
                    name: name.clone(),
                    path: None,
                    size: 0,
                    receiving: false,
                    expires: now + UPLOAD_TTL,
                },
            );
            id
        };
        let mut u = self.resource.clone();
        // The id is URL-safe: the path is written as it is.
        u.path = format!("/mcp/upload/{id}");
        u.raw_path = u.path.clone();
        u.raw_query = String::new();
        u.fragment = String::new();
        u.raw_fragment = String::new();
        u.force_query = false;
        let url = u.string();
        let doc = val_obj! {"ok" => true, "exit_code" => 0i64, "error" => (),
            "upload" => val_obj!{"file" => id.clone(), "name" => name, "url" => url.clone(), "method" => "PUT",
                "max_bytes" => MAX_UPLOAD_BYTES, "expires_at" => rfc3339(now + UPLOAD_TTL)},
            "hint" => format!("PUT the file's bytes to upload.url (curl -T <file> '{url}'), then pass upload.file in attach of session_start or message_send; {UPLOAD_LIMITS}"),
        };
        CallResult::doc(doc.indented())
    }

    /// The room the upload at id may take, held while its bytes come; or
    /// the answer that refuses it.
    pub(crate) fn begin_upload(self: &Arc<Self>, id: &str) -> Result<(i64, PathBuf), Resp> {
        let now = self.now();
        let mut f = self.files.lock().unwrap();
        f.sweep(now);
        let Some(up) = f.m.get(id) else {
            return Err(write_json(
                StatusCode::NOT_FOUND,
                &val_json(val_obj! {"error" => "no such upload address, or it expired: call file_upload again"}),
            ));
        };
        if up.path.is_some() || up.receiving {
            return Err(write_json(
                StatusCode::CONFLICT,
                &val_json(
                    val_obj! {"error" => "this address took its file already: call file_upload for another file"},
                ),
            ));
        }
        let conn = up.conn.clone();
        let room = MAX_UPLOAD_BYTES - f.m.values().filter(|o| o.conn == conn).map(|o| o.size).sum::<i64>();
        if f.dir.is_none() {
            let dir = std::env::temp_dir().join(format!("aide-mcp-uploads-{}", random_token(8)));
            if let Err(e) = std::fs::create_dir(&dir) {
                return Err(write_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &val_json(val_obj! {"error" => e.to_string()}),
                ));
            }
            f.dir = Some(dir);
        }
        let dir = f.dir.clone().unwrap().join(id);
        let up = f.m.get_mut(id).unwrap();
        up.receiving = true;
        up.size = room;
        Ok((room, dir.join(&up.name)))
    }

    /// `handleUpload`, once the body was read (at most room + 1 bytes;
    /// `cut` when it broke off).
    pub(crate) fn finish_upload(
        self: &Arc<Self>,
        id: &str,
        room: i64,
        path: PathBuf,
        body: Result<Bytes, String>,
    ) -> Resp {
        let dir = path.parent().map(PathBuf::from).unwrap_or_default();
        let saved = body.and_then(|b| {
            if b.len() as i64 > room {
                return Err("\0too big".into());
            }
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            use std::io::Write;
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut f = opts.open(&path).map_err(|e| e.to_string())?;
            f.write_all(&b).map_err(|e| e.to_string())?;
            Ok(b.len() as i64)
        });
        let mut f = self.files.lock().unwrap();
        if let Some(up) = f.m.get_mut(id) {
            up.receiving = false;
            up.size = 0;
        }
        match saved {
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                if e == "\0too big" {
                    return write_json(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        &val_json(
                            val_obj! {"error" => format!("too large: {UPLOAD_LIMITS}, and this connection's waiting uploads leave room for {}", size_words(room))},
                        ),
                    );
                }
                write_json(
                    StatusCode::BAD_REQUEST,
                    &val_json(val_obj! {"error" => format!("the upload broke off: {e}")}),
                )
            }
            Ok(size) => {
                let Some(up) = f.m.get_mut(id) else {
                    let _ = std::fs::remove_dir_all(&dir);
                    return write_json(
                        StatusCode::NOT_FOUND,
                        &val_json(
                            val_obj! {"error" => "no such upload address, or it expired: call file_upload again"},
                        ),
                    );
                };
                up.path = Some(path);
                up.size = size;
                let name = up.name.clone();
                write_json(
                    StatusCode::OK,
                    &val_json(val_obj! {"ok" => true, "file" => id, "name" => name, "size" => size}),
                )
            }
        }
    }

    /// `attachArgs`: the connection's uploaded files that attach names, as
    /// --file arguments.
    pub(crate) fn attach_args(
        &self,
        conn: &str,
        t: &aide_cli::Tool,
        values: &mut serde_json::Map<String, serde_json::Value>,
    ) -> Result<(Vec<String>, Vec<String>), String> {
        if !attach_tools(&t.name) {
            return Ok((vec![], vec![]));
        }
        let Some(v) = values.remove("attach") else { return Ok((vec![], vec![])) };
        let list = v.as_array().ok_or("attach: a list of file ids from file_upload")?;
        let mut f = self.files.lock().unwrap();
        f.sweep(self.now());
        let (mut ids, mut args) = (Vec::<String>::new(), Vec::new());
        for x in list {
            let id = x.as_str().unwrap_or("");
            match f.m.get(id) {
                Some(up) if up.conn == conn => match &up.path {
                    None => {
                        return Err(format!(
                            "attach: {id} ({}) has not been uploaded: PUT its bytes to the url file_upload returned first",
                            up.name
                        ));
                    }
                    Some(_) if ids.iter().any(|i| i == id) => continue,
                    Some(p) => {
                        ids.push(id.to_string());
                        args.push(format!("--file={}", p.display()));
                    }
                },
                _ => {
                    return Err(format!(
                        "attach: no file {}: an id file_upload returned to this connection, within 30 minutes and not yet sent",
                        crate::clients::go_quote(id)
                    ));
                }
            }
        }
        Ok((ids, args))
    }

    /// `sent`: the files a message carried go, once the command ran to the
    /// session (done, the turn failed or timed out waiting, or it asked).
    pub(crate) fn sent(&self, ids: &[String], code: i32) {
        if !matches!(code, 0 | 5 | 6 | 8) {
            return;
        }
        let mut f = self.files.lock().unwrap();
        for id in ids {
            f.forget(id);
        }
    }
}

/// A value, for write_json (Go's writeJSON of a map: sorted keys, no HTML
/// escapes).
fn val_json(v: Val) -> serde_json::Value {
    fn conv(v: Val) -> serde_json::Value {
        use serde_json::Value as V;
        match v {
            Val::Null => V::Null,
            Val::Bool(b) => V::Bool(b),
            Val::Num(n) if n.fract() == 0.0 && n.abs() < 9.007e15 => V::from(n as i64),
            Val::Num(n) => V::from(n),
            Val::Str(s) => V::String(s),
            Val::Arr(a) => V::Array(a.into_iter().map(conv).collect()),
            Val::Obj(o) => V::Object(o.into_iter().map(|(k, v)| (k, conv(v))).collect()),
            Val::Raw(r) => serde_json::from_str(&r).unwrap_or(V::Null),
        }
    }
    conv(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_names_as_go() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(1_798_416_000_999), "2026-12-28T00:00:00Z");
        assert_eq!(rfc3339(951_782_400_000), "2000-02-29T00:00:00Z");
        assert_eq!(base("a/b.png"), "b.png");
        assert_eq!(base("a/b/"), "b");
        assert_eq!(base("///"), "/");
        assert_eq!(base(""), ".");
        assert_eq!(size_words(5 << 20), "5.0 MiB");
        assert_eq!(size_words(3000), "2 KiB");
    }
}
