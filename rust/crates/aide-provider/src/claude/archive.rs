//! `archive.go`: archiving in the Claude desktop app (工单 #67): a session
//! Aide runs is listed there by the record Aide wrote for it (desktop.rs);
//! archived on one side, it is archived on the other. The app keeps it in
//! the record (isArchived) and in its folder's archived-sessions.idx; both
//! are set, the rest of the record kept as it is. Like the record itself,
//! the app reads them when it starts.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use serde_json::{Map, Value, json};

use super::desktop::desktop_indexes;
use super::native::records;
use crate::Error;

/// The record files of ref in the indexes:
/// <index>/<account>/<workspace>/local_<ref>.json, in Go's Glob order.
fn record_files(indexes: &[String], r#ref: &str) -> Vec<String> {
    let name = format!("local_{ref}.json");
    let mut out = Vec::new();
    for idx in indexes {
        let mut accts: Vec<_> =
            std::fs::read_dir(idx).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
        accts.sort();
        for a in accts {
            let mut orgs: Vec<_> =
                std::fs::read_dir(&a).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
            orgs.sort();
            for o in orgs {
                let f = o.join(&name);
                if f.symlink_metadata().is_ok() {
                    out.push(f.to_string_lossy().into_owned());
                }
            }
        }
    }
    out
}

/// `Archive`: the session ref archived (or unarchived) in the desktop
/// app's index, where it has a record; none (no app, or not listed):
/// nothing to do.
pub(super) fn archive(dirs: &super::UserDirs, r#ref: &str, archived: bool) -> Result<(), Error> {
    if r#ref.is_empty() || r#ref.contains(['/', '\\', '*', '?', '[', ']']) || r#ref.contains("..") {
        return Ok(());
    }
    for f in record_files(&desktop_indexes(&dirs.home, &dirs.app_data, &dirs.local_app_data), r#ref) {
        set_record_archived(&f, archived)?;
        let dir = Path::new(&f).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        set_index_archived(&dir, &format!("local_{ref}"), archived)?;
    }
    Ok(())
}

/// `Archived`: whether the desktop app has each of these sessions
/// archived, for those it lists.
pub(super) fn archived(dirs: &super::UserDirs, refs: &[String]) -> Option<HashMap<String, bool>> {
    let recs = records(&desktop_indexes(&dirs.home, &dirs.app_data, &dirs.local_app_data));
    if recs.is_empty() {
        return None;
    }
    let mut out = HashMap::new();
    for r in recs {
        let mut id = r.cli_session_id().to_string();
        if id.is_empty() {
            id = r.session_id().strip_prefix("local_").unwrap_or(r.session_id()).to_string();
        }
        if refs.contains(&id) {
            out.insert(id, r.is_archived());
        }
    }
    Some(out)
}

fn set_record_archived(path: &str, archived: bool) -> Result<(), Error> {
    let b = std::fs::read(path).map_err(|e| Error::from(e).wrap(format!("open {path}")))?;
    let mut r = match serde_json::from_slice::<Value>(&b).map_err(|e| Error::new(e.to_string()))? {
        Value::Object(m) => m,
        Value::Null => Map::new(),
        _ => return Err(Error::new("json: cannot unmarshal into Go value of type map[string]interface {}")),
    };
    if r.get("isArchived").and_then(Value::as_bool).unwrap_or(false) == archived {
        return Ok(());
    }
    r.insert("isArchived".into(), Value::Bool(archived));
    write_whole(path, &Value::Object(r))
}

/// `indexMu`: orders the changes of archived-sessions.idx files: each
/// reads the file and writes it whole (工单 #239 P-L04).
static INDEX_MU: Mutex<()> = Mutex::new(());

/// `setIndexArchived`: id put in the folder's archived-sessions.idx, or
/// taken out.
pub(super) fn set_index_archived(dir: &str, id: &str, archived: bool) -> Result<(), Error> {
    let _g = INDEX_MU.lock().unwrap_or_else(|e| e.into_inner());
    let path = Path::new(dir).join("archived-sessions.idx").to_string_lossy().into_owned();
    let fresh = || json!({"v": 1, "archived": []}).as_object().cloned().unwrap_or_default();
    let mut idx = fresh();
    match std::fs::read(&path) {
        Ok(b) => {
            // Go's json into the map: what the file has goes over the
            // defaults; null starts again; anything else changes nothing.
            match serde_json::from_slice::<Value>(&b) {
                Ok(Value::Object(m)) => idx.extend(m),
                Ok(Value::Null) => idx = fresh(),
                _ => {}
            }
        }
        Err(_) if !archived => return Ok(()),
        Err(_) => {}
    }
    let mut list = Vec::new();
    let mut present = false;
    if let Some(Value::Array(l)) = idx.get("archived") {
        for x in l {
            if x.as_str() == Some(id) {
                present = true;
                if !archived {
                    continue;
                }
            }
            list.push(x.clone());
        }
    }
    if present == archived {
        return Ok(());
    }
    if archived {
        list.push(Value::from(id));
    }
    idx.insert("archived".into(), Value::Array(list));
    write_whole(&path, &Value::Object(idx))
}

/// `writeWhole`: v as JSON under a unique temp file first, then put in
/// place.
fn write_whole(path: &str, v: &Value) -> Result<(), Error> {
    let b = serde_json::to_vec_pretty(v).map_err(|e| Error::new(e.to_string()))?;
    let dir = Path::new(path).parent().unwrap_or(Path::new("."));
    let tmp = tempfile::Builder::new().prefix(".aide-").suffix(".tmp").tempfile_in(dir).map_err(Error::from)?;
    std::fs::write(tmp.path(), b).map_err(Error::from)?;
    tmp.persist(path).map_err(|e| Error::from(e.error))?;
    Ok(())
}
