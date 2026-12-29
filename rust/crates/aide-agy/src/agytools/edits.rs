//! edits.go: apply_edits, every file and hunk checked in memory before
//! anything is written, then written all together or not at all.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;

use super::gojson::{self, At, Val};
use super::search::{
    canonicalize_target_ancestors, detect_utf16_bom, is_binary_bytes, is_git_internal_path, is_path_inside_root,
    resolve_work_root, sanitized_child_env,
};
use super::slim::{MAX_INLINE_BYTES, SlimOptions, slice_head, slice_head_snap_newline, slim_tool_output};
use super::{Env, gore, verify};
use crate::gopath;

const MAX_EDIT_FILES: usize = 50;
const MAX_EDIT_FILE_BYTES: u64 = 10 << 20;
const MAX_DRIFT_RECOVERY_LINES: usize = 50;
const CLOSEST_SNIPPET_LINES: usize = 20;
const DEFAULT_VERIFY_TIMEOUT_S: i64 = 60;
const MAX_VERIFY_TIMEOUT_S: i64 = 300;

/// `EditHunk`: one target replaced inside a file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditHunk {
    pub target: String,
    pub replacement: String,
    pub start_line: i64,
    pub end_line: i64,
    pub replace_all: bool,
}

/// `FileEdit`: hunks for a file, or the content of one to create.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileEdit {
    pub path: String,
    pub hunks: Vec<EditHunk>,
    pub create: Option<String>,
    pub overwrite: bool,
}

/// What `ApplyEditsInput.Edits` held: Go takes the edits as a slice, a
/// JSON-encoded array string, or the raw JSON of the call's arguments.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Edits {
    #[default]
    Missing,
    Files(Vec<FileEdit>),
    Text(String),
    Json(RawJson),
}

/// The `edits` member of a call's arguments, as given.
#[derive(Clone, Debug, PartialEq)]
pub struct RawJson(Val);

/// `ApplyEditsInput`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ApplyEditsInput {
    pub edits: Edits,
    pub dry_run: bool,
    pub verify: String,
    pub verify_timeout_sec: i64,
}

fn field_err(k: &str, e: String) -> String {
    format!("field {}: {e}", aide_base::goquote::quote(k))
}

impl EditHunk {
    /// `UnmarshalJSON`: snake_case or camelCase keys, and the common aliases
    /// of target and replacement.
    fn from_val(v: &Val) -> Result<EditHunk, String> {
        let m = gojson::raw_map(v)?;
        let pick_str = |keys: &[&str]| match gojson::pick(m, keys) {
            Some((k, v)) => gojson::string(v, At::Top).map(Option::unwrap_or_default).map_err(|e| field_err(k, e)),
            None => Ok(String::new()),
        };
        let pick_int = |keys: &[&str]| match gojson::pick(m, keys) {
            Some((k, v)) => gojson::int(v, At::Top).map(Option::unwrap_or_default).map_err(|e| field_err(k, e)),
            None => Ok(0),
        };
        Ok(EditHunk {
            target: pick_str(&["target", "old_string", "oldText"])?,
            replacement: pick_str(&["replacement", "new_string", "newText"])?,
            start_line: pick_int(&["start_line", "startLine"])?,
            end_line: pick_int(&["end_line", "endLine"])?,
            replace_all: match gojson::pick(m, &["replace_all", "replaceAll"]) {
                Some((k, v)) => {
                    gojson::boolean(v, At::Top).map(Option::unwrap_or_default).map_err(|e| field_err(k, e))?
                }
                None => false,
            },
        })
    }
}

/// `[]FileEdit` from v as Go's decoder reads it (fields by name, any case).
fn file_edits_from(v: &Val) -> Result<Vec<FileEdit>, String> {
    let items = match v {
        Val::Null => return Ok(Vec::new()),
        Val::Arr(items) => items,
        v => return Err(gojson::type_error(gojson::kind(v), At::Top, "[]agytools.FileEdit")),
    };
    let mut out = Vec::with_capacity(items.len());
    let mut first: Option<String> = None;
    for (i, it) in items.iter().enumerate() {
        let mut fe = FileEdit::default();
        match it {
            Val::Null => {}
            Val::Obj(members) => {
                for (k, v) in members {
                    let r = if gojson::field_name_matches(k, "path") {
                        gojson::string(v, At::Field(i, k)).map(|s| {
                            if let Some(s) = s {
                                fe.path = s;
                            }
                        })
                    } else if gojson::field_name_matches(k, "hunks") {
                        match v {
                            Val::Null => {
                                fe.hunks.clear();
                                Ok(())
                            }
                            Val::Arr(hs) => {
                                fe.hunks.clear();
                                let mut r = Ok(());
                                for h in hs {
                                    match EditHunk::from_val(h) {
                                        Ok(h) => fe.hunks.push(h),
                                        Err(e) => {
                                            fe.hunks.push(EditHunk::default());
                                            if r.is_ok() {
                                                r = Err(e);
                                            }
                                        }
                                    }
                                }
                                r
                            }
                            v => Err(gojson::type_error(gojson::kind(v), At::Field(i, k), "[]agytools.EditHunk")),
                        }
                    } else if gojson::field_name_matches(k, "create") {
                        match v {
                            Val::Null => {
                                fe.create = None;
                                Ok(())
                            }
                            Val::Str(s) => {
                                fe.create = Some(s.clone());
                                Ok(())
                            }
                            v => Err(gojson::type_error(gojson::kind(v), At::Field(i, k), "string")),
                        }
                    } else if gojson::field_name_matches(k, "overwrite") {
                        gojson::boolean(v, At::Field(i, k)).map(|b| {
                            if let Some(b) = b {
                                fe.overwrite = b;
                            }
                        })
                    } else {
                        Ok(())
                    };
                    if let Err(e) = r {
                        first.get_or_insert(e);
                    }
                }
            }
            v => {
                first.get_or_insert(gojson::type_error(gojson::kind(v), At::Elem(i), "agytools.FileEdit"));
            }
        }
        out.push(fe);
    }
    first.map_or(Ok(out), Err)
}

