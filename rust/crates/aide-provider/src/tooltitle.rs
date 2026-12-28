//! `tooltitle.go`: the line a tool call shows by.

use serde_json::{Map, Value};

type Obj = Map<String, Value>;

/// The first of keys whose value is a string with more than space, trimmed.
fn str_of(o: &Obj, keys: &[&str]) -> String {
    for k in keys {
        if let Some(Value::String(s)) = o.get(*k)
            && !s.trim().is_empty()
        {
            return s.trim().to_string();
        }
    }
    String::new()
}

/// `ToolTitle`: the line a tool call shows by, worked out from its whole
/// arguments (a session read from another app's records, where the
/// arguments are all there is): the call's own description when it gives
/// one (DSH's pwsh and Claude Code's Bash do), else a short natural
/// summary: an edit's file and the lines it adds and removes, a write's
/// file and its lines, the file or folder read, the command's first line,
/// what is searched for, the address fetched. "" when the arguments say
/// nothing of the kind; the apps then show the tool's name alone, the raw
/// arguments folded under it.
pub fn tool_title(name: &str, args: &[u8]) -> String {
    let in_ = match serde_json::from_slice::<Value>(args) {
        Ok(Value::Object(o)) => o,
        _ => return String::new(),
    };
    let s = |keys: &[&str]| str_of(&in_, keys);
    let d = s(&["description", "desc"]);
    if !d.is_empty() {
        return title_clip(&title_line(&d));
    }
    let path = s(&["file_path", "filePath", "path", "notebook_path", "file", "filename"]);
    let bt = batch_tool_name(name);
    if !bt.is_empty() {
        return title_clip(&batch_tool_title(&bt, &in_, &path));
    }
    let old_s = in_.get("old_string").and_then(Value::as_str);
    let new_s = in_.get("new_string").and_then(Value::as_str);
    if old_s.is_some() || new_s.is_some() {
        let delta = title_delta(title_lines(new_s.unwrap_or("")), title_lines(old_s.unwrap_or("")));
        return title_clip(&title_join(&path, &delta));
    }
    let n = edits(&in_);
    if n > 0 {
        return title_clip(&title_join(&path, &format!("{n} edits")));
    }
    // A search names a folder too: what it looks for comes first.
    let p = s(&["pattern", "query", "q", "glob"]);
    if !p.is_empty() {
        return title_clip(&title_join(&p, &s(&["path", "dir", "directory"])));
    }
    if let Some(Value::String(c)) = in_.get("content")
        && !path.is_empty()
    {
        return title_clip(&title_join(&path, &format!("+{}", title_lines(c))));
    }
    if !path.is_empty() {
        return title_clip(&path);
    }
    let c = s(&["command", "cmd", "script"]);
    if !c.is_empty() {
        return title_clip(&title_line(&c));
    }
    let u = s(&["url", "uri"]);
    if !u.is_empty() {
        return title_clip(&u);
    }
    let p = s(&["prompt", "task", "title"]);
    if !p.is_empty() {
        return title_clip(&title_line(&p));
    }
    String::new()
}

const AIDE_MCP_PREFIXES: &[&str] = &[
    "",
    "mcp__aide__",
    "aide/",
    "aide:",
    "aide.",
    "aide__",
    "mcp__hermesh__",
    "hermesh/",
    "hermesh:",
    "hermesh.",
    "hermesh__",
];

fn match_aide_mcp_tool(s: &str, allowed: &[&str]) -> String {
    let s = s.trim();
    if s.is_empty() || s.contains([' ', '\t', '\r', '\n']) {
        return String::new();
    }
    for target in allowed {
        for pfx in AIDE_MCP_PREFIXES {
            if s.strip_prefix(pfx) == Some(*target) {
                return target.to_string();
            }
        }
    }
    String::new()
}

/// `BatchToolName`: the canonical Aide MCP batch tool name
/// ("batch_search", "quick_outline", "apply_edits") when s names one
/// directly or with Aide's own MCP server prefix (e.g.
/// "mcp__aide__batch_search", "aide/batch_search"), or "" otherwise (工单
/// #212).
pub fn batch_tool_name(s: &str) -> String {
    match_aide_mcp_tool(s, &["batch_search", "quick_outline", "apply_edits"])
}

