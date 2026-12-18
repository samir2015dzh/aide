package machine

import (
	"context"
	"math/rand/v2"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"connectrpc.com/connect"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

// A binary file bigger than bigBinary is in the diff as git's one line,
// not its bytes; a small one keeps them, and so does the rest of the diff.
// Read a page at a time, the pages are the whole of it (工单 #297 #3).
func TestBigBinaryDiffIsOnlyItsStat(t *testing.T) {
	dir := t.TempDir()
	gitIn(t, dir, "init", "-q")
	write := func(name string, b []byte) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(filepath.Join(dir, name)), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dir, name), b, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	noise := func(n int) []byte {
		b := make([]byte, n)
		r := rand.New(rand.NewPCG(1, uint64(n)))
		for i := range b {
			b[i] = byte(r.Uint32())
		}
		b[0] = 0 // binary to git
		return b
	}
	write("models/weights old.bin", noise(3<<20))
	write("readme.txt", []byte("one\n"))
	gitIn(t, dir, "add", "-A")
	gitIn(t, dir, "commit", "-q", "-m", "base")
	from := gitIn(t, dir, "rev-parse", "HEAD")
	write("models/weights old.bin", noise(2<<20))
	write("icon.png", noise(4<<10))
	write("readme.txt", []byte("one\ntwo\n"))
	write("data/新.bin", noise(bigBinary+1))
	gitIn(t, dir, "add", "-A")
	gitIn(t, dir, "commit", "-q", "-m", "change")
	to := gitIn(t, dir, "rev-parse", "HEAD")

	ctx := context.Background()
	cmds, err := diffCommands(ctx, dir, from, to)
	if err != nil {
		t.Fatal(err)
	}
	whole, more, err := gitPages(ctx, dir, 0, maxDiff, cmds...)
	if err != nil || more {
		t.Fatalf("diff: %v %v", more, err)
	}
	if len(whole) > 64<<10 {
		t.Fatalf("the diff of two big binaries is %d bytes", len(whole))
	}
	for _, want := range []string{
		"+two",
		"diff --git a/icon.png b/icon.png",
		"GIT binary patch",
		"Binary files a/models/weights old.bin and b/models/weights old.bin differ",
		"differ",
	} {
		if !strings.Contains(whole, want) {
			t.Fatalf("no %q in\n%s", want, whole)
		}
	}
	if strings.Count(whole, "GIT binary patch") != 1 || strings.Count(whole, "Binary files ") != 2 {
		t.Fatalf("one binary patch, two big binaries without:\n%s", whole)
	}
	if !strings.Contains(whole, "\xe6\x96\xb0.bin") && !strings.Contains(whole, `\346\226\260.bin`) {
		t.Fatalf("the big binary with a Chinese name is missing:\n%s", whole)
	}

	var got strings.Builder
	var off uint64
	for i := 0; ; i++ {
		d, more, err := gitPages(ctx, dir, off, 700, cmds...)
		if err != nil {
			t.Fatal(err)
		}
		got.WriteString(d)
		off += uint64(len(d))
		if !more {
			break
		}
		if i > 10000 {
			t.Fatal("no end")
		}
	}
	if got.String() != whole {
		t.Fatalf("the pages are %d bytes, the diff %d", got.Len(), len(whole))
	}
}

// With no big binary, the diff is git diff --binary as it was.
func TestDiffWithoutBigBinaryIsUnchanged(t *testing.T) {
	dir := t.TempDir()
	gitIn(t, dir, "init", "-q")
	gitIn(t, dir, "commit", "-q", "--allow-empty", "-m", "base")
	from := gitIn(t, dir, "rev-parse", "HEAD")
	if err := os.WriteFile(filepath.Join(dir, "a.txt"), []byte("a\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	gitIn(t, dir, "add", "-A")
	gitIn(t, dir, "commit", "-q", "-m", "a")
	to := gitIn(t, dir, "rev-parse", "HEAD")
	cmds, err := diffCommands(context.Background(), dir, from, to)
	if err != nil || len(cmds) != 1 || strings.Join(cmds[0], " ") != "diff --binary "+from+" "+to {
		t.Fatalf("%v %v", cmds, err)
	}
}

// A session the machine keeps not is keyed session_not_found, worded as
// before: the owner's devices forget what they kept of it (工单 #297 #35).
func TestGoneSessionIsKeyed(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	_, err := h.s.ListEvents(h.p, &sessionv1.ListEventsRequest{SessionId: "s_gone_1", Limit: 1})
	if reason.Of(err) != "session_not_found" || connect.CodeOf(err) != connect.CodeNotFound || !strings.Contains(err.Error(), "session s_gone_1 not found") {
		t.Fatalf("%v (%q)", err, reason.Of(err))
	}
}
