package machine

import (
	"context"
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
