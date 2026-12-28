//! `presets.go`: the three-tier permission presets (工单 #89 / #111), least
//! allowed first, as Aide's gate enforces them for an agent with no sandbox
//! Aide can configure (Antigravity, and Claude Code since 工单 #180):
//! read-only takes reads and searches; workspace-write also takes edits
//! inside the session's workspace (symlinks resolved), and denies shell
//! commands and network fetches, which Aide cannot confine to the workspace
//! or keep offline; danger-full-access allows them. Any other mode is not
//! limited here.

use std::sync::Arc;

use serde_json::{Map, Value};

use crate::tooltitle::json_list;
use crate::{Decision, Gate, Mode, ToolAction, ToolKind, aide_mcp_tool_name, batch_tool_name};

pub const PRESET_READ_ONLY: &str = "read-only";
pub const PRESET_WORKSPACE_WRITE: &str = "workspace-write";
pub const PRESET_FULL_ACCESS: &str = "danger-full-access";

/// `PresetModes`: the presets as an agent offers them.
pub fn preset_modes() -> Vec<Mode> {
    [PRESET_READ_ONLY, PRESET_WORKSPACE_WRITE, PRESET_FULL_ACCESS]
        .iter()
        .map(|m| Mode { id: m.to_string(), name: m.to_string() })
        .collect()
}

/// `LivePresetGate`: preset_gate with the mode the session has now, each
/// call (工单 #170: a mode changed while it runs decides its next call).
pub fn live_preset_gate(mode: impl Fn() -> String + Send + Sync + 'static, work_dir: &str, next: Option<Gate>) -> Gate {
    let work_dir = work_dir.to_string();
    let mode = Arc::new(mode);
    Gate::new_async(move |a| {
        let g = preset_gate(&mode(), &work_dir, next.clone());
        async move { g.decide(a).await }
    })
}

fn deny(reason: impl Into<String>) -> Decision {
    Decision::deny(reason)
}

/// `PresetGate`: enforces mode (one of the presets) before next (None:
/// allow).
pub fn preset_gate(mode: &str, work_dir: &str, next: Option<Gate>) -> Gate {
    let next = next.unwrap_or_else(Gate::allow_all);
    if mode == PRESET_FULL_ACCESS {
        return next;
    }
    let clean_work = clean_workspace(work_dir);
    let mode = mode.to_string();
    Gate::new_async(move |a: ToolAction| {
        let d = preset_decide(&mode, &clean_work, &a);
        let next = next.clone();
        async move {
            match d {
                Some(d) => d,
                None => next.decide(a).await,
            }
        }
    })
}

/// `checkEdit`: a denial when an edit leaves the workspace.
fn check_edit(clean_work: &str, a: &ToolAction) -> Option<Decision> {
    if batch_tool_name(&a.name) == "apply_edits"
        && (!a.command.trim().is_empty() || !apply_edits_verify(&a.raw).is_empty())
    {
        return Some(deny(
            "workspace-write mode: apply_edits verify runs a shell command, which is not allowed; start the session in danger-full-access to allow it",
        ));
    }
    if clean_work.is_empty() {
        return Some(deny("workspace-write mode: the session has no workspace to check the edit against"));
    }
    let paths = edit_paths(a);
    if paths.is_empty() {
        return Some(deny(
            "workspace-write mode: the edit names no file, so Aide cannot check that it stays inside the workspace",
        ));
    }
    for p in paths {
        if !inside_dir(clean_work, &p) {
            return Some(deny(format!("workspace-write mode: {p} is outside the session workspace")));
        }
    }
    None
}

/// The preset's own decision; None: next decides.
fn preset_decide(mode: &str, clean_work: &str, a: &ToolAction) -> Option<Decision> {
    match mode {
        "read-only" => {
            if a.kind != ToolKind::Read && a.kind != ToolKind::Search {
                return Some(deny("read-only mode: modifying files or running commands is not allowed"));
            }
        }
        "workspace-write" => match a.kind {
            ToolKind::Shell => {
                return Some(deny(
                    "workspace-write mode: Aide cannot keep shell commands inside the workspace, so they are not allowed; start the session in danger-full-access to allow them",
                ));
            }
            ToolKind::Network => {
                return Some(deny(
                    "workspace-write mode: network access is not allowed; start the session in danger-full-access to allow it",
                ));
            }
            ToolKind::Edit => return check_edit(clean_work, a),
            ToolKind::Mcp | ToolKind::Other => match aide_mcp_tool_name(&a.name).as_str() {
                "apply_edits" => return check_edit(clean_work, a),
                "message_send" | "message_contacts" | "workspace_request" | "workspace_requests"
                | "workspace_confirm" | "batch_search" | "quick_outline" | "aide_message_send" => {
                    // Aide's own built-in tools enforce their own
                    // server-side checks.
                }
                _ => {
                    return Some(deny(
                        "workspace-write mode: external or unrecognized tool calls are not allowed; start the session in danger-full-access to allow them",
                    ));
                }
            },
            _ => {}
        },
        _ => {}
    }
    None
}

