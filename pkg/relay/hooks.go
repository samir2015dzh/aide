package relay

import (
	"context"
	"errors"
	"time"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
)

// Hooks are a machine's inbound webhooks (工单 #281 A): an endpoint per
// hook, <relay>/hooks/<hook id>, which the MCP gateway serves. A request it
// lets in becomes a HookEvent sealed to the machine's inbox
// (DeliverHookEvent), which waits at the post office while the machine is
// away. A relay without the gateway has none, and answers Unimplemented.
type Hooks interface {
	RegisterHook(ctx context.Context, ownerID, machineID string, req *relayv1.RegisterHookRequest) (*relayv1.RegisterHookResponse, error)
	RemoveHook(ctx context.Context, ownerID, machineID, hookID string) error
	TestHook(ctx context.Context, ownerID, machineID, hookID string) (*relayv1.HookDelivery, error)
	ListHookDeliveries(ctx context.Context, ownerID, machineID, hookID string, limit int) ([]*relayv1.HookDelivery, error)
}

// SetHooks hands the hooks' calls to h (the MCP gateway).
func (s *Server) SetHooks(h Hooks) {
	s.mu.Lock()
	s.hooks = h
	s.mu.Unlock()
}

func (s *Server) hookService() Hooks {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.hooks
}

var errNoHooks = errf(connect.CodeUnimplemented, "this relay takes no webhooks: it runs without the MCP gateway")

// DeliverHookEvent seals what a hook took to the machine's inbox and puts it
// in the post office as message id, waking the machine. The machine takes
// it for a hook of its own only. It fails while the machine has no inbox
// key (it never connected since it was set up).
func (s *Server) DeliverHookEvent(ownerID, machineID, id string, ev *inboxv1.HookEvent) error {
	t, err := s.tenantFor(ownerID)
	if err != nil {
		return err
	}
	if !messageIDPattern.MatchString(id) {
		return errors.New("a message id is msg_ and a ULID")
	}
	ms := s.messageStore()
	regs, err := ms.Registrations(ownerID)
	if err != nil {
		return err
	}
	signedReg := regs[machineID]
	if signedReg == nil {
		return errf(connect.CodeFailedPrecondition, "the machine has no inbox yet: it registers one when it connects")
	}
	reg := &identityv1.InboxRegistration{}
	// Verified when it was registered (Register), by the machine's key.
	if err := identity.Unverified(signedReg, reg); err != nil || len(reg.InboxPublicKey) != 32 {
		return errf(connect.CodeFailedPrecondition, "the machine's inbox registration doesn't read")
	}
	sealed, err := identity.SealMessage(reg.InboxPublicKey, machineID, id, &inboxv1.SignedMessage{HookEvent: ev})
	if err != nil { // the event itself (text not in UTF-8): sent again, it fails again (工单 #297)
		return connect.NewError(connect.CodeInvalidArgument, err)
	}
	s.maybeExpire()
	s.inboxMu.Lock()
	waiting, size, err := ms.WaitingSize(ownerID, machineID)
	if err == nil && (waiting >= maxInboxMessages || size+len(sealed) > maxInboxBytes) {
		err = connect.NewError(connect.CodeResourceExhausted, errInboxFull)
	}
	if err == nil {
		now := time.Now()
		err = ms.PutMessage(ownerID, Message{ID: id, Inbox: machineID, Sealed: sealed, ReceivedAt: now, ExpiresAt: now.Add(MessageRetention), Sender: "hook:" + ev.HookId})
	}
	s.inboxMu.Unlock()
	if err != nil {
		return err
	}
	s.nudgeInbox(t, machineID, nil)
	return nil
}

// HookMessageStates is what became of the messages hooks put in a
// machine's inbox, by id (MessageState.State: waiting, taken, handled,
// refused, expired; missing when not known).
func (s *Server) HookMessageStates(ownerID string, ids []string) (map[string]MessageState, error) {
	return s.messageStore().MessageStates(ownerID, ids)
}

// hookControl serves HookService to machines.
type hookControl struct{ s *Server }

func (h *hookControl) hooks(ctx context.Context) (Hooks, *peer, error) {
	p := peerFrom(ctx)
	if p == nil || p.role != relayv1.Role_ROLE_MACHINE {
		return nil, nil, errf(connect.CodePermissionDenied, "a machine keeps its hooks")
	}
	hs := h.s.hookService()
	if hs == nil {
		return nil, nil, errNoHooks
	}
	return hs, p, nil
}

func (h *hookControl) RegisterHook(ctx context.Context, req *relayv1.RegisterHookRequest) (*relayv1.RegisterHookResponse, error) {
	hs, p, err := h.hooks(ctx)
	if err != nil {
		return nil, err
	}
	return hs.RegisterHook(ctx, p.t.ownerID, p.subject.ID, req)
}

func (h *hookControl) RemoveHook(ctx context.Context, req *relayv1.RemoveHookRequest) (*relayv1.RemoveHookResponse, error) {
	hs, p, err := h.hooks(ctx)
	if err != nil {
		return nil, err
	}
	return &relayv1.RemoveHookResponse{}, hs.RemoveHook(ctx, p.t.ownerID, p.subject.ID, req.HookId)
}

func (h *hookControl) TestHook(ctx context.Context, req *relayv1.TestHookRequest) (*relayv1.TestHookResponse, error) {
	hs, p, err := h.hooks(ctx)
	if err != nil {
		return nil, err
	}
	d, err := hs.TestHook(ctx, p.t.ownerID, p.subject.ID, req.HookId)
	if err != nil {
		return nil, err
	}
	return &relayv1.TestHookResponse{Delivery: d}, nil
}

func (h *hookControl) ListHookDeliveries(ctx context.Context, req *relayv1.ListHookDeliveriesRequest) (*relayv1.ListHookDeliveriesResponse, error) {
	hs, p, err := h.hooks(ctx)
	if err != nil {
		return nil, err
	}
	ds, err := hs.ListHookDeliveries(ctx, p.t.ownerID, p.subject.ID, req.HookId, int(req.Limit))
	if err != nil {
		return nil, err
	}
	return &relayv1.ListHookDeliveriesResponse{Deliveries: ds}, nil
}
