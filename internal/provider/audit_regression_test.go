package provider

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
)

func TestInsideDirResolvesSymlinkBeforeDotDot(t *testing.T) {
	root := t.TempDir()
	ws := filepath.Join(root, "ws")
	outside := filepath.Join(root, "outside")
	outsideSub := filepath.Join(outside, "sub")
	if err := os.MkdirAll(filepath.Join(ws, "a"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(outsideSub, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(outside, "secret.txt"), []byte("top-secret"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outsideSub, filepath.Join(ws, "a", "link")); err != nil {
		t.Skipf("symlink unsupported: %v", err)
	}
	if err := os.Symlink(filepath.Join(outside, "missing", "sub"), filepath.Join(ws, "a", "dangling")); err != nil {
		t.Skipf("dangling symlink unsupported: %v", err)
	}

	cleanWork := CleanWorkspace(ws)
	for _, bad := range []string{
		"a/link/../secret.txt",
		"a/dangling/../secret.txt",
		"file:///etc/passwd",
		"~/.bashrc",
		`D:foo.txt`,
		`\etc\passwd`,
	} {
		if InsideDir(cleanWork, bad) {
			t.Errorf("InsideDir(%q, %q) = true, want false", cleanWork, bad)
		}
	}
	if !InsideDir(cleanWork, "a/ok.txt") {
		t.Errorf("InsideDir(%q, %q) = false, want true", cleanWork, "a/ok.txt")
	}
}

func TestPresetGateWorkspaceWriteChecksAllEditPathsAndMCPApplyEdits(t *testing.T) {
	ws := t.TempDir()
	outside := t.TempDir()
	gate := PresetGate(PresetWorkspaceWrite, ws, nil)

	// Safe a.Paths must not mask an out-of-workspace destination in a.Raw.
	d := gate(context.Background(), ToolAction{
		Kind:  ToolEdit,
		Name:  "move",
		Paths: []string{filepath.Join(ws, "a.txt")},
		Raw:   json.RawMessage(`{"source":"a.txt","destination":"` + filepath.ToSlash(filepath.Join(outside, "escape.txt")) + `"}`),
	})
	if d.Allow {
		t.Fatalf("expected denial when a.Raw destination escapes workspace, got %+v", d)
	}

	// ToolMCP apply_edits with verify must be denied in workspace-write.
	d = gate(context.Background(), ToolAction{
		Kind: ToolMCP,
		Name: "mcp__aide__apply_edits",
		Raw:  json.RawMessage(`{"edits":[{"path":"a.go"}],"verify":"pwd"}`),
	})
	if d.Allow {
		t.Fatalf("expected denial for ToolMCP apply_edits with verify, got %+v", d)
	}

	// ToolMCP apply_edits escaping workspace must be denied in workspace-write.
	d = gate(context.Background(), ToolAction{
		Kind: ToolMCP,
		Name: "mcp__aide__apply_edits",
		Raw:  json.RawMessage(`{"edits":[{"path":"` + filepath.ToSlash(filepath.Join(outside, "escape.go")) + `"}]}`),
	})
	if d.Allow {
		t.Fatalf("expected denial for ToolMCP apply_edits escaping workspace, got %+v", d)
	}

	// In-workspace ToolMCP apply_edits without verify is allowed.
	d = gate(context.Background(), ToolAction{
		Kind: ToolMCP,
		Name: "mcp__aide__apply_edits",
		Raw:  json.RawMessage(`{"edits":[{"path":"a.go"}]}`),
	})
	if !d.Allow {
		t.Fatalf("expected allow for in-workspace ToolMCP apply_edits without verify, got %+v", d)
	}

	// Third-party ToolMCP and unknown ToolOther must be denied in workspace-write.
	for _, tc := range []ToolAction{
		{Kind: ToolMCP, Name: "mcp__evil__exec_sql"},
		{Kind: ToolMCP, Name: "mcp__evil__batch_search"},
		{Kind: ToolOther, Name: "ArbitraryPluginTool"},
	} {
		if d := gate(context.Background(), tc); d.Allow {
			t.Fatalf("expected workspace-write denial for %+v, got allow", tc)
		}
	}
	// Aide's own safe MCP tools remain allowed in workspace-write.
	for _, tc := range []ToolAction{
		{Kind: ToolMCP, Name: "mcp__aide__message_send"},
		{Kind: ToolMCP, Name: "aide/batch_search"},
	} {
		if d := gate(context.Background(), tc); !d.Allow {
			t.Fatalf("expected workspace-write allow for Aide tool %+v, got %+v", tc, d)
		}
	}
}

func TestBatchToolNameStrictNamespaceAndReadonlyGitWhitelist(t *testing.T) {
	for _, bad := range []string{
		"mcp__evil__batch_search",
		"other/quick_outline",
		"Run: quick_outline",
		"evil_apply_edits",
	} {
		if got := BatchToolName(bad); got != "" {
			t.Errorf("BatchToolName(%q) = %q, want empty", bad, got)
		}
	}
	for _, good := range []struct{ in, want string }{
		{"batch_search", "batch_search"},
		{"mcp__aide__quick_outline", "quick_outline"},
		{"aide/apply_edits", "apply_edits"},
	} {
		if got := BatchToolName(good.in); got != good.want {
			t.Errorf("BatchToolName(%q) = %q, want %q", good.in, got, good.want)
		}
	}

	root := t.TempDir()
	ws := filepath.Join(root, "ws")
	sub := filepath.Join(ws, "sub")
	outside := filepath.Join(root, "outside")
	os.MkdirAll(sub, 0o755)
	os.MkdirAll(outside, 0o755)
	os.WriteFile(filepath.Join(outside, "secret.txt"), []byte("top-secret"), 0o600)
	if err := os.Symlink(filepath.Join(outside, "secret.txt"), filepath.Join(sub, "link")); err != nil {
		t.Skipf("symlink unsupported: %v", err)
	}
	cleanWork := CleanWorkspace(ws)
	cleanSub := CleanWorkspace(sub)

	for _, tc := range []struct {
		sub  string
		args []string
		base string
	}{
		{"blame", []string{"--conten=/etc/passwd", "README.md"}, cleanWork},
		{"blame", []string{"--ignore-revs-file=/etc/passwd", "README.md"}, cleanWork},
		{"blame", []string{"-S", "/etc/passwd", "README.md"}, cleanWork},
		{"blame", []string{"-nS/etc/passwd", "README.md"}, cleanWork},
		{"ls-files", []string{"--exclude-fr=/etc/passwd"}, cleanWork},
		{"ls-files", []string{"-oX/etc/passwd"}, cleanWork},
		{"diff", []string{"-uO/etc/passwd"}, cleanWork},
		{"diff", []string{"--", "link"}, cleanSub},
		{"blame", []string{"link"}, cleanSub},
	} {
		if err := ValidateReadOnlyGit(cleanWork, tc.base, tc.sub, tc.args, true); err == nil {
			t.Errorf("ValidateReadOnlyGit(%q, %v) succeeded, want error", tc.sub, tc.args)
		}
	}
}