fn object(raw: &[u8]) -> Option<Map<String, Value>> {
    if raw.is_empty() {
        return None;
    }
    match serde_json::from_slice::<Value>(raw) {
        Ok(Value::Object(o)) => Some(o),
        Ok(Value::Null) => Some(Map::new()),
        _ => None,
    }
}

/// `ApplyEditsVerify`: a non-empty verify command from an apply_edits tool
/// payload, if present.
pub fn apply_edits_verify(raw: &[u8]) -> String {
    let Some(in_) = object(raw) else { return String::new() };
    match in_.get("verify") {
        Some(Value::String(v)) => v.trim().to_string(),
        Some(Value::Array(v)) => {
            v.iter().filter_map(|x| x.as_str().map(str::trim).filter(|s| !s.is_empty())).collect::<Vec<_>>().join(" ")
        }
        Some(Value::Object(v)) => {
            for k in ["command", "cmd", "script"] {
                if let Some(Value::String(s)) = v.get(k)
                    && !s.trim().is_empty()
                {
                    return s.trim().to_string();
                }
            }
            if v.is_empty() { String::new() } else { serde_json::to_string(&sorted(v)).unwrap_or_default() }
        }
        Some(Value::Bool(true)) => "verify".into(),
        _ => String::new(),
    }
}

/// A map with its keys in order, as Go's json.Marshal writes one.
fn sorted(v: &Map<String, Value>) -> Value {
    let mut keys: Vec<&String> = v.keys().collect();
    keys.sort();
    let mut m = Map::new();
    for k in keys {
        let x = match &v[k] {
            Value::Object(o) => sorted(o),
            x => x.clone(),
        };
        m.insert(k.clone(), x);
    }
    Value::Object(m)
}

/// `editPaths`: all files an edit names across its locations, diffs, and
/// the path fields of its raw input (Antigravity's, Claude's, or other
/// agents' spelling). Both a.paths and a.raw are inspected so a safe
/// location cannot mask an out-of-workspace destination or edit entry in
/// a.raw.
fn edit_paths(a: &ToolAction) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |p: &str| {
        let p = p.trim();
        if !p.is_empty() && !out.iter().any(|x| x == p) {
            out.push(p.to_string());
        }
    };
    for p in &a.paths {
        add(p);
    }
    let Some(in_) = object(&a.raw) else { return out };
    let mut base_cwd = String::new();
    for ck in ["cwd", "Cwd", "working_directory", "workingDirectory"] {
        if let Some(Value::String(s)) = in_.get(ck)
            && !s.trim().is_empty()
        {
            base_cwd = s.trim().to_string();
            add(&base_cwd);
            break;
        }
    }
    let resolve_rel = |p: &str| -> String {
        let p = p.trim();
        if p.is_empty() || base_cwd.is_empty() {
            return p.to_string();
        }
        if p.to_lowercase().starts_with("file:")
            || p.starts_with('~')
            || is_abs(p)
            || p.starts_with('/')
            || p.starts_with('\\')
            || is_windows_drive_relative(p)
        {
            return p.to_string();
        }
        format!("{base_cwd}{SEP}{p}")
    };
    for k in [
        "path",
        "file_path",
        "filePath",
        "TargetFile",
        "target_file",
        "AbsolutePath",
        "absolute_path",
        "source",
        "destination",
        "new_path",
        "file",
        "filename",
        "notebook_path",
    ] {
        if let Some(Value::String(v)) = in_.get(k) {
            add(&resolve_rel(v));
        }
    }
    for k in ["paths", "files"] {
        for item in json_list(in_.get(k)) {
            if let Value::String(s) = item {
                add(&resolve_rel(&s));
            }
        }
    }
    for item in json_list(in_.get("edits")) {
        if let Value::Object(m) = item {
            for k in [
                "path",
                "file_path",
                "filePath",
                "file",
                "TargetFile",
                "target_file",
                "source",
                "destination",
                "new_path",
            ] {
                if let Some(Value::String(s)) = m.get(k)
                    && !s.trim().is_empty()
                {
                    add(&resolve_rel(s));
                }
            }
        }
    }
    out
}

