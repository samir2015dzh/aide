package machine

import (
	"encoding/json"
	"strconv"
	"strings"
	"time"

	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
)

// The bridge plugin out of date (工单 #283). The machine works it out, not
// each screen: a plugin that answers with a version older than the one this
// aided ships (or answers in a way it can't use) is out of date, said on
// DSHBridge.outdated, so the roster, the machine page and the phone agree.
//
// And the owner is reminded of it once: the moment it goes from not out of
// date to out of date is kept in the store (dsh-bridge/outdated), across
// restarts, and shown as DSHBridge.outdated_since while it stays out of date.
// The owner's devices put one reminder in front of the owner for that moment
// (its time is the reminder's identity), never a second one for it. Only a
// plugin that answers up to date again ends it; a later fall behind is a new
// moment, and a new reminder. A plugin that does not answer now (DSH Desktop
// closed) neither ends it nor starts another.

const dshOutdatedKey = "dsh-bridge/outdated"

// dshOutdated is the kept state: out of date or not, since when, and the
// versions it was found with.
type dshOutdated struct {
	Outdated bool      `json:"outdated"`
	Since    time.Time `json:"since,omitzero"`
	Version  string    `json:"version,omitempty"`
	Latest   string    `json:"latest,omitempty"`
}

// bridgeOutdated: b is a plugin that answers out of date, as the owner's
// devices have always told it (packages/core bridgeView): running with a
// version older than the latest, or incompatible.
func bridgeOutdated(b *machinev1.DSHBridge) bool {
	switch b.GetState() {
	case machinev1.DSHBridgeState_DSH_BRIDGE_STATE_RUNNING:
		return b.LatestVersion != "" && b.Version != "" && newerVersion(b.LatestVersion, b.Version)
	case machinev1.DSHBridgeState_DSH_BRIDGE_STATE_INCOMPATIBLE:
		return true
	}
	return false
}

// newerVersion: a is a later version than b ("0.4.0" > "0.3.0"), compared
// as packages/core's newer does: dot by dot, each part's leading digits (none:
// 0), a missing part 0.
func newerVersion(a, b string) bool {
	pa, pb := strings.Split(a, "."), strings.Split(b, ".")
	for i := 0; i < max(len(pa), len(pb)); i++ {
		x, y := versionPart(pa, i), versionPart(pb, i)
		if x != y {
			return x > y
		}
	}
	return false
}

func versionPart(parts []string, i int) int {
	if i >= len(parts) {
		return 0
	}
	s := strings.TrimSpace(parts[i])
	end := 0
	if end < len(s) && (s[0] == '+' || s[0] == '-') {
		end++
	}
	for end < len(s) && s[end] >= '0' && s[end] <= '9' {
		end++
	}
	n, err := strconv.Atoi(s[:end])
	if err != nil {
		return 0
	}
	return n
}

func (n *Machine) readDSHOutdated() dshOutdated {
	var o dshOutdated
	if b, err := n.st.Get(dshOutdatedKey); err == nil && b != nil {
		json.Unmarshal(b, &o)
	}
	return o
}

// noteDSHBridgeOutdated marks b out of date or not, and keeps the moment it
// went out of date (the owner's one reminder of it).
func (n *Machine) noteDSHBridgeOutdated(b *machinev1.DSHBridge, now time.Time) {
	if b == nil {
		return
	}
	b.Outdated = bridgeOutdated(b)
	n.dshOutdatedMu.Lock()
	defer n.dshOutdatedMu.Unlock()
	o := n.readDSHOutdated()
	save := func(detail string) {
		raw, _ := json.Marshal(o)
		if err := n.st.Set(dshOutdatedKey, raw); err != nil {
			n.log.Warn("the DSH plugin's out-of-date state not kept", "err", err)
			return
		}
		n.audit.Log(AuditRecord{Kind: "dsh.bridge.outdated", Subject: "machine", Decision: "allow", Detail: detail})
	}
	switch {
	case b.Outdated && !o.Outdated:
		// The edge: one reminder for the owner, from now on.
		o = dshOutdated{Outdated: true, Since: now.UTC(), Version: b.Version, Latest: b.LatestVersion}
		save("outdated version=" + b.Version + " latest=" + b.LatestVersion)
		n.log.Info("the Aide plugin in DSH Desktop is out of date: the owner is reminded", "version", b.Version, "latest", b.LatestVersion)
	case !b.Outdated && o.Outdated && b.State == machinev1.DSHBridgeState_DSH_BRIDGE_STATE_RUNNING:
		// Up to date again: the reminder is over; falling behind again is a new one.
		o = dshOutdated{Version: b.Version, Latest: b.LatestVersion}
		save("up to date version=" + b.Version)
	}
	if b.Outdated && o.Outdated {
		b.OutdatedSince = timestamppb.New(o.Since)
	}
}