impl ApplyEditsInput {
    /// Go's `json.Unmarshal` into an ApplyEditsInput (snake_case or
    /// camelCase options; the edits kept as given).
    pub fn from_json(data: &[u8]) -> Result<ApplyEditsInput, String> {
        let v = gojson::parse(data)?;
        let m = gojson::raw_map(&v)?;
        let mut in_ = ApplyEditsInput::default();
        if let Some(e) = gojson::get(m, "edits") {
            in_.edits = Edits::Json(RawJson(e.clone()));
        }
        if let Some((k, v)) = gojson::pick(m, &["dry_run", "dryRun"]) {
            in_.dry_run = gojson::boolean(v, At::Top).map_err(|e| field_err(k, e))?.unwrap_or_default();
        }
        if let Some((_, v)) = gojson::pick(m, &["verify"]) {
            in_.verify = gojson::string(v, At::Top).map_err(|e| field_err("verify", e))?.unwrap_or_default();
        }
        if let Some((k, v)) = gojson::pick(m, &["verify_timeout_sec", "verifyTimeoutSec"]) {
            in_.verify_timeout_sec = gojson::int(v, At::Top).map_err(|e| field_err(k, e))?.unwrap_or_default();
        }
        Ok(in_)
    }
}

#[cfg(test)]
pub(crate) type FaultHook = dyn Fn(&str, usize) -> Option<String>;

#[cfg(test)]
thread_local! {
    /// `testCommitFaultHook`: an OS write error injected mid-commit.
    pub(crate) static COMMIT_FAULT: std::cell::RefCell<Option<Box<FaultHook>>> =
        const { std::cell::RefCell::new(None) };
}

fn commit_fault(_rel: &str, _idx: usize) -> Option<String> {
    #[cfg(test)]
    return COMMIT_FAULT.with(|h| h.borrow().as_ref().and_then(|f| f(_rel, _idx)));
    #[cfg(not(test))]
    None
}

#[derive(Clone, Copy)]
struct MatchSpan<'a> {
    start: usize,
    end: usize,
    replacement: &'a str,
    hunk_idx: usize,
}

#[derive(Clone, Debug, Default)]
struct PlannedWrite {
    target_path: String,
    rel_path: String,
    existed: bool,
    original_bytes: Vec<u8>,
    original_mode: u32,
    new_bytes: Vec<u8>,
    hunk_count: usize,
    line_delta: i64,
    created: bool,
    no_op: bool,
    shifted: Vec<String>,
}

static TOKEN_EXTRACT: LazyLock<Regex> = LazyLock::new(|| gore::must(r"[A-Za-z0-9_$]{3,}|[\p{Han}]{2,}"));

