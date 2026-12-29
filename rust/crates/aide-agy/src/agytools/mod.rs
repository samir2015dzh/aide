//! `internal/agytools`: inline tool output slimming (工单 #213; ported
//! from agy-fast src/utils/output-filter.ts and src/utils/spill.ts) and
//! Antigravity's batch MCP tools (工单 #212; ported from agy-fast
//! src/tools/*); so far batch_search.
//!
//! The tools are what `RegisterMCPTools` registers: [`tools`] gives
//! their definitions as tools/list shows them, and [`call_tool`] runs one
//! on its JSON arguments as the go-sdk's typed handler would (Go's
//! `json.Unmarshal` into the tool's input, then the tool). They run
//! synchronously (a caller on an async runtime runs them on a blocking
//! thread); Go's contexts are not ported.

mod gojson;
mod gore;
mod search;
mod slim;
mod verify;

use std::sync::Arc;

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
    vec![Tool {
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
    }]
}

/// Runs tool name on its JSON arguments: its text, or the error the
/// go-sdk would make a tool error of. None: no such tool.
pub fn call_tool(env: &Env, name: &str, args: &[u8]) -> Option<Result<String, String>> {
    Some(match name {
        "batch_search" => BatchSearchInput::from_json(args).and_then(|in_| batch_search(env, in_)),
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
