package machine

import (
	"context"
	"errors"
	"fmt"
	"os"
	"time"

	"github.com/samir2015dzh/aide/internal/paths"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp"
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
	"github.com/samir2015dzh/aide/internal/shellenv"
)

// dshNative is how a DSH session runs (工单 #303): by the DSH Host in DSH
// Desktop, through the Aide plugin installed there, as a session of DSH
// Desktop's own. nil: by a `dsh --profile acp` of its own, where the plugin
// was never installed, for the install itself (it restarts DSH Desktop), and
// for a one-off turn, which is no session to list.
//
// With the plugin installed there is that one way only: a second DSH would
// write sessions DSH Desktop knows nothing of. While DSH Desktop is closed,
// or its plugin is off or too old, the start fails and says so; the session
// keeps its message, and the next one starts it again.
func (n *Machine) dshNative(ctx context.Context, spec provider.StartSpec) (*acp.Native, error) {
	home, err := dshnative.Home(shellenv.Environ())
	if err != nil || spec.Ephemeral || spec.WorkDir != "" && paths.SameFolder(spec.WorkDir, dshnative.BridgeDir(home)) || !dshnative.BridgeInstalled(home) {
		return nil, nil
	}
	if err := dshReady(ctx, home); err != nil {
		if errors.Is(err, dshnative.ErrBridgeNotRunning) {
			err = &dshnative.OfflineError{Why: n.dshWhyOffline(home)} // as every page says it (工单 #307)
		}
		return nil, fmt.Errorf("DSH sessions run in DSH Desktop, and it can't take this one: %w", err)
	}
	exe, err := os.Executable()
	if err != nil {
		return nil, err
	}
	return &acp.Native{Command: []string{exe, "dsh-bridge", "acp", "--home", home}, WorkspaceTitle: n.dshWorkspaceTitle(spec.Project, spec.WorkDir)}, nil
}

// dshInDesktop: DSH's sessions run in DSH Desktop (dshNative), its plugin
// installed there: they take a message into a running turn (工单 #302).
func dshInDesktop() bool {
	home, err := dshnative.Home(shellenv.Environ())
	return err == nil && dshnative.BridgeInstalled(home)
}

// dshStarting is how long DSH Desktop may take, its plugin answering, to
// have the rest it runs sessions with: it starts them side by side.
const dshStarting = 10 * time.Second

// dshReady is nil once the plugin in DSH Desktop can run a session there;
// at once why not, when it does not answer.
func dshReady(ctx context.Context, home string) error {
	for began := time.Now(); ; {
		dctx, cancel := context.WithTimeout(ctx, dshBridgeDial)
		b, err := dshnative.DialBridge(dctx, home)
		cancel()
		if errors.Is(err, dshnative.ErrBridgeNotInstalled) { // it is: gone with DSH Desktop, closed
			return dshnative.ErrBridgeNotRunning
		}
		if err == nil {
			b.Close()
			if b.Hello.Has("native") {
				return nil
			}
			err = dshnative.ErrBridgeNoNative
			if newerVersion(dshnative.ShippedVersion(), b.Hello.Version) {
				return err // from before it could
			}
		}
		if errors.Is(err, dshnative.ErrBridgeNotRunning) || time.Since(began) > dshStarting {
			return err
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(250 * time.Millisecond):
		}
	}
}