/// `ApplyEdits`: every file and hunk checked in memory first, then all
/// written together (rolled back on an OS error), then verify run when
/// allowed.
pub fn apply_edits(env: &Env, in_: ApplyEditsInput) -> Result<String, String> {
    if env.allow_write_fn.as_ref().is_some_and(|f| !f()) {
        return Err("apply_edits: modifying files is not allowed in read-only mode (0 files modified)".into());
    }
    let verify_cmd = in_.verify.trim();
    let allow_verify = match &env.allow_verify_fn {
        Some(f) => f(),
        None => env.allow_verify,
    };
    if !verify_cmd.is_empty() && !allow_verify {
        return Err("apply_edits: 'verify' requires full-access/shell permission (0 files modified)".into());
    }
    let edits =
        parse_file_edits(in_.edits).map_err(|e| format!("apply_edits validation failed (0 files modified): {e}"))?;
    if edits.is_empty() {
        return Err(
            "apply_edits validation failed (0 files modified): 'edits' must contain at least 1 file edit".into()
        );
    }
    if edits.len() > MAX_EDIT_FILES {
        return Err(format!(
            "apply_edits validation failed (0 files modified): 'edits' supports at most {MAX_EDIT_FILES} files per call (got {})",
            edits.len()
        ));
    }
    let work_root = resolve_work_root(&env.work_dir).map_err(|e| format!("apply_edits: {e}"))?;

    struct Merged {
        target_path: String,
        rel_path: String,
        create: Option<String>,
        overwrite: bool,
        hunks: Vec<EditHunk>,
    }
    let mut order: Vec<String> = Vec::new();
    let mut merged: HashMap<String, Merged> = HashMap::new();
    let mut val_errors: Vec<String> = Vec::new();
    for (i, entry) in edits.into_iter().enumerate() {
        let raw_path = entry.path.trim();
        if raw_path.is_empty() {
            val_errors.push(format!("edits[{i}]: 'path' must be a non-empty string"));
            continue;
        }
        let (target_path, rel_path) = match resolve_and_validate_edit_path(&work_root, raw_path) {
            Ok(p) => p,
            Err(e) => {
                val_errors.push(format!("{raw_path}: {e}"));
                continue;
            }
        };
        if is_git_internal_path(raw_path) || is_git_internal_path(&rel_path) || is_git_internal_path(&target_path) {
            val_errors.push(format!("{rel_path}: refusing to modify Git internal metadata (.git)"));
            continue;
        }
        let (has_create, has_hunks) = (entry.create.is_some(), !entry.hunks.is_empty());
        if !has_create && !has_hunks {
            val_errors.push(format!("{rel_path}: specify either non-empty 'hunks' or 'create'"));
            continue;
        }
        if has_create && has_hunks {
            val_errors.push(format!("{rel_path}: cannot specify both 'create' and 'hunks' on the same entry"));
            continue;
        }
        match merged.get_mut(&target_path) {
            None => {
                order.push(target_path.clone());
                merged.insert(
                    target_path.clone(),
                    Merged {
                        target_path,
                        rel_path,
                        create: entry.create,
                        overwrite: entry.overwrite,
                        hunks: entry.hunks,
                    },
                );
            }
            Some(cur) => {
                if has_create || cur.create.is_some() {
                    val_errors.push(format!("{rel_path}: duplicate entries cannot mix 'create' with other edits"));
                    continue;
                }
                cur.hunks.extend(entry.hunks);
            }
        }
    }
    if !val_errors.is_empty() {
        return Err(format_validation_failure(&val_errors));
    }

    let mut plans: Vec<PlannedWrite> = Vec::new();
    for key in &order {
        let item = &merged[key];
        if let Some(content) = &item.create {
            match plan_file_create(&item.target_path, &item.rel_path, content, item.overwrite) {
                Ok(p) => plans.push(p),
                Err(e) => val_errors.push(e),
            }
            continue;
        }
        match plan_file_hunks(&item.target_path, &item.rel_path, &item.hunks) {
            Ok(p) => plans.push(p),
            Err(errs) => val_errors.extend(errs),
        }
    }
    if !val_errors.is_empty() {
        return Err(format_validation_failure(&val_errors));
    }

    let mut summary: Vec<String> = Vec::new();
    let mut no_op_count = 0;
    for p in &plans {
        if p.no_op {
            no_op_count += 1;
            summary.push(format!("- {}: unchanged ({} hunk(s))", p.rel_path, p.hunk_count));
            continue;
        }
        let delta = if p.line_delta == 0 { "0 line delta".to_string() } else { format!("{:+} lines", p.line_delta) };
        if p.created {
            summary.push(format!("- {}: created ({delta})", p.rel_path));
        } else {
            let extra = if p.shifted.is_empty() {
                String::new()
            } else {
                format!(" [drift-recovered: {}]", p.shifted.join(", "))
            };
            summary.push(format!("- {}: applied {} hunk(s) ({delta}){extra}", p.rel_path, p.hunk_count));
        }
    }
    let slim = |s: &str, tool: &str| {
        slim_tool_output(
            s,
            &SlimOptions {
                max_bytes: MAX_INLINE_BYTES,
                spill_dir: env.spill_dir.clone(),
                tool_name: tool.into(),
                ..Default::default()
            },
        )
    };
    if in_.dry_run {
        let out = format!("Dry run passed ({} file(s) validated, 0 written):\n{}", plans.len(), summary.join("\n"));
        return Ok(slim(&out, "apply_edits").text);
    }

    commit_plans_atomically(&plans).map_err(|e| format!("apply_edits commit failed (changes rolled back): {e}"))?;

    let mut header = format!("Applied edits ({} file(s) written", plans.len() - no_op_count);
    if no_op_count > 0 {
        header += &format!(", {no_op_count} unchanged");
    }
    header += "):";
    let mut applied = format!("{header}\n{}", summary.join("\n"));
    if verify_cmd.is_empty() {
        return Ok(slim(&applied, "apply_edits").text);
    }

    let timeout = match in_.verify_timeout_sec {
        n if n <= 0 => DEFAULT_VERIFY_TIMEOUT_S,
        n if n > MAX_VERIFY_TIMEOUT_S => MAX_VERIFY_TIMEOUT_S,
        n => n,
    };
    let (verify_header, verify_raw, verify_failed) =
        run_verify_command(&work_root, verify_cmd, Duration::from_secs(timeout as u64));

    // The summary and verify's output, within MAX_INLINE_BYTES.
    let mut prefix = format!("{applied}\n\n{verify_header}\n");
    if prefix.len() > MAX_INLINE_BYTES / 2 {
        applied = format!(
            "{}\n... [edit summary condensed]",
            slice_head_snap_newline(&applied, (MAX_INLINE_BYTES / 3) as isize)
        );
        prefix = format!("{applied}\n\n{verify_header}\n");
    }
    let budget = 256.max(MAX_INLINE_BYTES as isize - prefix.len() as isize) as usize;
    let slim_verify = slim_tool_output(
        &verify_raw,
        &SlimOptions {
            max_bytes: budget,
            spill_dir: env.spill_dir.clone(),
            tool_name: "apply_edits_verify".into(),
            is_error: verify_failed,
        },
    );
    let combined = prefix + &slim_verify.text;
    Ok(slice_head(&combined, MAX_INLINE_BYTES as isize).to_string())
}

