package machine

import (
	"context"
	"fmt"

	"connectrpc.com/connect"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

// Updater updates Aide itself on this machine from the owner's devices
// (工单 #250, docs/machine-updates.md §8): internal/update's Remote, which
// aided sets; nil where nothing can (tests).
type Updater interface {
	// Status is what the owner's devices show of it.
	Status() *machinev1.SelfUpdate
	// Update looks for a newer release and installs it, now or, while
	// busy() > 0 and not now, once busy() is 0; aided then restarts on it.
	Update(ctx context.Context, now bool, busy func() int) (*machinev1.UpdateMachineResponse, error)
}

// UpdateMachine updates Aide here as `aided update` does, for the owner's
// device that asked.
func (n *Machine) UpdateMachine(ctx context.Context, now bool) (*machinev1.UpdateMachineResponse, error) {
	why := "manual"
	if u := n.cfg.Updater; u != nil {
		why = u.Status().GetUnsupported()
	}
	switch why {
	case "":
	case "app":
		return nil, reason.New(connect.CodeFailedPrecondition, "update_by_app", "Aide on this machine is the Aide app's, which updates it")
	default:
		return nil, reason.New(connect.CodeFailedPrecondition, "update_by_hand", "aided does not run as its service on this machine, so nothing would start the new version: update it there with `aided update`")
	}
	res, err := n.cfg.Updater.Update(ctx, now, n.Busy)
	detail := ""
	if err != nil {
		detail = err.Error()
		err = connect.NewError(connect.CodeFailedPrecondition, err)
	} else {
		detail = fmt.Sprintf("%s → %s: %s (busy %d)", res.Version, res.Latest, res.Outcome, res.Busy)
	}
	n.audit.Log(AuditRecord{Kind: "machine", Subject: "owner", Action: "update", Detail: detail})
	return res, err
}
