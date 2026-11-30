package agytools

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"unicode/utf8"

	"github.com/modelcontextprotocol/go-sdk/mcp"
)

func TestSlimToolOutputNormalizationNoiseSpillAndErrorWindow(t *testing.T) {
	spillDir := filepath.Join(t.TempDir(), "spills")

	// 1. ANSI + \r progress bar + >= 4 passing test lines under 8800B.
	var noisy []string
	noisy = append(noisy, "\x1b[32mStep 10%\x1b[0m\r\x1b[32mStep 60%\x1b[0m\r\x1b[1;32mCompleted setup\x1b[0m")
	for i := 1; i <= 8; i++ {
		noisy = append(noisy, fmt.Sprintf("--- PASS: TestSuiteCase%02d (0.01s)", i))
	}
	for i := 1; i <= 16; i++ {
		noisy = append(noisy, fmt.Sprintf("tail line %d", i))
	}
	res := SlimToolOutput(strings.Join(noisy, "\n"), SlimOptions{SpillDir: spillDir, ToolName: "test_run"})
	if !res.Slimmed || res.RemovedNoiseLines != 8 {
		t.Fatalf("expected noise folding: slimmed=%v removed=%d text=%q", res.Slimmed, res.RemovedNoiseLines, res.Text)
	}
	if strings.Contains(res.Text, "Step 10%") || !strings.Contains(res.Text, "Completed setup") {
		t.Fatalf("expected CR overwrite and ANSI stripped, got: %q", res.Text)
	}
	if !strings.Contains(res.Text, "[folded ") {
		t.Fatalf("expected folded marker in text: %q", res.Text)
	}

	// 2. Large output with CJK multi-byte runes and a middle error anchor -> <= 8800B, valid UTF-8, error preserved, spill rotated.
	var bigLines []string
	words := []string{"alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet", "kilo"}
	for i := 0; i < 140; i++ {
		w1, w2, w3 := words[i%len(words)], words[(i*3+1)%len(words)], words[(i*7+2)%len(words)]
		bigLines = append(bigLines, fmt.Sprintf("头日志段 [%s/%s/%s]: 正在处理模块初始化配置与编译步骤 pkg/%s_%s/handler.go", w1, w2, w3, w1, w3))
	}
	bigLines = append(bigLines, "context before error")
	bigLines = append(bigLines, "panic: nil pointer dereference in coordinatorLoop at worker.go:142")
	bigLines = append(bigLines, "context after error")
	for i := 0; i < 180; i++ {
		w1, w2, w3 := words[(i*5+1)%len(words)], words[(i*2+3)%len(words)], words[(i*9+4)%len(words)]
		bigLines = append(bigLines, fmt.Sprintf("尾日志段 [%s/%s/%s]: 详细堆栈或后续清理记录 internal/%s/service_%s.go", w1, w2, w3, w2, w3))
	}
	bigRaw := strings.Join(bigLines, "\n")
	if len(bigRaw) <= MaxInlineBytes {
		t.Fatalf("expected raw > %d, got %d", MaxInlineBytes, len(bigRaw))
	}

	var lastSlim SlimResult
	for i := 0; i < 25; i++ {
		lastSlim = SlimToolOutput(bigRaw, SlimOptions{
			MaxBytes: MaxInlineBytes,
			SpillDir: spillDir,
			ToolName: "cargo test",
		})
	}
	if !lastSlim.Slimmed {
		t.Fatal("expected Slimmed=true for oversized output")
	}
	if len(lastSlim.Text) > MaxInlineBytes {
		t.Fatalf("slimmed text %d bytes exceeds MaxInlineBytes %d", len(lastSlim.Text), MaxInlineBytes)
	}
	if !utf8.ValidString(lastSlim.Text) {
		t.Fatal("slimmed text is not valid UTF-8")
	}
	if !strings.Contains(lastSlim.Text, "panic: nil pointer dereference in coordinatorLoop") {
		t.Fatalf("expected middle panic anchor preserved, got:\n%s", lastSlim.Text)
	}
	if lastSlim.SpillPath == "" || !strings.Contains(lastSlim.Text, lastSlim.SpillPath) {
		t.Fatalf("expected spill path in footer, path=%q text=%s", lastSlim.SpillPath, lastSlim.Text)
	}
	if !strings.Contains(lastSlim.Text, "[Aide slimmed output: kept ") {
		t.Fatalf("missing explicit Aide slimmed footer: %s", lastSlim.Text)
	}
	spilledBytes, err := os.ReadFile(lastSlim.SpillPath)
	if err != nil || string(spilledBytes) != bigRaw {
		t.Fatalf("spill file mismatch: err=%v len=%d want=%d", err, len(spilledBytes), len(bigRaw))
	}

	// Verify spill rotation kept at most 20 files.
	entries, err := os.ReadDir(spillDir)
	if err != nil {
		t.Fatal(err)
	}
	if len(entries) > 20 {
		t.Fatalf("expected spill rotation <= 20 files, got %d", len(entries))
	}

	// Verify SpillDir == "" omits path clause cleanly while staying <= MaxInlineBytes.
	noSpill := SlimToolOutput(bigRaw, SlimOptions{MaxBytes: MaxInlineBytes})
	if len(noSpill.Text) > MaxInlineBytes || strings.Contains(noSpill.Text, "Full output saved at:") {
		t.Fatalf("unexpected noSpill footer: len=%d text=%s", len(noSpill.Text), noSpill.Text)
	}
	if !strings.Contains(noSpill.Text, "[Aide slimmed output: kept ") {
		t.Fatalf("missing slimmed footer when SpillDir empty: %s", noSpill.Text)
	}
}

