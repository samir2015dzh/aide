//go:build unix

package machine

import (
	"context"
	"io"
	"log/slog"
	"os"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/paths"
)

// The local door opened again in this process (the owner's machine
// stopped and started) while the one before is still closing keeps its
// socket: the one before no longer removes it as it closes
// (工单 #239 I-L11).
func TestIL11LocalDoorReopened(t *testing.T) {
	t.Setenv("AIDE_LOCAL", "on")
	t.Setenv("AIDE_LOCAL_DIR", t.TempDir())
	n := &Machine{machineID: "m-il11", log: slog.New(slog.NewTextHandler(io.Discard, nil))}
	path := paths.Local(n.machineID)
	listening := func() {
		t.Helper()
		for deadline := time.Now().Add(5 * time.Second); time.Now().Before(deadline); time.Sleep(10 * time.Millisecond) {
			if _, err := os.Lstat(path); err == nil {
				return
			}
		}
		t.Fatal("no socket")
	}
	ctx1, stop1 := context.WithCancel(context.Background())
	done1 := make(chan struct{})
	go func() { n.serveLocal(ctx1); close(done1) }()
	listening()
	ctx2, stop2 := context.WithCancel(context.Background())
	defer stop2()
	go n.serveLocal(ctx2)
	time.Sleep(50 * time.Millisecond)
	stop1()
	<-done1
	listening()
	time.Sleep(100 * time.Millisecond)
	if st, err := os.Lstat(path); err != nil || st.Mode()&os.ModeSocket == 0 {
		t.Fatalf("the door opened again has no socket: %v", err)
	}
}