fn parse_file_edits(raw: Edits) -> Result<Vec<FileEdit>, String> {
    match raw {
        Edits::Missing => Err("'edits' is required".into()),
        Edits::Files(v) => Ok(v),
        Edits::Text(s) => {
            let t = s.trim();
            if t.is_empty() {
                return Err("'edits' string is empty".into());
            }
            gojson::parse(t.as_bytes())
                .and_then(|v| file_edits_from(&v))
                .map_err(|e| format!("invalid 'edits' JSON string: {e}"))
        }
        Edits::Json(RawJson(v)) => match v {
            Val::Null => Err("'edits' is empty".into()),
            Val::Str(s) => gojson::parse(s.trim().as_bytes())
                .and_then(|v| file_edits_from(&v))
                .map_err(|e| format!("invalid 'edits' JSON array inside string: {e}")),
            v => file_edits_from(&v).map_err(|e| format!("invalid 'edits' JSON array: {e}")),
        },
    }
}

fn os_err(op: &str, path: &str, e: &std::io::Error) -> String {
    format!("{op} {path}: {}", aide_base::gofile::errno_text(e))
}

fn resolve_and_validate_edit_path(work_root: &str, user_path: &str) -> Result<(String, String), String> {
    let trimmed = user_path.trim();
    let abs = if gopath::is_abs(trimmed) { gopath::clean(trimmed) } else { gopath::join(&[work_root, trimmed]) };
    let canon = canonicalize_target_ancestors(&abs);
    let escapes = || format!("path {} escapes workspace root", aide_base::goquote::quote(user_path));
    if !is_path_inside_root(work_root, &canon) || (!gopath::is_abs(trimmed) && !is_path_inside_root(work_root, &abs)) {
        return Err(escapes());
    }
    // No symlink at or under the workspace on the way (writes never follow one).
    let symlink = || format!("refusing to modify symlink path {}", aide_base::goquote::quote(user_path));
    if let Ok(rel) = gopath::rel(work_root, &abs)
        && rel != "."
        && !rel.starts_with("..")
    {
        let mut cur = work_root.to_string();
        for comp in gopath::to_slash(&rel).split('/') {
            if comp.is_empty() || comp == "." {
                continue;
            }
            cur = gopath::join(&[&cur, comp]);
            match std::fs::symlink_metadata(&cur) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => return Err(os_err("lstat", &cur, &e)),
                Ok(m) if m.file_type().is_symlink() => return Err(symlink()),
                Ok(_) => {}
            }
        }
    }
    if std::fs::symlink_metadata(&canon).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(symlink());
    }
    let rel = gopath::rel(work_root, &canon).map_err(|_| escapes())?;
    Ok((canon, gopath::to_slash(&rel)))
}

fn perm(m: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.permissions().mode() & 0o777
    }
    #[cfg(not(unix))]
    {
        if m.permissions().readonly() { 0o444 } else { 0o666 }
    }
}

fn has_utf8_bom(b: &[u8]) -> bool {
    b.starts_with(b"\xef\xbb\xbf")
}