func TestBatchSearchEnginesIgnoreAndGitSafety(t *testing.T) {
	workDir := t.TempDir()
	projDir := t.TempDir()
	spillDir := filepath.Join(t.TempDir(), "spills")

	writeFile := func(rel, body string) {
		t.Helper()
		full := filepath.Join(workDir, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}

	writeFile("src/auth/session_manager.go", "package auth\n// ANCHOR_TOKEN alpha\nfunc ValidateToken() bool { return true }\n")
	writeFile("src/ui/session_view.tsx", "export function SessionView() { return <div>ANCHOR_TOKEN beta</div>; }\n")
	writeFile("node_modules/pkg/index.js", "ANCHOR_TOKEN noisy_dep\n")
	writeFile("secret_notes/plan.md", "ANCHOR_TOKEN secret_ignored\n")
	writeFile("assets/logo.bin", "ANCHOR_TOKEN\x00\x01\x02binary")
	if err := os.WriteFile(filepath.Join(projDir, ".antigravityignore"), []byte("secret_notes/\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	// Initialize a tiny git repo in workDir for read-only git query tests.
	runGit := func(args ...string) {
		t.Helper()
		cmd := exec.Command("git", args...)
		cmd.Dir = workDir
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v (%s)", args, err, out)
		}
	}
	runGit("init")
	runGit("config", "user.email", "test@example.com")
	runGit("config", "user.name", "Test")
	runGit("add", "src/auth/session_manager.go")
	runGit("commit", "-m", "initial commit")

	var explicitTraces []string
	env := Env{
		WorkDir:    workDir,
		ProjectDir: projDir,
		SpillDir:   spillDir,
		OnExplicitIgnore: func(relPath, tool string) {
			explicitTraces = append(explicitTraces, tool+":"+relPath)
		},
	}

	out, err := BatchSearch(context.Background(), env, BatchSearchInput{
		Queries: []SearchQuery{
			{Type: "text", Pattern: "anchor_token"},
			{Type: "regex", Pattern: `func\s+Validate\w+`, Glob: "*.go"},
			{Type: "glob", Pattern: "**/*.{go,tsx}"},
			{Type: "fuzzy", Pattern: "session_manager.go"},
			{Type: "git", Pattern: "log -n 1 --oneline"},
		},
	})
	if err != nil {
		t.Fatalf("BatchSearch failed: %v", err)
	}
	if len(out) > MaxInlineBytes {
		t.Fatalf("BatchSearch exceeded MaxInlineBytes: %d", len(out))
	}
	for _, want := range []string{
		"src/auth/session_manager.go",
		"src/ui/session_view.tsx",
		"ValidateToken",
		"initial commit",
	} {
		if !strings.Contains(out, want) {
			t.Errorf("expected BatchSearch output to contain %q, got:\n%s", want, out)
		}
	}
	for _, forbidden := range []string{"noisy_dep", "secret_ignored", "logo.bin"} {
		if strings.Contains(out, forbidden) {
			t.Errorf("BatchSearch leaked ignored/binary content %q:\n%s", forbidden, out)
		}
	}
	if len(explicitTraces) != 0 {
		t.Fatalf("expected 0 explicit ignore callbacks on workspace scan, got %v", explicitTraces)
	}

	// Explicit query.Path targeting an .antigravityignore path must succeed with trace + callback.
	expOut, err := BatchSearch(context.Background(), env, BatchSearchInput{
		Queries: []SearchQuery{
			{Type: "text", Pattern: "secret_ignored", Path: "secret_notes/plan.md"},
		},
	})
	if err != nil {
		t.Fatalf("explicit ignored BatchSearch failed: %v", err)
	}
	if !strings.Contains(expOut, "[.antigravityignore explicit access: secret_notes/plan.md]") || !strings.Contains(expOut, "secret_ignored") {
		t.Fatalf("expected explicit access trace and match, got:\n%s", expOut)
	}
	if len(explicitTraces) != 1 || explicitTraces[0] != "batch_search:secret_notes/plan.md" {
		t.Fatalf("unexpected explicitTraces: %v", explicitTraces)
	}

	// Workspace escape & dangerous git flags/metachars must be rejected.
	badQueries := []SearchQuery{
		{Type: "text", Pattern: "x", Path: "../outside"},
		{Type: "git", Pattern: "checkout -b pwn"},
		{Type: "git", Pattern: "branch new-branch"},
		{Type: "git", Pattern: "tag v1.0.0"},
		{Type: "git", Pattern: "remote add evil https://example.com/repo.git"},
		{Type: "git", Pattern: "-c core.pager=sh log"},
		{Type: "git", Pattern: "log --output=/tmp/leak"},
		{Type: "git", Pattern: "diff --ext-diff"},
		{Type: "git", Pattern: "status; echo pwn"},
		{Type: "git", Pattern: "log | cat"},
		{Type: "git", Pattern: "log `id`"},
	}
	for _, bq := range badQueries {
		if _, err := BatchSearch(context.Background(), env, BatchSearchInput{Queries: []SearchQuery{bq}}); err == nil {
			t.Errorf("expected error for unsafe query %+v, got nil", bq)
		}
	}
}

func TestApplyEditsAtomicValidationDriftBOMRollbackAndVerify(t *testing.T) {
	workDir := t.TempDir()
	spillDir := filepath.Join(t.TempDir(), "spills")

	// File A: UTF-8 BOM + CRLF + executable 0o755 mode.
	fileA := filepath.Join(workDir, "script.sh")
	origA := "\xef\xbb\xbf#!/bin/sh\r\necho \"old\"\r\nexit 0\r\n"
	if err := os.WriteFile(fileA, []byte(origA), 0o755); err != nil {
		t.Fatal(err)
	}

	// File B: 60-line Go file for drift recovery + closest-region snippet testing.
	var bLines []string
	bLines = append(bLines, "package sample")
	for i := 1; i <= 40; i++ {
		bLines = append(bLines, fmt.Sprintf("// spacer comment %02d", i))
	}
	bLines = append(bLines, "func ComputeTotalScore(items []int) int {")
	bLines = append(bLines, "\treturn len(items)")
	bLines = append(bLines, "}")
	fileB := filepath.Join(workDir, "score.go")
	origB := strings.Join(bLines, "\n") + "\n"
	if err := os.WriteFile(fileB, []byte(origB), 0o644); err != nil {
		t.Fatal(err)
	}

	env := Env{WorkDir: workDir, AllowVerify: false, SpillDir: spillDir}

	// 1. Atomic zero-disk-write when file #2 misses -> file #1 is NOT modified, and 20-line snippet is returned!
	_, err := ApplyEdits(context.Background(), env, ApplyEditsInput{
		Edits: []FileEdit{
			{
				Path:  "script.sh",
				Hunks: []EditHunk{{Target: "echo \"old\"", Replacement: "echo \"mutated\""}},
			},
			{
				Path:  "score.go",
				Hunks: []EditHunk{{Target: "func ComputeTotalScore(items []int) int {\n\treturn 99999\n}", Replacement: "func ComputeTotalScore() {}"}},
			},
		},
	})
	if err == nil {
		t.Fatal("expected validation failure when hunk #2 misses")
	}
	if !strings.Contains(err.Error(), "ComputeTotalScore") || !strings.Contains(err.Error(), "42:") {
		t.Fatalf("expected 20-line numbered closest-region snippet in error, got:\n%v", err)
	}
	gotA, _ := os.ReadFile(fileA)
	if string(gotA) != origA {
		t.Fatal("fileA was modified despite validation failure on fileB!")
	}

	// 2. Reject .git internal path, symlink target, UTF-16 file, overlapping hunks, and verify without AllowVerify.
	if err := os.MkdirAll(filepath.Join(workDir, ".git"), 0o755); err != nil {
		t.Fatal(err)
	}
	createStr := "bad"
	if _, err := ApplyEdits(context.Background(), env, ApplyEditsInput{
		Edits: []FileEdit{{Path: ".git/config", Create: &createStr, Overwrite: true}},
	}); err == nil {
		t.Fatal("expected .git internal path rejection")
	}

	utf16Path := filepath.Join(workDir, "utf16.txt")
	if err := os.WriteFile(utf16Path, []byte{0xff, 0xfe, 'h', 0x00, 'i', 0x00}, 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := ApplyEdits(context.Background(), env, ApplyEditsInput{
		Edits: []FileEdit{{Path: "utf16.txt", Hunks: []EditHunk{{Target: "hi", Replacement: "bye"}}}},
	}); err == nil {
		t.Fatal("expected UTF-16 file rejection")
	}

	if runtime.GOOS != "windows" {
		symPath := filepath.Join(workDir, "sym.sh")
		if err := os.Symlink(fileA, symPath); err == nil {
			if _, err := ApplyEdits(context.Background(), env, ApplyEditsInput{
				Edits: []FileEdit{{Path: "sym.sh", Hunks: []EditHunk{{Target: "old", Replacement: "new"}}}},
			}); err == nil {
				t.Fatal("expected symlink rejection")
			}
		}
	}

	// Overlapping hunks rejected with zero disk writes.
	if _, err := ApplyEdits(context.Background(), env, ApplyEditsInput{
		Edits: []FileEdit{{
			Path: "score.go",
			Hunks: []EditHunk{
				{Target: "func ComputeTotalScore(items []int) int {\n\treturn len(items)", Replacement: "A"},
				{Target: "\treturn len(items)\n}", Replacement: "B"},
			},
		}},
	}); err == nil || !strings.Contains(err.Error(), "overlap") {
		t.Fatalf("expected overlap error, got: %v", err)
	}

	// Verify gated when AllowVerify is false (0 files modified).
	if _, err := ApplyEdits(context.Background(), env, ApplyEditsInput{
		Edits:  []FileEdit{{Path: "script.sh", Hunks: []EditHunk{{Target: "old", Replacement: "new"}}}},
		Verify: "echo ok",
	}); err == nil || !strings.Contains(err.Error(), "permission") {
		t.Fatalf("expected verify permission error, got: %v", err)
	}
	gotA, _ = os.ReadFile(fileA)
	if string(gotA) != origA {
		t.Fatal("fileA modified when verify permission denied")
	}

	// 3. Mid-commit OS write error rollback test via testCommitFaultHook.
	newFileContent := "package sample\nconst Version = 1\n"
	testCommitFaultHook = func(relPath string, writeIdx int) error {
		if writeIdx == 1 {
			return errors.New("simulated disk full on second file")
		}
		return nil
	}
	_, err = ApplyEdits(context.Background(), env, ApplyEditsInput{
		Edits: []FileEdit{
			{Path: "script.sh", Hunks: []EditHunk{{Target: "echo \"old\"", Replacement: "echo \"rolled_back\""}}},
			{Path: "sub/created.go", Create: &newFileContent},
		},
	})
	testCommitFaultHook = nil
	if err == nil || !strings.Contains(err.Error(), "rolled back") {
		t.Fatalf("expected rollback error, got: %v", err)
	}
	gotA, _ = os.ReadFile(fileA)
	if string(gotA) != origA {
		t.Fatalf("rollback failed to restore fileA: got %q, want %q", string(gotA), origA)
	}
	if _, statErr := os.Stat(filepath.Join(workDir, "sub", "created.go")); !os.IsNotExist(statErr) {
		t.Fatal("rollback failed to clean up created file")
	}

	// 4. Successful JSON-encoded string edits with +-50 line drift recovery, BOM+CRLF+mode preservation, and verify!
	envVerify := Env{WorkDir: workDir, AllowVerify: true, SpillDir: spillDir}
	jsonEdits, err := json.Marshal([]FileEdit{
		{
			Path:  "script.sh",
			Hunks: []EditHunk{{Target: "echo \"old\"", Replacement: "echo \"updated\"\n# second line"}},
		},
		{
			Path: "score.go",
			// Actual target is at lines 42-44; request stale lines 10-12 (drift = 30 <= 50)!
			Hunks: []EditHunk{{
				Target:      "func ComputeTotalScore(items []int) int {\n\treturn len(items)\n}",
				Replacement: "func ComputeTotalScore(items []int) int {\n\treturn len(items) * 2\n}",
				StartLine:   10,
				EndLine:     12,
			}},
		},
		{
			Path:   "created/info.txt",
			Create: &newFileContent,
		},
	})
	if err != nil {
		t.Fatal(err)
	}

	resText, err := ApplyEdits(context.Background(), envVerify, ApplyEditsInput{
		Edits:            string(jsonEdits),
		Verify:           "echo VERIFY_SUCCESS_MARKER",
		VerifyTimeoutSec: 10,
	})
	if err != nil {
		t.Fatalf("ApplyEdits failed: %v", err)
	}
	if !strings.Contains(resText, "drift-recovered") || !strings.Contains(resText, "VERIFY_SUCCESS_MARKER") {
		t.Fatalf("unexpected ApplyEdits output:\n%s", resText)
	}

	afterA, err := os.ReadFile(fileA)
	if err != nil {
		t.Fatal(err)
	}
	wantA := "\xef\xbb\xbf#!/bin/sh\r\necho \"updated\"\r\n# second line\r\nexit 0\r\n"
	if string(afterA) != wantA {
		t.Fatalf("BOM or CRLF lost on script.sh:\ngot:  %q\nwant: %q", string(afterA), wantA)
	}
	if runtime.GOOS != "windows" {
		st, _ := os.Stat(fileA)
		if st.Mode().Perm() != 0o755 {
			t.Fatalf("file mode changed: got %o, want 0755", st.Mode().Perm())
		}
	}
}

func TestQuickOutlineMultiLanguageAndIgnore(t *testing.T) {
	workDir := t.TempDir()
	write := func(rel, body string) {
		t.Helper()
		full := filepath.Join(workDir, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}

	write(".antigravityignore", "ignored.py\n")
	write("svc.go", "package svc\ntype Server struct {\n\tport int\n}\nfunc (s *Server) Start() error {\n\treturn nil\n}\n")
	write("app.ts", "export interface Config {\n  host: string;\n}\nexport class Client {\n  async connect(): Promise<void> {\n    return;\n  }\n}\n")
	write("worker.py", "\"\"\"\ndef fake_inside_docstring():\n    pass\n\"\"\"\nclass Worker:\n    def run(self, task: str) -> bool:\n        return True\n\ndef helper() -> int:\n    return 1\n")
	write("lib.rs", "pub struct Engine<'a> {\n    name: &'a str,\n}\npub async fn execute<'a>(input: &'a str) -> usize {\n    input.len()\n}\n")
	write("Service.kt", "class OrderService {\n    suspend fun submitOrder(id: String): Boolean {\n        return true\n    }\n}\n")
	write("README.md", "# Project Title\nIntro\n```sh\n# comment inside code fence\n```\n## Architecture\nDetails\n")
	write("config.yaml", "server:\n  port: 8080\ndatabase:\n  dsn: sqlite\n")
	write("package.json", "{\n  \"name\": \"demo\",\n  \"scripts\": {\n    \"test\": \"go test\"\n  }\n}\n")
	write("build.sh", "#!/bin/sh\ndeploy_app() {\n  echo deploying\n}\n")
	write("ignored.py", "def secret_fn():\n    return 42\n")

	var explicit []string
	env := Env{
		WorkDir: workDir,
		OnExplicitIgnore: func(relPath, tool string) {
			explicit = append(explicit, tool+":"+relPath)
		},
	}

	out, err := QuickOutline(context.Background(), env, QuickOutlineInput{
		Paths: []string{"svc.go", "app.ts", "worker.py", "lib.rs", "Service.kt", "README.md", "config.yaml", "package.json", "build.sh"},
	})
	if err != nil {
		t.Fatalf("QuickOutline failed: %v", err)
	}
	if len(out) > MaxInlineBytes {
		t.Fatalf("QuickOutline exceeded MaxInlineBytes: %d", len(out))
	}
	if strings.Contains(out, "fake_inside_docstring") || strings.Contains(out, "comment inside code fence") {
		t.Fatalf("docstring or markdown code fence leaked into outline:\n%s", out)
	}
	for _, want := range []string{
		"struct Server",
		"method (s *Server) Start() error",
		"interface export interface Config",
		"class export class Client",
		"class Worker",
		"method run(self, task: str) -> bool",
		"function helper() -> int",
		"struct Engine<'a>",
		"fn execute<'a>(input: &'a str) -> usize",
		"class OrderService",
		"method submitOrder(id: String): Boolean",
		"h1 Project Title",
		"h2 Architecture",
		"key server",
		"key scripts",
		"function deploy_app()",
	} {
		if !strings.Contains(out, want) {
			t.Errorf("QuickOutline missing %q in:\n%s", want, out)
		}
	}

	// Explicit ignored file outline emits trace note + callback.
	expOut, err := QuickOutline(context.Background(), env, QuickOutlineInput{Paths: []string{"ignored.py"}})
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(expOut, "[.antigravityignore explicit access: ignored.py]") || !strings.Contains(expOut, "secret_fn") {
		t.Fatalf("expected explicit ignore trace in outline, got:\n%s", expOut)
	}
	if len(explicit) != 1 || explicit[0] != "quick_outline:ignored.py" {
		t.Fatalf("unexpected explicit callback list: %v", explicit)
	}
}

func TestRegisterMCPToolsEndToEnd(t *testing.T) {
	ctx := context.Background()
	workDir := t.TempDir()
	if err := os.WriteFile(filepath.Join(workDir, "hello.go"), []byte("package hello\nfunc Greet() string { return \"hi\" }\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	srv := mcp.NewServer(&mcp.Implementation{Name: "test-agytools", Version: "1.0.0"}, nil)
	RegisterMCPTools(srv, Env{WorkDir: workDir})

	t1, t2 := mcp.NewInMemoryTransports()
	srvSess, err := srv.Connect(ctx, t1, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer srvSess.Close()

	cli := mcp.NewClient(&mcp.Implementation{Name: "test-client", Version: "1.0.0"}, nil)
	cliSess, err := cli.Connect(ctx, t2, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer cliSess.Close()

	listed, err := cliSess.ListTools(ctx, nil)
	if err != nil {
		t.Fatal(err)
	}
	if len(listed.Tools) != 3 {
		t.Fatalf("expected 3 MCP tools, got %d", len(listed.Tools))
	}
	for _, tool := range listed.Tools {
		for _, kw := range []string{"batch_search", "quick_outline", "apply_edits"} {
			if !strings.Contains(tool.Description, kw) {
				t.Errorf("tool %s description missing %q: %s", tool.Name, kw, tool.Description)
			}
		}
	}

	// Call quick_outline via MCP.
	outRes, err := cliSess.CallTool(ctx, &mcp.CallToolParams{
		Name:      "quick_outline",
		Arguments: map[string]any{"paths": []string{"hello.go"}},
	})
	if err != nil || outRes.IsError {
		t.Fatalf("MCP quick_outline failed: err=%v res=%+v", err, outRes)
	}

	// Call apply_edits via MCP using BOTH JSON-encoded string and native array.
	editRes1, err := cliSess.CallTool(ctx, &mcp.CallToolParams{
		Name: "apply_edits",
		Arguments: map[string]any{
			"edits": `[{"path":"hello.go","hunks":[{"target":"return \"hi\"","replacement":"return \"hello\""}]}]`,
		},
	})
	if err != nil || editRes1.IsError {
		t.Fatalf("MCP apply_edits (string) failed: err=%v res=%+v", err, editRes1)
	}

	editRes2, err := cliSess.CallTool(ctx, &mcp.CallToolParams{
		Name: "apply_edits",
		Arguments: map[string]any{
			"edits": []map[string]any{
				{
					"path":  "hello.go",
					"hunks": []map[string]any{{"target": `return "hello"`, "replacement": `return "world"`}},
				},
			},
		},
	})
	if err != nil || editRes2.IsError {
		t.Fatalf("MCP apply_edits (array) failed: err=%v res=%+v", err, editRes2)
	}

	// Call batch_search via MCP to confirm updated text.
	searchRes, err := cliSess.CallTool(ctx, &mcp.CallToolParams{
		Name: "batch_search",
		Arguments: map[string]any{
			"queries": []map[string]any{{"type": "text", "pattern": "world"}},
		},
	})
	if err != nil || searchRes.IsError {
		t.Fatalf("MCP batch_search failed: err=%v res=%+v", err, searchRes)
	}
	txt := searchRes.Content[0].(*mcp.TextContent).Text
	if !strings.Contains(txt, `return "world"`) {
		t.Fatalf("expected updated content in batch_search result, got:\n%s", txt)
	}
}
