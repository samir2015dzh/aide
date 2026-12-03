package machine

import (
	"context"
	"os"
	"path/filepath"
	"sync"
	"testing"
)

// Two unarchives of one session (a double tap, two devices) both find its
// worktree missing and restore it: the second neither fails nor removes
// what the first restored, concurrently or one after the other (工单 #239
// M-03).
func TestM03RestoringTwiceKeepsTheWorktree(t *testing.T) {
	for _, how := range []string{"one after the other", "at once"} {
		t.Run(how, func(t *testing.T) {
			ctx := context.Background()
			repo := testRepo(t)
			ws := NewWorkspace(filepath.Join(t.TempDir(), "wt"))
			if _, _, err := ws.Create(ctx, repo, "HEAD", "s_twice"); err != nil {
				t.Fatal(err)
			}
			if err := ws.Remove(ctx, repo, "s_twice"); err != nil { // archived: the branch stays
				t.Fatal(err)
			}
			errs := make([]error, 2)
			if how == "at once" {
				var wg sync.WaitGroup
				for i := range errs {
					wg.Add(1)
					go func() { defer wg.Done(); errs[i] = ws.Restore(ctx, repo, "s_twice") }()
				}
				wg.Wait()
			} else {
				for i := range errs {
					errs[i] = ws.Restore(ctx, repo, "s_twice")
				}
			}
			if errs[0] != nil || errs[1] != nil {
				t.Fatalf("restores: %v", errs)
			}
			if _, err := os.Stat(filepath.Join(ws.Path("s_twice"), ".git")); err != nil {
				t.Fatalf("the worktree is gone: %v", err)
			}
			if out, err := git(ctx, ws.Path("s_twice"), "status", "--porcelain"); err != nil || out != "" {
				t.Fatalf("the worktree is not whole: %q %v", out, err)
			}
		})
	}
}