/// `CleanWorkspace`: work_dir with symlinks (and NTFS junctions) resolved,
/// as a clean absolute path; "" if it is empty or cannot be resolved.
pub fn clean_workspace(work_dir: &str) -> String {
    if work_dir.trim().is_empty() {
        return String::new();
    }
    let Some(abs) = abs(work_dir) else { return String::new() };
    match resolve_path("", &abs) {
        Some(r) => crate::resolve::canonical_existing_dir(&r),
        None => String::new(),
    }
}

pub(crate) fn is_drive_letter(b: u8) -> bool {
    b.is_ascii_alphabetic()
}

/// `ParseFileURI`: a local file: URI as an absolute OS path, or None if it
/// is invalid, not local, or not absolute on this OS.
pub fn parse_file_uri(raw: &str) -> Option<String> {
    let colon = raw.find(':')?;
    let (scheme, rest) = (&raw[..colon], &raw[colon + 1..]);
    if !scheme.eq_ignore_ascii_case("file") {
        return None;
    }
    // url.Parse: the query and fragment are not the path.
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let path_part = if let Some(auth) = rest.strip_prefix("//") {
        let (host, path) = match auth.find('/') {
            Some(i) => (&auth[..i], &auth[i..]),
            None => (auth, ""),
        };
        if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
            return None;
        }
        path
    } else {
        rest
    };
    let mut p = percent_decode(path_part)?;
    if cfg!(windows) {
        let b = p.as_bytes();
        if b.len() >= 3 && b[0] == b'/' && is_drive_letter(b[1]) && b[2] == b':' {
            p = p[1..].to_string();
        }
        p = p.replace('/', "\\");
    }
    if p.is_empty() || p.contains('\0') || !is_abs(&p) {
        return None;
    }
    Some(p)
}

/// url.PathUnescape: None for a bad escape.
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `InsideDir`: whether p (relative to dir when not absolute) stays at or
/// below dir once symlinks and junctions are resolved component by
/// component before collapsing ".." segments (as the kernel looks a path
/// up). dir must be resolved.
pub fn inside_dir(dir: &str, p: &str) -> bool {
    if dir.is_empty() {
        return false;
    }
    let mut p = p.trim().to_string();
    if p.is_empty() || p.contains('\0') || p.starts_with('~') {
        return false;
    }
    if p.to_lowercase().starts_with("file:") {
        match parse_file_uri(&p) {
            Some(parsed) => p = parsed,
            None => return false,
        }
    }
    if is_windows_drive_relative(&p) {
        return false;
    }
    if !is_abs(&p) && (p.starts_with('/') || p.starts_with('\\')) {
        return false;
    }
    let Some(resolved) = resolve_path(dir, &p) else { return false };
    if cfg!(windows) && !volume_name(dir).eq_ignore_ascii_case(volume_name(&resolved)) {
        return false;
    }
    within(dir, &resolved)
}

/// filepath.Rel(dir, p) is neither ".." nor under it: p is dir or below
/// it (both clean and absolute).
fn within(dir: &str, p: &str) -> bool {
    let (d, p) = (aide_base::paths::clean(dir), aide_base::paths::clean(p));
    let norm = |s: &str| if cfg!(windows) { s.to_lowercase() } else { s.to_string() };
    let (d, p) = (norm(&d), norm(&p));
    if d == p {
        return true;
    }
    let prefix = if d.ends_with(SEP) { d } else { format!("{d}{SEP}") };
    p.starts_with(&prefix)
}

const SEP: char = std::path::MAIN_SEPARATOR;

/// filepath.IsAbs.
pub(crate) fn is_abs(p: &str) -> bool {
    if cfg!(windows) {
        let v = volume_name(p);
        if v.is_empty() {
            return false;
        }
        if v.starts_with("\\\\") || v.starts_with("//") {
            return true;
        }
        let rest = &p[v.len()..];
        rest.starts_with(['/', '\\'])
    } else {
        p.starts_with('/')
    }
}

