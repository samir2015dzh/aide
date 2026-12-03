//go:build unix

package machine

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/provider"
)

// An updater past its time stops with everything it started (an installer
// holding its output open), and the agent is no longer said to be updating;
// a caller that goes away leaves the update to finish, not killed half way
// (工单 #239 M-02).
func TestM02UpdateStopsWholeAndOutlivesItsCaller(t *testing.T) {
	dir := t.TempDir()
	os.WriteFile(filepath.Join(dir, "version"), []byte("1.0.0\n"), 0o600)
	os.WriteFile(filepath.Join(dir, "agent"), []byte(`#!/bin/sh
d=$(dirname "$0")
echo downloading
if [ -f "$d/slow" ]; then sleep 6 & wait; fi
sleep 1
echo 1.0.1 > "$d/version"
echo installed
`), 0o755)
	a := &updatingAgent{name: "codex", dir: dir}
	defer func(f func(context.Context, provider.Updater) (string, error)) { latestRelease = f }(latestRelease)
	latestRelease = func(context.Context, provider.Updater) (string, error) { return "1.0.1", nil }
	n, err := Open(Config{DataDir: t.TempDir(), Providers: map[string]provider.Provider{"codex": a}})
	if err != nil {
		t.Fatal(err)
	}
	defer n.Close()
	<-n.CheckAgents(true, 0)

	// Past its time, an installer child holding the output.
	os.WriteFile(filepath.Join(dir, "slow"), nil, 0o600)
	defer func(d time.Duration) { updateTimeout = d }(updateTimeout)
	updateTimeout = 500 * time.Millisecond
	at := time.Now()
	res, err := n.UpdateAgent(context.Background(), "codex")
	if err != nil || res.Succeeded || !strings.Contains(res.Message, "stopped after") || time.Since(at) > 4*time.Second {
		t.Fatalf("after %s: %+v %v", time.Since(at), res, err)
	}

	// The caller gives up half way: the update goes on to its end.
	os.Remove(filepath.Join(dir, "slow"))
	updateTimeout = time.Minute
	ctx, cancel := context.WithTimeout(context.Background(), 300*time.Millisecond)
	defer cancel()
	res, err = n.UpdateAgent(ctx, "codex")
	if err != nil || !res.Succeeded || res.Version != "1.0.1" {
		t.Fatalf("with the caller gone: %+v %v", res, err)
	}
}