fn plan_file_create(target: &str, rel: &str, content: &str, overwrite: bool) -> Result<PlannedWrite, String> {
    if content.contains('\0') {
        return Err(format!("{rel}: 'create' content must be valid UTF-8 text without NUL bytes"));
    }
    let mut existed = false;
    let mut orig: Vec<u8> = Vec::new();
    let mut orig_mode = 0o644;
    match std::fs::symlink_metadata(target) {
        Ok(lst) => {
            let ft = lst.file_type();
            if ft.is_symlink() {
                return Err(format!("{rel}: refusing to overwrite symlink"));
            }
            if ft.is_dir() {
                return Err(format!("{rel}: target path is a directory"));
            }
            if !ft.is_file() {
                return Err(format!("{rel}: target path is not a regular file"));
            }
            existed = true;
            if !overwrite {
                return Err(format!("{rel}: file already exists (set overwrite: true to replace it)"));
            }
            if lst.len() > MAX_EDIT_FILE_BYTES {
                return Err(format!("{rel}: existing file exceeds {MAX_EDIT_FILE_BYTES} bytes"));
            }
            orig = aide_base::gofile::read_file(std::path::Path::new(target)).map_err(|e| format!("{rel}: {e}"))?;
            let enc = detect_utf16_bom(&orig);
            if !enc.is_empty() {
                return Err(format!("{rel}: {enc} encoded file is not supported"));
            }
            if is_binary_bytes(&orig) {
                return Err(format!("{rel}: refusing to overwrite binary file"));
            }
            if std::str::from_utf8(&orig).is_err() {
                return Err(format!("{rel}: existing file is not valid UTF-8"));
            }
            orig_mode = perm(&lst);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{rel}: {}", os_err("lstat", target, &e))),
    }
    let had_bom = has_utf8_bom(&orig);
    let mut new_text = content.to_string();
    if had_bom && !new_text.starts_with('\u{feff}') {
        new_text.insert(0, '\u{feff}');
    }
    let clean_new = new_text.strip_prefix('\u{feff}').unwrap_or(&new_text);
    let old_lines = if existed {
        let body = if had_bom { &orig[3..] } else { &orig[..] };
        count_text_lines(&String::from_utf8_lossy(body).replace("\r\n", "\n"))
    } else {
        0
    };
    let new_lines = count_text_lines(&clean_new.replace("\r\n", "\n"));
    let no_op = existed && orig == new_text.as_bytes();
    Ok(PlannedWrite {
        target_path: target.into(),
        rel_path: rel.into(),
        existed,
        original_bytes: orig,
        original_mode: orig_mode,
        new_bytes: new_text.into_bytes(),
        hunk_count: 1,
        line_delta: new_lines as i64 - old_lines as i64,
        created: !existed,
        no_op,
        shifted: Vec::new(),
    })
}

fn plan_file_hunks(target: &str, rel: &str, hunks: &[EditHunk]) -> Result<PlannedWrite, Vec<String>> {
    let one = |s: String| Err(vec![s]);
    let lst = match std::fs::symlink_metadata(target) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return one(format!("{rel}: file does not exist (use 'create' to create a new file)"));
        }
        Err(e) => return one(format!("{rel}: {}", os_err("lstat", target, &e))),
    };
    if lst.file_type().is_symlink() {
        return one(format!("{rel}: refusing to modify symlink"));
    }
    if !lst.file_type().is_file() {
        return one(format!("{rel}: not a regular file"));
    }
    if lst.len() > MAX_EDIT_FILE_BYTES {
        return one(format!("{rel}: file exceeds maximum editable size ({MAX_EDIT_FILE_BYTES} bytes)"));
    }
    let orig = match aide_base::gofile::read_file(std::path::Path::new(target)) {
        Ok(b) => b,
        Err(e) => return one(format!("{rel}: {e}")),
    };
    let enc = detect_utf16_bom(&orig);
    if !enc.is_empty() {
        return one(format!("{rel}: {enc} encoded file is not supported (convert to UTF-8 first)"));
    }
    if is_binary_bytes(&orig) {
        return one(format!("{rel}: binary file cannot be edited as text"));
    }
    let Ok(text) = std::str::from_utf8(&orig) else {
        return one(format!("{rel}: file contains invalid UTF-8 bytes"));
    };
    let had_bom = has_utf8_bom(&orig);
    let raw = if had_bom { &text[3..] } else { text };
    let default_eol = detect_dominant_eol(raw);
    let norm = raw.replace("\r\n", "\n");
    let mut line_starts = compute_line_starts(&norm);
    if !norm.is_empty() && line_starts.last() == Some(&norm.len()) {
        line_starts.pop();
    }

    let mut spans: Vec<MatchSpan<'_>> = Vec::new();
    let mut shifted: Vec<String> = Vec::new();
    let mut errs: Vec<String> = Vec::new();
    let norm_hunks: Vec<(String, String)> =
        hunks.iter().map(|h| (h.target.replace("\r\n", "\n"), h.replacement.replace("\r\n", "\n"))).collect();
    for (idx, (hunk, (norm_target, norm_repl))) in hunks.iter().zip(&norm_hunks).enumerate() {
        let n = idx + 1;
        if hunk.target.is_empty() {
            errs.push(format!("{rel} hunk #{n}: 'target' must be non-empty"));
            continue;
        }
        if hunk.target.contains('\0') || hunk.replacement.contains('\0') {
            errs.push(format!("{rel} hunk #{n}: target and replacement must be valid UTF-8 without NUL bytes"));
            continue;
        }
        if hunk.start_line < 0 || hunk.end_line < 0 {
            errs.push(format!("{rel} hunk #{n}: line bounds must be >= 1 when specified"));
            continue;
        }
        if hunk.start_line > 0 && hunk.end_line > 0 && hunk.end_line < hunk.start_line {
            errs.push(format!("{rel} hunk #{n}: start_line ({}) > end_line ({})", hunk.start_line, hunk.end_line));
            continue;
        }
        let (start_line, end_line) = (hunk.start_line as usize, hunk.end_line as usize);
        let (ws, we) = line_window_offsets(&norm, &line_starts, start_line, end_line);
        let found = find_substring_offsets(&norm, norm_target, ws, we);
        if found.is_empty() {
            let has_bounds = start_line > 0 || end_line > 0;
            if has_bounds {
                let global = find_substring_offsets(&norm, norm_target, 0, norm.len());
                if !hunk.replace_all && global.len() == 1 {
                    let hit = global[0];
                    let m_start = offset_to_line(&line_starts, hit);
                    let m_end = offset_to_line(&line_starts, hit + norm_target.len().saturating_sub(1));
                    let req_start = start_line.max(1);
                    let req_end = if end_line == 0 { req_start.max(line_starts.len()) } else { end_line };
                    let drift = if m_end < req_start { req_start - m_end } else { m_start.saturating_sub(req_end) };
                    if drift <= MAX_DRIFT_RECOVERY_LINES {
                        shifted.push(format!("L{req_start}-{req_end}->L{m_start}-{m_end}"));
                        spans.push(MatchSpan {
                            start: hit,
                            end: hit + norm_target.len(),
                            replacement: norm_repl,
                            hunk_idx: idx,
                        });
                        continue;
                    }
                }
            }
            let range = if has_bounds {
                let e = if end_line == 0 { line_starts.len() } else { end_line };
                format!(" within lines {}-{e}", start_line.max(1))
            } else {
                String::new()
            };
            let snippet = build_closest_20_line_snippet(&norm, norm_target, start_line, end_line);
            errs.push(format!("{rel} hunk #{n}: target text not found{range}.{snippet}"));
            continue;
        }
        if found.len() > 1 && !hunk.replace_all {
            let locs: Vec<String> =
                found.iter().take(8).map(|&off| format!("L{}", offset_to_line(&line_starts, off))).collect();
            errs.push(format!(
                "{rel} hunk #{n}: target matched {} times ({}); narrow start_line/end_line, add context, or set replace_all: true",
                found.len(),
                locs.join(", ")
            ));
            continue;
        }
        for off in found {
            spans.push(MatchSpan { start: off, end: off + norm_target.len(), replacement: norm_repl, hunk_idx: idx });
        }
    }
    if !errs.is_empty() {
        return Err(errs);
    }
    spans.sort_by(|a, b| a.start.cmp(&b.start).then(a.end.cmp(&b.end)));
    for w in spans.windows(2) {
        let (prev, cur) = (w[0], w[1]);
        if cur.start < prev.end {
            errs.push(format!(
                "{rel}: hunk #{} and hunk #{} overlap near line {}; merge overlapping hunks into a single hunk",
                prev.hunk_idx + 1,
                cur.hunk_idx + 1,
                offset_to_line(&line_starts, cur.start)
            ));
        }
    }
    if !errs.is_empty() {
        return Err(errs);
    }
    let updated = apply_spans_preserving_eol(raw, norm.len(), &spans, default_eol);
    let mut new_bytes = Vec::with_capacity(updated.len() + 3);
    if had_bom {
        new_bytes.extend_from_slice(b"\xef\xbb\xbf");
    }
    new_bytes.extend_from_slice(updated.as_bytes());
    let old_lines = count_text_lines(&norm);
    let new_lines = count_text_lines(&updated.replace("\r\n", "\n"));
    Ok(PlannedWrite {
        target_path: target.into(),
        rel_path: rel.into(),
        existed: true,
        no_op: orig == new_bytes,
        original_bytes: orig,
        original_mode: perm(&lst),
        new_bytes,
        hunk_count: spans.len(),
        line_delta: new_lines as i64 - old_lines as i64,
        created: false,
        shifted,
    })
}

