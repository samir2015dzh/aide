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
}
