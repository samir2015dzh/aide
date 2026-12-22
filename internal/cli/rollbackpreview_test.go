package cli

import (
	"strings"
	"testing"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// What a rollback does to the files is said before it is asked for (工单
// #310), each name quoted, so that an odd one shows as it is.
func TestRollbackPreviewShown(t *testing.T) {
	var b strings.Builder
	printRollbackPreview(&b, &sessionv1.RollbackPreview{
		Changed: []*sessionv1.RollbackFile{{Path: "a.txt", Uncommitted: true}, {Path: "b.txt"}}, ChangedCount: 5,
		NewFiles: []*sessionv1.RollbackFile{{Path: "new\nline", Uncommitted: true}, {Path: "c", Uncommitted: true, InTheWay: true}}, NewCount: 2,
	})
	want := `Tracked files put back (5):
  "a.txt"  changes never committed are lost
  "b.txt"
  and 3 more
New files kept (no snapshot holds them) (2):
  "new\nline"
  "c"  in the way: move it out of the worktree first
`
	if b.String() != want {
		t.Fatalf("got:\n%s", b.String())
	}
}