/// `AideMCPToolName`: the canonical Aide built-in MCP tool name when s
/// names one directly or under Aide's own MCP server prefix, or "" for any
/// third-party or unrecognized tool name.
pub fn aide_mcp_tool_name(s: &str) -> String {
    match_aide_mcp_tool(
        s,
        &[
            "message_send",
            "message_contacts",
            "workspace_request",
            "workspace_requests",
            "workspace_confirm",
            "batch_search",
            "quick_outline",
            "apply_edits",
            "aide_message_send",
        ],
    )
}

fn batch_tool_title(bt: &str, in_: &Obj, single_path: &str) -> String {
    let counted = |n: usize, one: &str, many: &str, none: &str| match n {
        0 => none.to_string(),
        1 => one.to_string(),
        n => many.replace("{n}", &n.to_string()),
    };
    match bt {
        "batch_search" => {
            let mut n = json_list_len(in_, &["queries", "patterns", "searches"]);
            if n == 0 && !str_of(in_, &["query", "pattern", "q"]).is_empty() {
                n = 1;
            }
            counted(n, "Batch search (1 query)", "Batch search ({n} queries)", "Batch search")
        }
        "quick_outline" => {
            let mut n = json_list_len(in_, &["paths", "files"]);
            if n == 0 && !single_path.is_empty() {
                n = 1;
            }
            counted(n, "Outline 1 file", "Outline {n} files", "Quick outline")
        }
        "apply_edits" => {
            let mut n = apply_edits_file_count(in_);
            if n == 0 && !single_path.is_empty() {
                n = 1;
            }
            counted(n, "Apply edits (1 file)", "Apply edits ({n} files)", "Apply edits")
        }
        _ => String::new(),
    }
}

/// `jsonList`: v as a list, or a string holding a JSON list.
pub(crate) fn json_list(v: Option<&Value>) -> Vec<Value> {
    match v {
        Some(Value::Array(a)) => a.clone(),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s.trim()) {
            Ok(Value::Array(a)) => a,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

fn json_list_len(in_: &Obj, keys: &[&str]) -> usize {
    keys.iter().map(|k| json_list(in_.get(*k)).len()).find(|&n| n > 0).unwrap_or(0)
}

fn apply_edits_file_count(in_: &Obj) -> usize {
    let arr = json_list(in_.get("edits"));
    if arr.is_empty() {
        return 0;
    }
    let mut seen = std::collections::HashSet::new();
    for item in &arr {
        let Value::Object(m) = item else { continue };
        for k in ["path", "file_path", "filePath", "file", "TargetFile", "target_file"] {
            if let Some(Value::String(p)) = m.get(k)
                && !p.trim().is_empty()
            {
                seen.insert(p.trim().to_string());
                break;
            }
        }
    }
    if seen.is_empty() { arr.len() } else { seen.len() }
}

/// `edits`: the number of edits a multi-edit call makes.
fn edits(in_: &Obj) -> usize {
    json_list(in_.get("edits")).len()
}

fn title_lines(s: &str) -> usize {
    if s.is_empty() {
        return 0;
    }
    s.strip_suffix('\n').unwrap_or(s).matches('\n').count() + 1
}

/// `titleDelta`: "+a −r" for a lines added and r removed.
fn title_delta(added: usize, removed: usize) -> String {
    format!("+{added} −{removed}")
}

fn title_line(s: &str) -> String {
    let s = crate::types::go_trim_space(s);
    crate::types::go_trim_space(s.split('\n').next().unwrap_or("")).to_string()
}

fn title_join(a: &str, b: &str) -> String {
    match (a.is_empty(), b.is_empty()) {
        (true, _) => b.to_string(),
        (_, true) => a.to_string(),
        _ => format!("{a} · {b}"),
    }
}

/// `titleClip`: a title kept to a line's worth (120 characters).
fn title_clip(s: &str) -> String {
    const MAX: usize = 120;
    if s.chars().count() <= MAX {
        return s.to_string();
    }
    s.chars().take(MAX - 1).collect::<String>() + "…"
}

#[cfg(test)]
mod tests;
