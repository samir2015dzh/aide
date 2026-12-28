//! An ACP tool call (`toolCall`) and what Aide makes of it: the normalized
//! action its gate decides on (`Classify`), and the fingerprint a decision
//! is kept by (`decisionSig`).

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use super::autoallow::{action_paths, raw_list};
use super::{first_non_empty, has_windows_drive_prefix, is_abs};
use crate::{ToolAction, ToolKind, apply_edits_verify, batch_tool_name, tool_title, truncate};

/// `toolCall`: an ACP ToolCall, or the fields of a ToolCallUpdate.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolCall {
    pub tool_call_id: String,
    pub name: String,
    pub title: String,
    pub kind: String,
    pub status: String,
    /// Its locations' paths.
    pub locations: Vec<String>,
    /// rawInput and rawOutput as the agent sent them (JSON; empty: none).
    pub raw_input: Vec<u8>,
    pub raw_output: Vec<u8>,
    pub content: Vec<ToolContent>,
}

/// One of a tool call's content entries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolContent {
    /// "content", "diff", "terminal".
    pub r#type: String,
    pub path: String,
    /// Of a "content" entry: its block's type and text.
    pub block_type: String,
    pub text: String,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct ToolCallWire {
    #[serde(deserialize_with = "super::nul")]
    tool_call_id: String,
    #[serde(deserialize_with = "super::nul")]
    name: String,
    #[serde(deserialize_with = "super::nul")]
    title: String,
    #[serde(deserialize_with = "super::nul")]
    kind: String,
    #[serde(deserialize_with = "super::nul")]
    status: String,
    locations: Option<Vec<LocationWire>>,
    raw_input: Option<Box<RawValue>>,
    raw_output: Option<Box<RawValue>>,
    pub(crate) content: Option<Box<RawValue>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LocationWire {
    #[serde(deserialize_with = "super::nul")]
    path: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ContentWire {
    #[serde(deserialize_with = "super::nul")]
    r#type: String,
    #[serde(deserialize_with = "super::nul")]
    path: String,
    content: BlockWire,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct BlockWire {
    #[serde(deserialize_with = "super::nul")]
    r#type: String,
    #[serde(deserialize_with = "super::nul")]
    text: String,
}

fn raw_bytes(r: &Option<Box<RawValue>>) -> Vec<u8> {
    r.as_ref().map(|r| r.get().as_bytes().to_vec()).unwrap_or_default()
}

/// A tool call's content entries, when raw is a list of them (an
/// agent_message_chunk's content is one block, not a list: none).
pub(crate) fn content_list(raw: Option<&RawValue>) -> Vec<ToolContent> {
    let Some(raw) = raw else { return Vec::new() };
    serde_json::from_str::<Option<Vec<ContentWire>>>(raw.get())
        .ok()
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .map(|c| ToolContent { r#type: c.r#type, path: c.path, block_type: c.content.r#type, text: c.content.text })
        .collect()
}

impl ToolCallWire {
    /// The call, with content when it is a list.
    pub(crate) fn into_call(self) -> ToolCall {
        ToolCall {
            content: content_list(self.content.as_deref()),
            raw_input: raw_bytes(&self.raw_input),
            raw_output: raw_bytes(&self.raw_output),
            tool_call_id: self.tool_call_id,
            name: self.name,
            title: self.title,
            kind: self.kind,
            status: self.status,
            locations: self.locations.unwrap_or_default().into_iter().map(|l| l.path).collect(),
        }
    }
}

/// `hasInput`: raw carries a tool input (agents announce calls with an
/// empty one).
pub(crate) fn has_input(raw: &[u8]) -> bool {
    if let Ok(m) = serde_json::from_slice::<Option<Map<String, Value>>>(raw) {
        return m.is_some_and(|m| !m.is_empty());
    }
    !raw.is_empty() && raw != b"null"
}

/// `Classify`: an ACP tool call as a normalized action.
pub fn classify(tc: &ToolCall) -> ToolAction {
    let mut a = ToolAction {
        call_id: tc.tool_call_id.clone(),
        name: if tc.kind.is_empty() { "other".into() } else { tc.kind.clone() },
        summary: tc.title.clone(),
        raw: tc.raw_input.clone(),
        ..Default::default()
    };
    a.paths.extend(tc.locations.iter().cloned());
    for c in &tc.content {
        if c.r#type == "diff" && !c.path.is_empty() && !a.paths.contains(&c.path) {
            a.paths.push(c.path.clone());
        }
    }
    let finish = |mut a: ToolAction| {
        if a.summary.is_empty() {
            a.summary = a.paths.join(", ");
        }
        a.summary = truncate(&a.summary, 500).0;
        a
    };
    // Aide's MCP batch tools only by their name, never by the title an
    // agent makes up (which could pass a tool off as a read or a search).
    let bt = batch_tool_name(&tc.name);
    if !bt.is_empty()
        && !matches!(tc.kind.as_str(), "execute" | "delete" | "move" | "fetch")
        && (tc.kind != "edit" || bt == "apply_edits")
    {
        a.name = bt.clone();
        for p in batch_tool_paths(&bt, &tc.raw_input) {
            if !a.paths.contains(&p) {
                a.paths.push(p);
            }
        }
        if a.summary.is_empty() || batch_tool_name(&a.summary) == bt {
            let t = tool_title(&bt, &tc.raw_input);
            if !t.is_empty() {
                a.summary = t;
            }
        }
        match bt.as_str() {
            "batch_search" => a.kind = ToolKind::Search,
            "quick_outline" => a.kind = ToolKind::Read,
            "apply_edits" => {
                let verify = apply_edits_verify(&tc.raw_input);
                if verify.is_empty() {
                    a.kind = ToolKind::Edit;
                } else {
                    a.kind = ToolKind::Shell;
                    a.command = verify;
                }
            }
            _ => {}
        }
        return finish(a);
    }
    a.kind = match tc.kind.as_str() {
        "read" => ToolKind::Read,
        "edit" | "delete" | "move" => ToolKind::Edit,
        "search" => ToolKind::Search,
        "execute" => {
            a.command = command(&tc.raw_input);
            if a.command.is_empty() {
                a.command = tc.title.clone();
            }
            ToolKind::Shell
        }
        "fetch" => ToolKind::Network,
        _ => ToolKind::Other,
    };
    finish(a)
}

/// `batchToolPaths`: the paths a batch tool's input names, made absolute
/// by its cwd.
fn batch_tool_paths(bt: &str, raw: &[u8]) -> Vec<String> {
    let Ok(Some(in_)) = serde_json::from_slice::<Option<Map<String, Value>>>(raw) else { return Vec::new() };
    let raw_cwd = in_.get("cwd").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let mut out: Vec<String> = Vec::new();
    let mut add = |p: &str| {
        let mut p = p.trim().to_string();
        if p.is_empty() {
            return;
        }
        if !raw_cwd.is_empty()
            && !is_abs(&p)
            && !p.starts_with('/')
            && !p.starts_with('\\')
            && !p.starts_with('~')
            && !has_windows_drive_prefix(&p)
        {
            p = format!("{raw_cwd}{}{p}", std::path::MAIN_SEPARATOR);
        }
        if !out.contains(&p) {
            out.push(p);
        }
    };
    let strs = |v: Option<&Value>| raw_list(v).into_iter().filter_map(|x| x.as_str().map(str::to_string));
    match bt {
        "apply_edits" => {
            for item in raw_list(in_.get("edits")) {
                let Value::Object(m) = item else { continue };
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
                    if let Some(s) = m.get(k).and_then(Value::as_str)
                        && !s.trim().is_empty()
                    {
                        add(s);
                    }
                }
            }
        }
        "quick_outline" => {
            for k in ["paths", "files"] {
                for s in strs(in_.get(k)) {
                    add(&s);
                }
            }
            for k in ["path", "file", "file_path", "filePath"] {
                if let Some(s) = in_.get(k).and_then(Value::as_str) {
                    add(s);
                }
            }
        }
        "batch_search" => {
            for s in strs(in_.get("paths")) {
                add(&s);
            }
            for k in ["path", "dir", "directory"] {
                if let Some(s) = in_.get(k).and_then(Value::as_str) {
                    add(s);
                }
            }
            for item in raw_list(in_.get("queries")) {
                let Value::Object(m) = item else { continue };
                for k in ["path", "dir", "directory"] {
                    if let Some(s) = m.get(k).and_then(Value::as_str)
                        && !s.trim().is_empty()
                    {
                        add(s);
                    }
                }
                for s in strs(m.get("paths")) {
                    add(&s);
                }
            }
            if out.is_empty() && !raw_cwd.is_empty() {
                out.push(raw_cwd.clone());
            }
        }
        _ => {}
    }
    out
}

/// `command`: the command line a shell call's input names.
pub(crate) fn command(raw: &[u8]) -> String {
    let Ok(Some(in_)) = serde_json::from_slice::<Option<Map<String, Value>>>(raw) else { return String::new() };
    let s = |k: &str| -> Option<String> {
        match in_.get(k) {
            Some(Value::String(v)) => Some(v.clone()),
            None | Some(Value::Null) => Some(String::new()),
            _ => None,
        }
    };
    // A field of another type fails Go's decoding of the whole input.
    let (Some(command_line), Some(shell_line)) = (s("CommandLine"), s("command_line")) else { return String::new() };
    match in_.get("command") {
        Some(Value::String(v)) if !v.is_empty() => return v.clone(),
        Some(Value::Array(parts)) if !parts.is_empty() && parts.iter().all(Value::is_string) => {
            return parts.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ");
        }
        _ => {}
    }
    first_non_empty(&[&command_line, &shell_line]).to_string()
}

/// `decisionSig`: the fingerprint of tc's fields that matter to the gate,
/// so that a decision kept from an earlier update is never reused once the
/// classified action, command, input or paths change, while a title
/// changed after approval, or a diff of a path already approved, keeps it.
pub(crate) fn decision_sig(tc: &ToolCall) -> String {
    let act = classify(tc);
    let mut paths: Vec<String> = Vec::new();
    for p in action_paths(&act) {
        let p = if cfg!(windows) && !p.to_lowercase().starts_with("file:") {
            std::path::Path::new(&p.replace('/', "\\")).to_string_lossy().to_lowercase()
        } else {
            p
        };
        if !paths.contains(&p) {
            paths.push(p);
        }
    }
    paths.sort();
    let mut b = String::new();
    for f in [&tc.kind, &tc.name, act.kind.as_str(), &act.name, &act.command] {
        b.push_str(f);
        b.push('\0');
    }
    b.push_str(String::from_utf8_lossy(&tc.raw_input).trim());
    b.push('\u{1}');
    for p in paths {
        b.push_str(&p);
        b.push('\0');
    }
    b
}
