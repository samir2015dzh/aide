package agyignore

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestParseWildcardsEscapesAndBOM(t *testing.T) {
	raw := "\ufeff" + strings.Join([]string{
		"# Comment line",
		"   ",
		`\#literal-hash.md`,
		`\!literal-bang.md`,
		`trailing-space\   `,
		`literal\*star.txt`,
		`literal\?q.txt`,
		`10-笔记/`,
		`全景图.canvas`,
		`/Home.md`,
		`_studio/shadow-play/`,
		`*.pyc`,
		`draft-?.txt`,
		`报告?.md`,
	}, "\r\n")

	r := Parse(raw)
	if r.Empty() {
		t.Fatal("expected non-empty rules")
	}

	cases := []struct {
		path  string
		isDir bool
		want  bool
	}{
		{"#literal-hash.md", false, true},
		{"!literal-bang.md", false, true},
		{"trailing-space ", false, true},
		{"trailing-space", false, false},
		{"literal*star.txt", false, true},
		{"literalXstar.txt", false, false},
		{"literal?q.txt", false, true},
		{"literalXq.txt", false, false},
		{"10-笔记", true, true},
		{"10-笔记/daily.md", false, true},
		{"10-笔记", false, false},
		{"全景图.canvas", false, true},
		{"Home.md", false, true},
		{"nested/Home.md", false, false},
		{"_studio/shadow-play", true, true},
		{"_studio/shadow-play/src/main.ts", false, true},
		{"_studio/courses/index.html", false, false},
		{"a/b/mod.pyc", false, true},
		{"draft-1.txt", false, true},
		{"draft-12.txt", false, false},
		{"报告一.md", false, true},
		{"报告一二.md", false, false},
	}

	for _, tc := range cases {
		if got := r.Ignored(tc.path, tc.isDir); got != tc.want {
			t.Errorf("Ignored(%q, isDir=%v) = %v, want %v", tc.path, tc.isDir, got, tc.want)
		}
	}
}

func TestDoubleStarNegationAndParentDirLock(t *testing.T) {
	r := Parse(strings.Join([]string{
		"**/generated/*.pb.go",
		"a/**/b",
		"logs/**",
		"!logs/keep.log",
		"build/*",
		"!build/keep.txt",
		"locked_dir/",
		"!locked_dir/unignorable.txt",
		"reopened_dir/",
		"!reopened_dir/",
		"reopened_dir/*.tmp",
	}, "\n"))

	cases := []struct {
		path  string
		isDir bool
		want  bool
	}{
		{"generated/foo.pb.go", false, true},
		{"pkg/v1/generated/foo.pb.go", false, true},
		{"pkg/v1/generated/foo.go", false, false},
		{"a/b", false, true},
		{"a/x/y/z/b", false, true},
		{"a/x/c", false, false},
		{"logs/2026/app.log", false, true},
		{"logs/keep.log", false, false},
		{"build/temp.bin", false, true},
		{"build/keep.txt", false, false},
		// Parent directory locked_dir/ is ignored and never un-ignored at dir level:
		// !locked_dir/unignorable.txt stays ignored per .gitignore parent lock.
		{"locked_dir", true, true},
		{"locked_dir/unignorable.txt", false, true},
		// reopened_dir/ was un-ignored at dir level via !reopened_dir/.
		{"reopened_dir", true, false},
		{"reopened_dir/keep.go", false, false},
		{"reopened_dir/cache.tmp", false, true},
	}

	for _, tc := range cases {
		if got := r.Ignored(tc.path, tc.isDir); got != tc.want {
			t.Errorf("Ignored(%q, isDir=%v) = %v, want %v", tc.path, tc.isDir, got, tc.want)
		}
	}
}

