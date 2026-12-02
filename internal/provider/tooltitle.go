package provider

import (
	"encoding/json"
	"fmt"
	"strings"
	"unicode/utf8"
)

// ToolTitle is the line a tool call shows by, worked out from its whole
// arguments (a session read from another app's records, where the arguments
// are all there is): the call's own description when it gives one (DSH's
// pwsh and Claude Code's Bash do), else a short natural summary: an edit's
// file and the lines it adds and removes, a write's file and its lines, the
// file or folder read, the command's first line, what is searched for, the
// address fetched. "" when the arguments say nothing of the kind; the apps
// then show the tool's name alone, the raw arguments folded under it.
func ToolTitle(name string, args []byte) string {
	var in map[string]any
	if json.Unmarshal(args, &in) != nil {
		return ""
	}
	str := func(keys ...string) string {
		for _, k := range keys {
			if s, ok := in[k].(string); ok && strings.TrimSpace(s) != "" {
				return strings.TrimSpace(s)
			}
		}
		return ""
	}
	if d := str("description", "desc"); d != "" {
		return titleClip(titleLine(d))
	}
	path := str("file_path", "filePath", "path", "notebook_path", "file", "filename")
	if bt := BatchToolName(name); bt != "" {
		return titleClip(batchToolTitle(bt, in, path, str))
	}
	oldS, hasOld := in["old_string"].(string)
	newS, hasNew := in["new_string"].(string)
	switch {
	case hasOld || hasNew:
		return titleClip(titleJoin(path, titleDelta(titleLines(newS), titleLines(oldS))))
	case edits(in) > 0:
		return titleClip(titleJoin(path, fmt.Sprintf("%d edits", edits(in))))
	}
	// A search names a folder too: what it looks for comes first.
	if p := str("pattern", "query", "q", "glob"); p != "" {
		return titleClip(titleJoin(p, str("path", "dir", "directory")))
	}
	if c, ok := in["content"].(string); ok && path != "" {
		return titleClip(titleJoin(path, fmt.Sprintf("+%d", titleLines(c))))
	}
	if path != "" {
		return titleClip(path)
	}
	if c := str("command", "cmd", "script"); c != "" {
		return titleClip(titleLine(c))
	}
	if u := str("url", "uri"); u != "" {
		return titleClip(u)
	}
	if p := str("prompt", "task", "title"); p != "" {
		return titleClip(titleLine(p))
	}
	return ""
}

var aideMCPPrefixes = []string{
	"",
	"mcp__aide__", "aide/", "aide:", "aide.", "aide__",
	"mcp__hermesh__", "hermesh/", "hermesh:", "hermesh.", "hermesh__",
}

func matchAideMCPTool(s string, allowed []string) string {
	s = strings.TrimSpace(s)
	if s == "" || strings.ContainsAny(s, " \t\r\n") {
		return ""
	}
	for _, target := range allowed {
		for _, pfx := range aideMCPPrefixes {
			if s == pfx+target {
				return target
			}
		}
	}
	return ""
}

// BatchToolName returns the canonical Aide MCP batch tool name
// ("batch_search", "quick_outline", "apply_edits") when s names one directly
// or with Aide's own MCP server prefix (e.g. "mcp__aide__batch_search",
// "aide/batch_search"), or "" otherwise (工单 #212).
func BatchToolName(s string) string {
	return matchAideMCPTool(s, []string{"batch_search", "quick_outline", "apply_edits"})
}

// AideMCPToolName returns the canonical Aide built-in MCP tool name when s
// names one directly or under Aide's own MCP server prefix, or "" for any
// third-party or unrecognized tool name.
func AideMCPToolName(s string) string {
	return matchAideMCPTool(s, []string{
		"message_send",
		"message_contacts",
		"workspace_request",
		"workspace_requests",
		"workspace_confirm",
		"batch_search",
		"quick_outline",
		"apply_edits",
		"aide_message_send",
	})
}

func batchToolTitle(bt string, in map[string]any, singlePath string, str func(...string) string) string {
	switch bt {
	case "batch_search":
		n := jsonListLen(in, "queries", "patterns", "searches")
		if n == 0 && str("query", "pattern", "q") != "" {
			n = 1
		}
		switch {
		case n == 1:
			return "Batch search (1 query)"
		case n > 1:
			return fmt.Sprintf("Batch search (%d queries)", n)
		default:
			return "Batch search"
		}
	case "quick_outline":
		n := jsonListLen(in, "paths", "files")
		if n == 0 && singlePath != "" {
			n = 1
		}
		switch {
		case n == 1:
			return "Outline 1 file"
		case n > 1:
			return fmt.Sprintf("Outline %d files", n)
		default:
			return "Quick outline"
		}
	case "apply_edits":
		n := applyEditsFileCount(in)
		if n == 0 && singlePath != "" {
			n = 1
		}
		switch {
		case n == 1:
			return "Apply edits (1 file)"
		case n > 1:
			return fmt.Sprintf("Apply edits (%d files)", n)
		default:
			return "Apply edits"
		}
	}
	return ""
}

func jsonList(v any) []any {
	switch x := v.(type) {
	case []any:
		return x
	case string:
		var arr []any
		if json.Unmarshal([]byte(strings.TrimSpace(x)), &arr) == nil {
			return arr
		}
	}
	return nil
}

func jsonListLen(in map[string]any, keys ...string) int {
	for _, k := range keys {
		if arr := jsonList(in[k]); len(arr) > 0 {
			return len(arr)
		}
	}
	return 0
}

func applyEditsFileCount(in map[string]any) int {
	arr := jsonList(in["edits"])
	if len(arr) == 0 {
		return 0
	}
	seen := map[string]bool{}
	for _, item := range arr {
		m, ok := item.(map[string]any)
		if !ok {
			continue
		}
		for _, k := range []string{"path", "file_path", "filePath", "file", "TargetFile", "target_file"} {
			if p, ok := m[k].(string); ok && strings.TrimSpace(p) != "" {
				seen[strings.TrimSpace(p)] = true
				break
			}
		}
	}
	if len(seen) > 0 {
		return len(seen)
	}
	return len(arr)
}

// edits is the number of edits a multi-edit call makes.
func edits(in map[string]any) int {
	if e := jsonList(in["edits"]); len(e) > 0 {
		return len(e)
	}
	return 0
}

func titleLines(s string) int {
	if s == "" {
		return 0
	}
	return strings.Count(strings.TrimSuffix(s, "\n"), "\n") + 1
}

// titleDelta is "+a −r" for a lines added and r removed.
func titleDelta(added, removed int) string {
	return fmt.Sprintf("+%d −%d", added, removed)
}

func titleLine(s string) string {
	l, _, _ := strings.Cut(strings.TrimSpace(s), "\n")
	return strings.TrimSpace(l)
}

func titleJoin(a, b string) string {
	switch {
	case a == "":
		return b
	case b == "":
		return a
	}
	return a + " · " + b
}

// titleClip keeps a title to a line's worth (120 characters).
func titleClip(s string) string {
	const max = 120
	if utf8.RuneCountInString(s) <= max {
		return s
	}
	r := []rune(s)
	return string(r[:max-1]) + "…"
}