fn write_mode(path: &str, data: &[u8], mode: u32) -> Result<(), String> {
    aide_base::gofile::write_file(std::path::Path::new(path), data, mode).map_err(|e| e.to_string())
}

fn chmod(path: &str, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

fn now_nanos() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i64)
}

fn commit_plans_atomically(plans: &[PlannedWrite]) -> Result<(), String> {
    let mut written: Vec<&PlannedWrite> = Vec::new();
    let mut created_dirs: Vec<String> = Vec::new();
    let mut created_set: HashSet<String> = HashSet::new();
    let rollback = |written: &[&PlannedWrite], created_dirs: &[String]| {
        for item in written.iter().rev() {
            if item.existed {
                let _ = write_mode(&item.target_path, &item.original_bytes, item.original_mode);
                chmod(&item.target_path, item.original_mode);
            } else {
                let _ = std::fs::remove_file(&item.target_path);
            }
        }
        for d in created_dirs.iter().rev() {
            let _ = std::fs::remove_dir(d);
        }
    };
    let mut write_idx = 0usize;
    for p in plans {
        if p.no_op {
            continue;
        }
        if let Some(e) = commit_fault(&p.rel_path, write_idx) {
            rollback(&written, &created_dirs);
            return Err(e);
        }
        write_idx += 1;
        let dir = gopath::dir(&p.target_path);
        for missing in collect_missing_dirs(&dir) {
            if created_set.insert(missing.clone()) {
                created_dirs.push(missing);
            }
        }
        if let Err(e) = aide_base::gofile::mkdir_all(std::path::Path::new(&dir), 0o755) {
            rollback(&written, &created_dirs);
            return Err(e.to_string());
        }
        let mode = if p.original_mode == 0 { 0o644 } else { p.original_mode };
        let tmp = gopath::join(&[&dir, &format!(".aide-edit-{}-{}.tmp", std::process::id(), now_nanos())]);
        if let Err(e) = write_mode(&tmp, &p.new_bytes, mode) {
            let _ = std::fs::remove_file(&tmp);
            rollback(&written, &created_dirs);
            return Err(e);
        }
        if p.existed {
            chmod(&tmp, mode);
        }
        if std::fs::rename(&tmp, &p.target_path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            // Written directly instead (Windows' locked files), rollback still owed.
            written.push(p);
            if let Err(e) = write_mode(&p.target_path, &p.new_bytes, mode) {
                rollback(&written, &created_dirs);
                return Err(e);
            }
            if p.existed {
                chmod(&p.target_path, mode);
            }
            continue;
        }
        written.push(p);
    }
    Ok(())
}