/// filepath.VolumeName: "C:" or a UNC "\\host\share" on Windows; "" on
/// Unix.
pub(crate) fn volume_name(p: &str) -> &str {
    if !cfg!(windows) {
        return "";
    }
    let b = p.as_bytes();
    if b.len() >= 2 && is_drive_letter(b[0]) && b[1] == b':' {
        return &p[..2];
    }
    let slash = |c: u8| c == b'\\' || c == b'/';
    if b.len() >= 5 && slash(b[0]) && slash(b[1]) && !slash(b[2]) && b[2] != b'.' {
        // \\host\share
        let mut n = 3;
        while n < b.len() && !slash(b[n]) {
            n += 1;
        }
        if n < b.len() {
            n += 1;
            let start = n;
            while n < b.len() && !slash(b[n]) {
                n += 1;
            }
            if n > start {
                return &p[..n];
            }
        }
    }
    ""
}

fn is_windows_drive_relative(p: &str) -> bool {
    if !volume_name(p).is_empty() && !is_abs(p) {
        return true;
    }
    let b = p.as_bytes();
    b.len() >= 2 && is_drive_letter(b[0]) && b[1] == b':' && (b.len() == 2 || (b[2] != b'/' && b[2] != b'\\'))
}

fn split_path_components(s: &str) -> Vec<String> {
    let s = if cfg!(windows) { s.replace('\\', "/") } else { s.to_string() };
    s.split('/').map(str::to_string).collect()
}

/// filepath.Abs.
fn abs(p: &str) -> Option<String> {
    if is_abs(p) {
        return Some(aide_base::paths::clean(p));
    }
    let wd = std::env::current_dir().ok()?;
    Some(aide_base::paths::join(&[wd.to_str()?, p]))
}

/// filepath.Dir.
fn dir_of(p: &str) -> String {
    let v = volume_name(p);
    let rest = &p[v.len()..];
    let i = rest.rfind(|c| c == '/' || (cfg!(windows) && c == '\\')).map_or(0, |i| i + 1);
    let d = aide_base::paths::clean(&rest[..i]);
    format!("{v}{d}")
}

/// `ResolvePath`/`resolvePath`: walks p component by component from base (or p's volume
/// root if absolute), resolving each link before applying later ".."
/// segments. Trailing segments that do not exist are kept lexically after
/// their resolved parent; loops or errors other than not-found fail closed
/// (None).
pub fn resolve_path(base: &str, p: &str) -> Option<String> {
    if is_windows_drive_relative(p) {
        return None;
    }
    let (mut cur, mut comps) = if is_abs(p) {
        let vol = volume_name(p);
        (format!("{vol}{SEP}"), split_path_components(&p[vol.len()..]))
    } else {
        (base.to_string(), split_path_components(p))
    };
    let mut depth = 0;
    let mut i = 0;
    while i < comps.len() {
        let c = comps[i].clone();
        i += 1;
        if c.is_empty() || c == "." {
            continue;
        }
        if c == ".." {
            cur = dir_of(&cur);
            continue;
        }
        let next = aide_base::paths::join(&[&cur, &c]);
        match std::fs::symlink_metadata(&next) {
            Ok(fi) => {
                let (target, is_link, ok) = crate::resolve::read_link(&next, &fi);
                if !ok {
                    return None;
                }
                if is_link {
                    depth += 1;
                    if depth > 40 || is_windows_drive_relative(&target) {
                        return None;
                    }
                    let t_comps = if is_abs(&target) {
                        let t_vol = volume_name(&target);
                        cur = format!("{t_vol}{SEP}");
                        split_path_components(&target[t_vol.len()..])
                    } else if target.starts_with('/') || target.starts_with('\\') {
                        // Root-relative target on Windows (e.g.
                        // \Windows\System32): rebase onto the current drive
                        // root instead of cur.
                        cur = format!("{}{SEP}", volume_name(&cur));
                        split_path_components(&target)
                    } else {
                        split_path_components(&target)
                    };
                    let mut merged = t_comps;
                    merged.extend(comps[i..].iter().cloned());
                    comps = merged;
                    i = 0;
                    continue;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        cur = next;
    }
    Some(aide_base::paths::clean(&cur))
}

#[cfg(test)]
mod tests;
