use super::*;

/// A tool call read from another app's records shows by its description,
/// or a natural summary of its arguments, never the arguments themselves.
#[test]
fn tool_title_as_go() {
    let long = format!(r#"{{"command":"{}"}}"#, "x".repeat(200));
    let clipped = "x".repeat(119) + "…";
    let cases: Vec<(&str, &str, &str, &str)> = vec![
        (
            "description first",
            "pwsh",
            r#"{"command":"cd repo\nSelect-String -Path release.yml -Pattern windows","description":"Extract the Windows build steps from release.yml"}"#,
            "Extract the Windows build steps from release.yml",
        ),
        (
            "an edit: its file, lines added and removed",
            "Edit",
            r#"{"file_path":"src/app.ts","old_string":"a\nb\nc","new_string":"a\nB"}"#,
            "src/app.ts · +2 −3",
        ),
        (
            "an edit that adds only",
            "edit",
            r#"{"path":"go.mod","old_string":"","new_string":"require x v1\n"}"#,
            "go.mod · +1 −0",
        ),
        ("several edits", "MultiEdit", r#"{"file_path":"main.go","edits":[{},{},{}]}"#, "main.go · 3 edits"),
        (
            "a write: its file and its lines",
            "Write",
            r#"{"file_path":"notes.md","content":"one\ntwo\nthree\n"}"#,
            "notes.md · +3",
        ),
        ("a read", "read", r#"{"file_path":"D:/work/readme.md","offset":10}"#, "D:/work/readme.md"),
        ("a command's first line", "Bash", r#"{"command":"go test ./...\necho done"}"#, "go test ./..."),
        ("a search", "Grep", r#"{"pattern":"TODO","path":"internal"}"#, "TODO · internal"),
        ("a fetch", "WebFetch", r#"{"url":"https://example.com/docs"}"#, "https://example.com/docs"),
        ("nothing to say", "mystery", r#"{"n":3}"#, ""),
        ("not JSON", "pwsh", r#"{"command":"cut sho"#, ""),
        ("clipped", "Bash", &long, &clipped),
        (
            "batch_search multiple",
            "mcp__aide__batch_search",
            r#"{"queries":["foo","bar","baz"]}"#,
            "Batch search (3 queries)",
        ),
        ("batch_search single", "aide/batch_search", r#"{"queries":[{"pattern":"TODO"}]}"#, "Batch search (1 query)"),
        (
            "quick_outline multiple",
            "mcp__aide__quick_outline",
            r#"{"paths":["a.go","b.go","c.go"]}"#,
            "Outline 3 files",
        ),
        ("quick_outline single", "quick_outline", r#"{"path":"a.go"}"#, "Outline 1 file"),
        (
            "apply_edits distinct files",
            "mcp__aide__apply_edits",
            r#"{"edits":[{"path":"a.go","old":"1","new":"2"},{"path":"a.go","old":"3","new":"4"},{"path":"b.go","old":"x","new":"y"}]}"#,
            "Apply edits (2 files)",
        ),
        (
            "apply_edits stringified",
            "aide/apply_edits",
            r#"{"edits":"[{\"path\":\"only.go\"}]"}"#,
            "Apply edits (1 file)",
        ),
    ];
    for (name, tool, args, want) in cases {
        assert_eq!(tool_title(tool, args.as_bytes()), want, "{name}");
    }
}

#[test]
fn aide_tool_names() {
    for (s, batch, aide) in [
        ("batch_search", "batch_search", "batch_search"),
        ("mcp__aide__apply_edits", "apply_edits", "apply_edits"),
        ("hermesh.quick_outline", "quick_outline", "quick_outline"),
        ("aide:message_send", "", "message_send"),
        ("mcp__other__batch_search", "", ""),
        ("batch_search extra", "", ""),
        ("", "", ""),
    ] {
        assert_eq!(batch_tool_name(s), batch, "batch_tool_name({s:?})");
        assert_eq!(aide_mcp_tool_name(s), aide, "aide_mcp_tool_name({s:?})");
    }
}
