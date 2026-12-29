//! `internal/agytools`: inline tool output slimming (工单 #213; ported
//! from agy-fast src/utils/output-filter.ts and src/utils/spill.ts) and
//! Antigravity's three batch MCP tools, batch_search, apply_edits and
//! quick_outline (工单 #212; ported from agy-fast src/tools/* and agy-dart
//! context/lib/code-outline.js).
//!
//! The tools are what `RegisterMCPTools` registers: [`tools`] gives
//! their definitions as tools/list shows them, and [`call_tool`] runs one
//! on its JSON arguments as the go-sdk's typed handler would (Go's
//! `json.Unmarshal` into the tool's input, then the tool). They run
//! synchronously (a caller on an async runtime runs them on a blocking
//! thread); Go's contexts are not ported: a verify command ends at its
//! timeout.

mod edits;
pub(crate) mod gojson;
mod gore;
mod outline;
mod search;
mod slim;
mod verify;

use std::sync::Arc;

pub use edits::{ApplyEditsInput, EditHunk, Edits, FileEdit, apply_edits};
pub use outline::{QuickOutlineInput, quick_outline};
pub use search::{BatchSearchInput, SearchQuery, batch_search};
pub use slim::{MAX_INLINE_BYTES, MAX_SPILL_BYTES, SlimOptions, SlimResult, slim_tool_output};

/// A permission asked at the time of the call (Go's `func(ctx) bool`).
pub type Gate = Arc<dyn Fn() -> bool + Send + Sync>;

/// Told of each path the rules ignore that a tool was asked for by name:
/// (its slashed path in the workspace, the tool's name).
pub type OnExplicitIgnore = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// `Env`: workspace roots, permission gates, spill storage, and the trace
/// of explicit `.antigravityignore` access.
#[derive(Clone, Default)]
pub struct Env {
    pub work_dir: String,
    pub project_dir: String,
    pub allow_verify: bool,
    /// When set, decides apply_edits' verify in allow_verify's place.
    pub allow_verify_fn: Option<Gate>,
    /// When set and false, apply_edits writes nothing.
    pub allow_write_fn: Option<Gate>,
    pub spill_dir: String,
    /// Told (path, tool) when a tool was asked for an ignored path by name.
    pub on_explicit_ignore: Option<OnExplicitIgnore>,
}

impl Env {
    fn explicit_ignore(&self, rel: &str, tool: &str) {
        if let Some(f) = &self.on_explicit_ignore {
            f(rel, tool);
        }
    }
}

/// A tool as tools/list shows it.
#[derive(Clone, Debug)]
pub struct Tool {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub input_schema: serde_json::Value,
}

/// The tools `RegisterMCPTools` registers, in its order.
pub fn tools() -> Vec<Tool> {
    use serde_json::json;
    let str_desc = |d: &str| json!({"type": "string", "description": d});
    vec![
        Tool {
            name: "batch_search",
            title: "Batch workspace search",
            description: concat!(
                "Prefer batch_search to batch independent searches in one call instead of issuing sequential single-query searches (combine quick_outline to inspect symbol outlines before reading whole files, and apply_edits to apply multi-file edits atomically). ",
                "Executes 1..20 concurrent text, regex, glob, fuzzy path, or strict read-only git queries inside the workspace with water-filled inline output <= 8800 bytes."
            ),
            input_schema: json!({
                "type": "object",
                "required": ["queries"],
                "properties": {
                    "queries": {
                        "type": "array",
                        "description": "1 to 20 independent search queries executed concurrently.",
                        "items": {
                            "type": "object",
                            "required": ["pattern"],
                            "properties": {
                                "type": {
                                    "type": "string",
                                    "enum": ["text", "regex", "glob", "fuzzy", "git"],
                                    "description": "Search engine: literal text (default), regex, file glob, fuzzy path, or read-only git.",
                                },
                                "pattern": str_desc("Search pattern, glob expression, fuzzy query, or read-only git arguments (e.g. 'status --short', 'log -n 5 --oneline')."),
                                "path": str_desc("Optional workspace-relative file or directory scope."),
                                "glob": str_desc("Optional file glob filter for text/regex queries (e.g. '*.go', '**/*.{ts,tsx}')."),
                                "case_sensitive": {"type": "boolean", "description": "Case-sensitive matching for text/regex queries (default false)."},
                                "context_lines": {"type": "integer", "description": "Surrounding context lines for content mode (0..10, default 1)."},
                                "max_results": {"type": "integer", "description": "Maximum matches returned for this query (1..200, default 30)."},
                                "output_mode": {
                                    "type": "string",
                                    "enum": ["content", "files_with_matches", "count"],
                                    "description": "Result format: content (numbered lines), files_with_matches, or count.",
                                },
                            },
                        },
                    },
                },
            }),
        },
        Tool {
            name: "apply_edits",
            title: "Atomic multi-file edits",
            description: concat!(
                "Prefer apply_edits to apply multi-file edits atomically in one call (pair with batch_search to batch independent searches in one call and quick_outline to inspect symbol outlines before reading whole files). ",
                "Validates all files and hunks 100% in memory first (if any hunk conflicts or misses, zero files are written to disk and a 20-line numbered closest-region snippet is returned), commits atomically with rollback, and optionally runs verify."
            ),
            input_schema: json!({
                "type": "object",
                "required": ["edits"],
                "properties": {
                    "edits": {
                        "description": "Array (or JSON-encoded array string) of file edits: [{\"path\": \"...\", \"hunks\": [{\"target\": \"...\", \"replacement\": \"...\", \"start_line\": 1, \"end_line\": 10, \"replace_all\": false}], \"create\": \"...\", \"overwrite\": false}]. Specify non-empty hunks XOR create.",
                    },
                    "dry_run": {"type": "boolean", "description": "Validate all edits in memory without writing any files to disk."},
                    "verify": str_desc("Optional verification shell command run in WorkDir after edits commit (requires shell/full-access permission)."),
                    "verify_timeout_sec": {"type": "integer", "description": "Timeout in seconds for verify command (default 60)."},
                },
            }),
        },
        Tool {
            name: "quick_outline",
            title: "Symbol outlines with line ranges",
            description: concat!(
                "Prefer quick_outline to inspect symbol outlines before reading whole files (pair with batch_search to batch independent searches in one call and apply_edits to apply multi-file edits atomically). ",
                "Extracts 1-based [startLine-endLine] symbol outlines for 1..40 files (Go, TS/JS/TSX/JSX, Python, Rust, Kotlin/Java/C/C++/C#/Swift/Dart, Markdown, YAML/JSON, Shell) within an 8800-byte water-filled budget."
            ),
            input_schema: json!({
                "type": "object",
                "required": ["paths"],
                "properties": {
                    "paths": {
                        "type": "array",
                        "description": "1 to 40 workspace-relative file paths to outline.",
                        "items": {"type": "string"},
                    },
                },
            }),
        },
    ]
}

