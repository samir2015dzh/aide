package agytools

import (
	"context"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"
)

func TestAuditReadonlyGitValidation(t *testing.T) {
	ws := t.TempDir()
	badQueries := []string{
		"diff --no-index /dev/null /etc/passwd",
		"diff /dev/null /etc/passwd",
		"diff -uO/etc/passwd",
		"blame --contents=/etc/passwd README.md",
		"blame --conten=/etc/passwd README.md",
		"blame --ignore-revs-file=/etc/passwd README.md",
		"blame -S /etc/passwd README.md",
		"blame -nS/etc/passwd README.md",
		"ls-files --exclude-fr=/etc/passwd",
		"ls-files -oX/etc/passwd",
		"log -- :(top)../../etc/passwd",
		"remote show origin",
		"remote show -n https://example.com",
		"tag --sort=refname evil-tag",
		"tag --format=%(refname) evil-tag",
	}
	for _, q := range badQueries {
		if _, err := validateReadonlyGitArgs(ws, q); err == nil {
			t.Errorf("validateReadonlyGitArgs(%q) succeeded, want error", q)
		}
	}
	goodQueries := []string{
		"remote show -n origin",
		"tag -l --sort=refname",
		"status --short",
		"log -n 5 --oneline",
		"diff HEAD~1..HEAD",
	}
	for _, q := range goodQueries {
		if _, err := validateReadonlyGitArgs(ws, q); err != nil {
			t.Errorf("validateReadonlyGitArgs(%q) failed: %v", q, err)
		}
	}
	// Subdir symlink escape relative to searchAbs (Item 1.26).
	outside := t.TempDir()
	os.WriteFile(filepath.Join(outside, "secret.txt"), []byte("top-secret\n"), 0o600)
	sub := filepath.Join(ws, "sub")
	os.MkdirAll(sub, 0o755)
	if err := os.Symlink(filepath.Join(outside, "secret.txt"), filepath.Join(sub, "link")); err == nil {
		if _, err := validateReadonlyGitArgsIn(ws, sub, "blame link"); err == nil {
			t.Fatal("validateReadonlyGitArgsIn(sub, 'blame link') succeeded, want workspace escape error")
		}
	}
}

func TestAuditApplyEditsDynamicModeAndSanitizedEnv(t *testing.T) {
	ws := t.TempDir()
	f := filepath.Join(ws, "a.txt")
	if err := os.WriteFile(f, []byte("hello\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	mode := "read-only"
	env := Env{
		WorkDir:     ws,
		AllowVerify: true, // stale snapshot must be overridden by AllowVerifyFn
		AllowWriteFn: func(context.Context) bool {
			return mode != "read-only"
		},
		AllowVerifyFn: func(context.Context) bool {
			return mode == "danger-full-access"
		},
	}

	in := ApplyEditsInput{
		Edits: []FileEdit{{
			Path:  "a.txt",
			Hunks: []EditHunk{{Target: "hello", Replacement: "world"}},
		}},
	}
	if _, err := ApplyEdits(context.Background(), env, in); err == nil {
		t.Fatal("expected read-only AllowWriteFn to reject ApplyEdits")
	}

	mode = "workspace-write"
	inVerify := in
	inVerify.Verify = "echo hi"
	if _, err := ApplyEdits(context.Background(), env, inVerify); err == nil {
		t.Fatal("expected downgraded workspace-write AllowVerifyFn to reject verify despite AllowVerify=true")
	}

	// Verify subprocess must not receive AIDE_TOOLS_TOKEN or AIDE_TOOLS_SOCKET.
	t.Setenv("AIDE_TOOLS_TOKEN", "secret-token-value")
	t.Setenv("AIDE_TOOLS_SOCKET", "/tmp/secret.sock")
	mode = "danger-full-access"
	verifyCmd := `printf "tok=%s sock=%s" "$AIDE_TOOLS_TOKEN" "$AIDE_TOOLS_SOCKET"`
	if runtime.GOOS == "windows" {
		verifyCmd = `if defined AIDE_TOOLS_TOKEN (exit /b 1) else (if defined AIDE_TOOLS_SOCKET (exit /b 1) else (echo tok= sock=))`
	}
	inEnv := ApplyEditsInput{
		Edits: []FileEdit{{
			Path:  "a.txt",
			Hunks: []EditHunk{{Target: "hello", Replacement: "world"}},
		}},
		Verify: verifyCmd,
	}
	out, err := ApplyEdits(context.Background(), env, inEnv)
	if err != nil {
		t.Fatalf("ApplyEdits in danger-full-access failed: %v", err)
	}
	if strings.Contains(out, "secret-token-value") || strings.Contains(out, "/tmp/secret.sock") {
		t.Fatalf("verify child leaked AIDE_TOOLS_* env vars: %s", out)
	}
	if !strings.Contains(out, "Verify [PASS") || !strings.Contains(out, "\ntok= sock=") {
		t.Fatalf("unexpected verify output: %s", out)
	}
}

// A verify command's output is kept in memory up to its first and last
// MiB, not whole: one that prints for its 300 s grew without bound in the
// message-mcp process (工单 #239 I-L10).
func TestIL10VerifyOutputBounded(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("sh")
	}
	header, out, failed := runVerifyCommand(context.Background(), t.TempDir(), `echo BEGIN; head -c 50000000 /dev/zero | tr '\0' x; echo; echo END`, time.Minute)
	if failed {
		t.Fatalf("%s %.200s", header, out)
	}
	if len(out) > 4<<20 || !strings.HasPrefix(out, "BEGIN") || !strings.HasSuffix(out, "END") || !strings.Contains(out, "omitted") {
		t.Errorf("kept %d bytes: %.40q … %.40q", len(out), out, out[max(0, len(out)-40):])
	}
}