fn collect_missing_dirs(dir: &str) -> Vec<String> {
    let mut missing = Vec::new();
    let mut cur = gopath::clean(dir);
    loop {
        match std::fs::symlink_metadata(&cur) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => break,
        }
        missing.push(cur.clone());
        let parent = gopath::dir(&cur);
        if parent == cur {
            break;
        }
        cur = parent;
    }
    missing.reverse();
    missing
}

/// `runVerifyCommand`: the header, the output, and whether it failed.
fn run_verify_command(work_root: &str, command: &str, timeout: Duration) -> (String, String, bool) {
    let start = Instant::now();
    let mut env = sanitized_child_env();
    env.push(("PAGER".into(), "cat".into()));
    env.push(("CI".into(), "1".into()));
    let run = verify::run_verify_shell(work_root, command, &env, timeout);
    let ms = start.elapsed().as_millis();
    let mut raw = run.output.trim_end_matches(['\r', '\n']).to_string();
    if raw.is_empty() {
        raw = "(no output)".into();
    }
    if run.timed_out {
        return (format!("Verify [TIMEOUT after {ms}ms] `{command}`:"), raw, true);
    }
    if run.err.is_some() {
        return (format!("Verify [FAIL (exit {}) in {ms}ms] `{command}`:", run.exit_code), raw, true);
    }
    (format!("Verify [PASS in {ms}ms] `{command}`:"), raw, false)
}

fn format_validation_failure(errs: &[String]) -> String {
    let full = format!("Validation failed (0 files modified):\n- {}", errs.join("\n- "));
    slim_tool_output(&full, &SlimOptions { max_bytes: MAX_INLINE_BYTES, is_error: true, ..Default::default() }).text
}

fn detect_dominant_eol(raw: &str) -> &'static str {
    let b = raw.as_bytes();
    let (mut crlf, mut lf) = (0, 0);
    for i in 0..b.len() {
        if b[i] == b'\n' {
            if i > 0 && b[i - 1] == b'\r' {
                crlf += 1;
            } else {
                lf += 1;
            }
        }
    }
    if crlf > lf { "\r\n" } else { "\n" }
}

fn compute_line_starts(norm: &str) -> Vec<usize> {
    std::iter::once(0).chain(norm.bytes().enumerate().filter(|(_, c)| *c == b'\n').map(|(i, _)| i + 1)).collect()
}

fn offset_to_line(line_starts: &[usize], offset: usize) -> usize {
    // The number of line starts at or before offset.
    line_starts.partition_point(|&s| s <= offset).max(1)
}

fn line_window_offsets(norm: &str, line_starts: &[usize], start_line: usize, end_line: usize) -> (usize, usize) {
    let total = line_starts.len();
    if total == 0 {
        return (0, norm.len());
    }
    let s_line = if start_line > 0 { start_line } else { 1 };
    if start_line > 0 && s_line > total {
        return (norm.len(), norm.len());
    }
    let e_line = if end_line > 0 && end_line < total { end_line } else { total };
    let w_end = if e_line < total { line_starts[e_line] } else { norm.len() };
    (line_starts[s_line - 1], w_end)
}