/// Runs tool name on its JSON arguments: its text, or the error the
/// go-sdk would make a tool error of. None: no such tool.
pub fn call_tool(env: &Env, name: &str, args: &[u8]) -> Option<Result<String, String>> {
    Some(match name {
        "batch_search" => BatchSearchInput::from_json(args).and_then(|in_| batch_search(env, in_)),
        "apply_edits" => ApplyEditsInput::from_json(args).and_then(|in_| apply_edits(env, in_)),
        "quick_outline" => QuickOutlineInput::from_json(args).and_then(|in_| quick_outline(env, in_)),
        _ => return None,
    })
}

#[cfg(test)]
pub(crate) mod testutil {
    use std::path::Path;

    /// Writes body at rel under dir, making the directories it needs.
    pub(crate) fn write(dir: &Path, rel: &str, body: impl AsRef<[u8]>) {
        let full = dir.join(rel);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, body).unwrap();
    }

    pub(crate) fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    pub(crate) fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use testutil::{s, write};

    /// TestRegisterMCPToolsEndToEnd, without the MCP server (M3.6's).
    #[test]
    fn tools_end_to_end() {
        let work = tempfile::tempdir().unwrap();
        write(work.path(), "hello.go", "package hello\nfunc Greet() string { return \"hi\" }\n");
        let env = Env { work_dir: s(work.path()), ..Default::default() };
        let listed = tools();
        assert_eq!(listed.iter().map(|t| t.name).collect::<Vec<_>>(), ["batch_search", "apply_edits", "quick_outline"]);
        for t in &listed {
            for kw in ["batch_search", "quick_outline", "apply_edits"] {
                assert!(t.description.contains(kw), "{} lacks {kw}", t.name);
            }
        }
        let out = call_tool(&env, "quick_outline", br#"{"paths":["hello.go"]}"#).unwrap().unwrap();
        assert_eq!(out, "## Outline: hello.go (2 lines)\n  [2-2] func Greet() string { return \"hi\" }");
        let args = r#"{"edits":"[{\"path\":\"hello.go\",\"hunks\":[{\"target\":\"return \\\"hi\\\"\",\"replacement\":\"return \\\"hello\\\"\"}]}]"}"#;
        call_tool(&env, "apply_edits", args.as_bytes()).unwrap().unwrap();
        let args = r#"{"edits":[{"path":"hello.go","hunks":[{"target":"return \"hello\"","replacement":"return \"world\""}]}]}"#;
        call_tool(&env, "apply_edits", args.as_bytes()).unwrap().unwrap();
        let out =
            call_tool(&env, "batch_search", br#"{"queries":[{"type":"text","pattern":"world"}]}"#).unwrap().unwrap();
        assert!(out.contains("return \"world\""), "{out}");
        assert!(call_tool(&env, "nope", b"{}").is_none());
        assert_eq!(call_tool(&env, "batch_search", b"{").unwrap().unwrap_err(), "unexpected end of JSON input");
    }
}
