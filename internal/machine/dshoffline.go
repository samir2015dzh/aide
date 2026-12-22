package machine

import (
	"context"
	"time"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// The bridge plugin installed and not answering (工单 #307). The machine works
// out why (dshnative.WhyOffline) and says it on DSHBridge.offline, so every
// page of every app says the same, and "restart DSH Desktop" only where a
// restart is what is missing. Before, any plugin DSH had reported installed
// waited for a restart forever: one too old to come up in its DSH was never
// said to be, and nothing offered to install the new one.

// dshOfflineLook is how often why the plugin does not answer is looked at
// again: DSH Desktop closed or opened, or the plugin silent for long now.
const dshOfflineLook = 30 * time.Second

// dshAnswered notes that the plugin answered at at.
func (n *Machine) dshAnswered(at time.Time) {
	n.mu.Lock()
	n.dshHeard = at
	n.mu.Unlock()
}

func (n *Machine) dshWhyOffline(home string) dshnative.Offline {
	n.mu.Lock()
	heard := n.dshHeard
	n.mu.Unlock()
	return dshnative.WhyOffline(dshnative.InstalledPlugin(home), heard, time.Now())
}

// noteDSHBridgeOffline says on b why the plugin does not answer, when it is
// installed. Its install's state follows, for the apps that don't read
// offline: waiting for a restart only when it does, and one that does not come
// up as failed, which has them offer the install again.
func (n *Machine) noteDSHBridgeOffline(home string, b *machinev1.DSHBridge, now time.Time) {
	switch b.State {
	case machinev1.DSHBridgeState_DSH_BRIDGE_STATE_RUNNING:
		n.dshAnswered(now)
		return
	case machinev1.DSHBridgeState_DSH_BRIDGE_STATE_INCOMPATIBLE:
		return
	}
	const (
		restart = machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_RESTART
		done    = machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_DONE
		failed  = machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_FAILED
	)
	in := b.Install
	p := dshnative.InstalledPlugin(home)
	if !p.Installed {
		// Never there, or removed since, whatever an earlier install or run left behind.
		b.State, b.Detail = machinev1.DSHBridgeState_DSH_BRIDGE_STATE_NOT_INSTALLED, dshnative.ErrBridgeNotInstalled.Error()
		if in.GetState() == restart {
			in.State = done
		}
		return
	}
	b.State, b.InstalledVersion = machinev1.DSHBridgeState_DSH_BRIDGE_STATE_NOT_RUNNING, p.Version
	switch in.GetState() {
	case machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_RUNNING:
		return
	case failed:
		// It says why itself, unless the plugin was put there after all: by
		// hand after it failed, or by the task that ended without a report.
		if in.ReportedAt != nil && !p.At.After(in.ReportedAt.AsTime()) || in.ReportedAt == nil && (p.Version != b.LatestVersion || !p.At.After(in.StartedAt.AsTime())) {
			return
		}
	}
	why := n.dshWhyOffline(home)
	b.Offline, b.Detail = offlineProto[why], (&dshnative.OfflineError{Why: why}).Error()
	if in == nil {
		return
	}
	if in.State == failed {
		in.Reason = "" // it is there after all
	}
	switch why {
	case dshnative.OfflineRestart:
		in.State = restart
	case dshnative.OfflineSilent:
		in.State, in.Reason = failed, "插件装过，但在 DSH Desktop 里一直没上线，可能版本过旧。重启解决不了，请重新安装。"
	default:
		in.State, in.Reason = done, ""
	}
}

var offlineProto = map[dshnative.Offline]machinev1.DSHBridgeOffline{
	dshnative.OfflineUnknown:  machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_UNKNOWN,
	dshnative.OfflineClosed:   machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_DSH_CLOSED,
	dshnative.OfflineRestart:  machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_RESTART,
	dshnative.OfflineStarting: machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_STARTING,
	dshnative.OfflineSilent:   machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_SILENT,
}

// lookDSHOffline looks again at why the plugin does not answer, and tells the
// owner's devices when that is no longer what they were told.
func (n *Machine) lookDSHOffline(ctx context.Context, home string) {
	n.mu.Lock()
	was := n.dshBridge
	n.mu.Unlock()
	if was == nil { // DSH is not here, or its first check is under way
		return
	}
	b := n.dshBridgeState(ctx, home)
	if b.State == was.State && b.Offline == was.Offline && b.InstalledVersion == was.InstalledVersion && b.Install.GetState() == was.Install.GetState() {
		return
	}
	n.mu.Lock()
	if n.dshBridge == was {
		n.dshBridge = b
	}
	n.mu.Unlock()
	n.kickStatus()
}