fn find_substring_offsets(text: &str, target: &str, ws: usize, we: usize) -> Vec<usize> {
    if target.is_empty() || ws > we || target.len() > we - ws {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut pos = ws;
    while pos + target.len() <= we {
        let Some(i) = text[pos..we].find(target) else { break };
        out.push(pos + i);
        pos = pos + i + target.len().max(1);
    }
    out
}

fn apply_spans_preserving_eol(
    raw: &str,
    norm_len: usize,
    spans: &[MatchSpan<'_>],
    fallback_eol: &'static str,
) -> String {
    let rb = raw.as_bytes();
    let mut norm_to_raw = vec![0usize; norm_len + 1];
    let (mut ni, mut ri) = (0usize, 0usize);
    while ri < rb.len() {
        norm_to_raw[ni] = ri;
        ni += 1;
        if rb[ri] == b'\r' && ri + 1 < rb.len() && rb[ri + 1] == b'\n' {
            ri += 1;
        }
        ri += 1;
    }
    norm_to_raw[ni] = rb.len();
    let mut out = String::with_capacity(raw.len());
    let mut cursor = 0;
    for sp in spans {
        let (rs, re) = (norm_to_raw[sp.start], norm_to_raw[sp.end]);
        out.push_str(&raw[cursor..rs]);
        if detect_span_local_eol(rb, rs, re, fallback_eol) == "\r\n" {
            out.push_str(&sp.replacement.replace('\n', "\r\n"));
        } else {
            out.push_str(sp.replacement);
        }
        cursor = re;
    }
    out.push_str(&raw[cursor..]);
    out
}

fn detect_span_local_eol(raw: &[u8], rs: usize, re: usize, fallback: &'static str) -> &'static str {
    let (mut crlf, mut lf) = (0, 0);
    for i in rs..re {
        if raw[i] == b'\n' {
            if i > rs && raw[i - 1] == b'\r' {
                crlf += 1;
            } else {
                lf += 1;
            }
        }
    }
    if crlf > lf {
        return "\r\n";
    }
    if lf > crlf {
        return "\n";
    }
    let eol_at = |i: usize| if i > 0 && raw[i - 1] == b'\r' { "\r\n" } else { "\n" };
    if let Some(i) = (re..raw.len()).find(|&i| raw[i] == b'\n') {
        return eol_at(i);
    }
    if let Some(i) = (0..rs).rev().find(|&i| raw[i] == b'\n') {
        return eol_at(i);
    }
    fallback
}

fn count_text_lines(norm: &str) -> usize {
    if norm.is_empty() {
        return 0;
    }
    let s = norm.strip_suffix('\n').unwrap_or(norm);
    if s.is_empty() {
        return 1;
    }
    s.matches('\n').count() + 1
}

/// `buildClosest20LineSnippet`: up to 20 numbered lines of the region
/// most like the target (else of the lines asked for, else the file's
/// start), so the hunk can be fixed without another read.
fn build_closest_20_line_snippet(norm: &str, target: &str, start_line: usize, end_line: usize) -> String {
    if norm.is_empty() {
        return " (file is empty)".into();
    }
    let mut file_lines: Vec<&str> = norm.split('\n').collect();
    if file_lines.len() > 1 && file_lines.last() == Some(&"") {
        file_lines.pop();
    }
    let target_lines: Vec<&str> = target.split('\n').map(str::trim).filter(|t| !t.is_empty()).collect();
    let mut best: Option<usize> = None;
    let mut best_score = 0.0f64;
    if !target_lines.is_empty() {
        let target_tokens: Vec<HashSet<String>> =
            target_lines.iter().map(|tl| extract_anchor_tokens(tl).into_iter().collect()).collect();
        let trimmed: Vec<&str> = file_lines.iter().map(|l| l.trim()).collect();
        for cand in 0..trimmed.len() {
            if trimmed[cand].is_empty() {
                continue;
            }
            let mut score = 0.0f64;
            for k in 0..target_lines.len().min(8) {
                if cand + k >= trimmed.len() {
                    break;
                }
                let (fl, tl) = (trimmed[cand + k], target_lines[k]);
                if fl.is_empty() || tl.is_empty() {
                    continue;
                }
                if fl == tl {
                    score += 8.0;
                    continue;
                }
                if tl.len() >= 6 && (fl.contains(tl) || tl.contains(fl)) {
                    score += 5.0;
                    continue;
                }
                let tset = &target_tokens[k];
                if !tset.is_empty() {
                    let hits = extract_anchor_tokens(fl).iter().filter(|t| tset.contains(*t)).count();
                    if hits > 0 {
                        score += 3.0 * hits as f64 / tset.len() as f64;
                    }
                }
            }
            if score > best_score {
                best_score = score;
                best = Some(cand);
            }
        }
    }
    let n = file_lines.len();
    let (mut from, label) = match best {
        Some(b) if best_score >= 1.5 => ((b + 1).saturating_sub(3).max(1), "Closest region"),
        _ if start_line > 0 => (n.min(start_line).saturating_sub(2).max(1), "Nearby region"),
        _ if end_line > 0 => ((n.min(end_line) + 1).saturating_sub(CLOSEST_SNIPPET_LINES).max(1), "Nearby region"),
        _ => (1, "File preview"),
    };
    let to = n.min(from + CLOSEST_SNIPPET_LINES - 1);
    if to - from + 1 < CLOSEST_SNIPPET_LINES && from > 1 {
        from = (to + 1).saturating_sub(CLOSEST_SNIPPET_LINES).max(1);
    }
    let rows: Vec<String> = (from..=to)
        .map(|ln| {
            let txt = file_lines[ln - 1];
            let txt = if txt.len() > 160 { format!("{}...", slice_head(txt, 157)) } else { txt.to_string() };
            format!("    {ln}: {txt}")
        })
        .collect();
    format!("\n  {label} (lines {from}-{to}):\n{}", rows.join("\n"))
}

fn extract_anchor_tokens(s: &str) -> Vec<String> {
    let toks: Vec<String> = TOKEN_EXTRACT.find_iter(s).map(|m| m.as_str().to_string()).collect();
    if !toks.is_empty() {
        return toks;
    }
    s.split_whitespace().filter(|f| f.len() >= 2).map(String::from).collect()
}

#[cfg(test)]
mod tests;
