package machine

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"unicode/utf8"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// A page of a long diff never ends inside a character: it is sent as a proto
// string, and the next page starts where it ends (工单 #188).
func TestDiffPageEndsBetweenCharacters(t *testing.T) {
	d := strings.Repeat("改动", 10) // three bytes each
	for max := 1; max < len(d); max++ {
		page := diffPage(d, max)
		if !utf8.ValidString(page) || len(page) > max || max-len(page) > 2 || !strings.HasPrefix(d, page) {
			t.Fatalf("max %d: page %q", max, page)
		}
	}
	if got := diffPage("abc", 2); got != "ab" {
		t.Fatalf("ASCII is cut where asked: %q", got)
	}
}

// Asked from an offset, the diff goes on from there: the pages a viewer loads
// one after another are the whole diff.
func TestDiffFromAnOffset(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	id := h.start("write notes.txt 第一行\\n第二行\nsay done")
	h.wait(id, idle)
	whole, err := h.s.Diff(context.Background(), h.p, &sessionv1.GetDiffRequest{SessionId: id})
	if err != nil || !strings.Contains(whole.GetDiff(), "+第二行") || whole.Truncated {
		t.Fatalf("whole diff: %v %v", whole, err)
	}
	rest, err := h.s.Diff(context.Background(), h.p, &sessionv1.GetDiffRequest{SessionId: id, Offset: 10})
	if err != nil || rest.GetDiff() != whole.GetDiff()[10:] {
		t.Fatalf("from offset 10: %q %v", rest.GetDiff(), err)
	}
}

// A diff far bigger than a page (16 MiB) is read a page at a time: the
// pages are the whole diff, and reading one holds a few pages, not the diff (工单
// #297 #3).
func TestBigDiffReadAPageAtATime(t *testing.T) {
	dir := t.TempDir()
	gitIn(t, dir, "init", "-q")
	gitIn(t, dir, "commit", "-q", "--allow-empty", "-m", "base")
	from := gitIn(t, dir, "rev-parse", "HEAD")
	line := strings.Repeat("改动 diff ", 20) + "\n"
	if err := os.WriteFile(filepath.Join(dir, "big.txt"), []byte(strings.Repeat(line, (16<<20)/len(line))), 0o644); err != nil {
		t.Fatal(err)
	}
	gitIn(t, dir, "add", "big.txt")
	gitIn(t, dir, "commit", "-q", "-m", "big")
	to := gitIn(t, dir, "rev-parse", "HEAD")
	cmd := exec.Command("git", "diff", "--binary", from, to)
	cmd.Dir = dir
	whole, err := cmd.Output()
	if err != nil {
		t.Fatal(err)
	}
	const page = 256 << 10
	gitBin() // found once, not counted in a page
	var got strings.Builder
	var off uint64
	for {
		var before, after runtime.MemStats
		runtime.ReadMemStats(&before)
		d, more, err := gitPage(context.Background(), dir, off, page, "diff", "--binary", from, to)
		runtime.ReadMemStats(&after)
		if err != nil {
			t.Fatal(err)
		}
		if alloc := after.TotalAlloc - before.TotalAlloc; alloc > uint64(len(whole)/4) {
			t.Fatalf("a page of %d bytes took %d bytes", page, alloc)
		}
		if len(d) > page || !utf8.ValidString(d) {
			t.Fatalf("a page of %d bytes", len(d))
		}
		got.WriteString(d)
		off += uint64(len(d))
		if !more {
			break
		}
	}
	if got.String() != string(whole) {
		t.Fatalf("the pages are %d bytes, the diff %d", got.Len(), len(whole))
	}
	if d, more, err := gitPage(context.Background(), dir, uint64(len(whole))+5, page, "diff", "--binary", from, to); d != "" || more || err != nil {
		t.Fatalf("past the end: %q %v %v", d, more, err)
	}
}