func TestWindowsBackslashesTraversalAndLinearTimeReDoS(t *testing.T) {
	r := Parse(DefaultTemplate + "\n" + strings.Repeat("*a", 30) + "b\n")

	if !r.Ignored(`.\node_modules\pkg\index.js`, false) {
		t.Fatal("expected Windows backslash path inside node_modules to be ignored")
	}
	if !r.Ignored(`packages\web\dist\app.min.js`, false) {
		t.Fatal("expected nested dist/min.js with backslashes to be ignored")
	}
	if r.Ignored(`..\outside\node_modules\x.js`, false) {
		t.Fatal("paths escaping workspace with .. must not match")
	}
	if r.Ignored("", false) || r.Ignored(".", true) || (*Rules)(nil).Ignored("node_modules", true) {
		t.Fatal("empty/dot/nil rules must return false")
	}

	// Adversarial ReDoS check: linear-time glob must finish in microseconds.
	start := time.Now()
	text := strings.Repeat("a", 200) + "c"
	if r.Ignored(text, false) {
		t.Fatal("adversarial non-matching string should not match")
	}
	if elapsed := time.Since(start); elapsed > 100*time.Millisecond {
		t.Fatalf("glob matching took %v, expected linear time", elapsed)
	}
}

func TestLoadFailOpenCacheAndMultiDirMerge(t *testing.T) {
	projDir := t.TempDir()
	workDir := t.TempDir()

	if HasRules(projDir) {
		t.Fatal("expected HasRules=false when file is missing")
	}

	// > 64 KiB file must fail open.
	projIgnore := filepath.Join(projDir, FileName)
	oversize := strings.Repeat("a", MaxBytes+128)
	if err := os.WriteFile(projIgnore, []byte(oversize), 0o644); err != nil {
		t.Fatal(err)
	}
	if HasRules(projDir) || !Load(projDir).Empty() {
		t.Fatal("expected >MaxBytes file to fail open")
	}
	if Load(projDir).Ignored("anything", false) {
		t.Fatal("expected >MaxBytes matcher to ignore nothing")
	}

	// Write valid project rules, then override/extend in worktree rules.
	if err := os.WriteFile(projIgnore, []byte("dist/\n*.generated.go\nshared_dir/\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	workIgnore := filepath.Join(workDir, FileName)
	if err := os.WriteFile(workIgnore, []byte("!keep.generated.go\n!shared_dir/\nlocal_only/\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	if !HasRules(projDir) || !HasRules(workDir) {
		t.Fatal("expected HasRules=true for valid ignore files")
	}

	merged := Load("", projDir, workDir, projDir)
	if !merged.Ignored("dist/bundle.js", false) {
		t.Error("expected dist/bundle.js ignored from project dir")
	}
	if !merged.Ignored("pkg/foo.generated.go", false) {
		t.Error("expected foo.generated.go ignored from project dir")
	}
	if merged.Ignored("pkg/keep.generated.go", false) {
		t.Error("expected keep.generated.go un-ignored by workDir override")
	}
	if merged.Ignored("shared_dir/file.go", false) {
		t.Error("expected shared_dir un-ignored by workDir override")
	}
	if !merged.Ignored("local_only/secret.txt", false) {
		t.Error("expected local_only ignored from workDir")
	}

	// Update workIgnore and ensure cache invalidates when size/mtime changes.
	time.Sleep(5 * time.Millisecond)
	if err := os.WriteFile(workIgnore, []byte("extra_ignored.txt\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	updated := Load(workDir)
	if updated.Ignored("local_only/secret.txt", false) {
		t.Error("stale rule survived cache update")
	}
	if !updated.Ignored("extra_ignored.txt", false) {
		t.Error("updated rule not loaded")
	}
}

func TestIgnoredNormalizesDotDot(t *testing.T) {
	r := Parse(".env\nsecrets/\n")
	if !r.Ignored("sub/../.env", false) {
		t.Error("expected sub/../.env to be ignored")
	}
	if !r.Ignored("a/b/../../secrets/key.pem", false) {
		t.Error("expected a/b/../../secrets/key.pem to be ignored")
	}
	if r.Ignored("../.env", false) {
		t.Error("escaping above workspace root should not match workspace ignore rules")
	}
}
