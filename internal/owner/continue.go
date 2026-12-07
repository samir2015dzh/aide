package owner

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"slices"
	"strings"
	"sync"
	"time"

	"connectrpc.com/connect"
	"github.com/oklog/ulid/v2"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/internal/peer"
	"github.com/samir2015dzh/aide/internal/reason"
)

// Continue On (工单 #250, docs/continue-on.md): this device moves a session
// from its machine to another, carrying the snapshot and the events between
// them over its own connections to each, through the relay (this device's
// own machine in process): the machines are never in touch, and nothing is
// kept on this device but the one piece passing through.

// continueEnd is one machine of a move.
type continueEnd interface {
	prepare(context.Context, *machinev1.PrepareContinueRequest) (*machinev1.PrepareContinueResponse, error)
	check(context.Context, *machinev1.CheckContinueRequest) (*machinev1.CheckContinueResponse, error)
	read(context.Context, *machinev1.ReadContinueBundleRequest, func(*machinev1.ContinueChunk) error) error
	receive(context.Context, func() (*machinev1.ContinueChunk, error)) (*machinev1.ReceiveContinueResponse, error)
	finish(context.Context, *machinev1.FinishContinueRequest) (*machinev1.FinishContinueResponse, error)
	abort(context.Context, *machinev1.AbortContinueRequest) (*machinev1.AbortContinueResponse, error)
	remote() bool
}

// localEnd is this device's own machine.
type localEnd struct{ l *machine.Local }

func (e localEnd) prepare(ctx context.Context, r *machinev1.PrepareContinueRequest) (*machinev1.PrepareContinueResponse, error) {
	return e.l.PrepareContinue(ctx, r)
}
func (e localEnd) check(ctx context.Context, r *machinev1.CheckContinueRequest) (*machinev1.CheckContinueResponse, error) {
	return e.l.CheckContinue(ctx, r)
}
func (e localEnd) read(ctx context.Context, r *machinev1.ReadContinueBundleRequest, send func(*machinev1.ContinueChunk) error) error {
	return e.l.ReadContinue(ctx, r, send)
}
func (e localEnd) receive(ctx context.Context, next func() (*machinev1.ContinueChunk, error)) (*machinev1.ReceiveContinueResponse, error) {
	return e.l.ReceiveContinue(ctx, next)
}
func (e localEnd) finish(ctx context.Context, r *machinev1.FinishContinueRequest) (*machinev1.FinishContinueResponse, error) {
	return e.l.FinishContinue(ctx, r)
}
func (e localEnd) abort(ctx context.Context, r *machinev1.AbortContinueRequest) (*machinev1.AbortContinueResponse, error) {
	return e.l.AbortContinue(ctx, r)
}
func (localEnd) remote() bool { return false }

// relayEnd is another machine, over this device's connection to it.
type relayEnd struct{ n *peer.Machine }

func (e relayEnd) prepare(ctx context.Context, r *machinev1.PrepareContinueRequest) (*machinev1.PrepareContinueResponse, error) {
	return olderForContinue(e.n.Admin.PrepareContinue(ctx, r))
}
func (e relayEnd) check(ctx context.Context, r *machinev1.CheckContinueRequest) (*machinev1.CheckContinueResponse, error) {
	return olderForContinue(e.n.Admin.CheckContinue(ctx, r))
}
func (e relayEnd) read(ctx context.Context, r *machinev1.ReadContinueBundleRequest, send func(*machinev1.ContinueChunk) error) error {
	stream, err := e.n.Admin.ReadContinueBundle(ctx, r)
	if err != nil {
		return err
	}
	defer stream.Close()
	for stream.Receive() {
		if err := send(stream.Msg()); err != nil {
			return err
		}
	}
	return stream.Err()
}
func (e relayEnd) receive(ctx context.Context, next func() (*machinev1.ContinueChunk, error)) (*machinev1.ReceiveContinueResponse, error) {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	cs, err := e.n.Admin.ReceiveContinue(ctx)
	if err != nil {
		return olderForContinue[machinev1.ReceiveContinueResponse](nil, err)
	}
	for {
		c, err := next()
		if err == io.EOF {
			break
		}
		if err != nil { // cut short: the machine undoes what it began
			cancel()
			cs.CloseAndReceive()
			return nil, err
		}
		if cs.Send(c) != nil {
			break // its error comes with CloseAndReceive
		}
	}
	return cs.CloseAndReceive()
}
func (e relayEnd) finish(ctx context.Context, r *machinev1.FinishContinueRequest) (*machinev1.FinishContinueResponse, error) {
	return e.n.Admin.FinishContinue(ctx, r)
}
func (e relayEnd) abort(ctx context.Context, r *machinev1.AbortContinueRequest) (*machinev1.AbortContinueResponse, error) {
	return e.n.Admin.AbortContinue(ctx, r)
}
func (relayEnd) remote() bool { return true }

func olderForContinue[T any](v *T, err error) (*T, error) {
	if connect.CodeOf(err) == connect.CodeUnimplemented {
		return v, reason.New(connect.CodeUnimplemented, "machine_older", "Aide on this machine is older and can't move sessions: update it there, then try again")
	}
	return v, err
}

// continueEnd is machineID as an end of a move.
func (o *Owner) continueEnd(ctx context.Context, machineID string) (continueEnd, error) {
	if l := o.local(); l != nil && l.MachineID() == machineID {
		return localEnd{l}, nil
	}
	n, err := o.machineClient(ctx, machineID)
	if err != nil {
		return nil, err
	}
	return relayEnd{n}, nil
}

// continueMachines are the machine of session id and the others.
func (o *Owner) continueMachines(ctx context.Context, id string) (from *localv1.Machine, all []*localv1.Machine, err error) {
	if _, ok, _ := o.onlyMachine(); ok {
		return nil, nil, reason.New(connect.CodeFailedPrecondition, "continue_no_owner", "this Mac is only a machine of its owner: move sessions from one of the owner's devices")
	}
	if parts := strings.SplitN(id, "_", 3); len(parts) != 3 || parts[0] != "s" {
		return nil, nil, reason.New(connect.CodeInvalidArgument, "bad_session_id", "bad session id")
	}
	if all, err = o.machines(ctx); err != nil {
		return nil, nil, err
	}
	for _, m := range all {
		if ownsSession(m.MachineId, id) {
			return m, all, nil
		}
	}
	return nil, nil, reason.New(connect.CodeNotFound, "session_no_machine", "no machine owns this session")
}

// ListContinueTargets says on which of the owner's other machines session
// id could go on, and why not on the others.
func (o *Owner) ListContinueTargets(ctx context.Context, id string) (*localv1.ListContinueTargetsResponse, error) {
	from, all, err := o.continueMachines(ctx, id)
	if err != nil {
		return nil, err
	}
	res := &localv1.ListContinueTargetsResponse{}
	var prep *machinev1.PrepareContinueResponse
	if !from.Online {
		res.Refused, res.RefusedCode = fmt.Sprintf("%s is offline", from.MachineName), "offline"
	} else if src, err := o.continueEnd(ctx, from.MachineId); err != nil {
		res.Refused, res.RefusedCode = err.Error(), "offline"
	} else if prep, err = src.prepare(ctx, &machinev1.PrepareContinueRequest{SessionId: id, CheckOnly: true}); err != nil {
		res.Refused, res.RefusedCode = errText(err), cmp.Or(reason.Of(err), "continue_refused")
	} else {
		res.Busy = prep.Busy
	}
	var wg sync.WaitGroup
	for _, m := range all {
		if m.MachineId == from.MachineId {
			continue
		}
		t := &localv1.ContinueTarget{MachineId: m.MachineId, MachineName: m.MachineName}
		res.Targets = append(res.Targets, t)
		switch {
		case res.Refused != "":
			t.Reason, t.Code = res.Refused, res.RefusedCode
		case !m.Online:
			t.Reason, t.Code = fmt.Sprintf("%s is offline", m.MachineName), "offline"
		default:
			wg.Add(1)
			go func() {
				defer wg.Done()
				cctx, cancel := context.WithTimeout(ctx, 15*time.Second)
				defer cancel()
				to, err := o.continueEnd(cctx, m.MachineId)
				if err == nil {
					_, err = to.check(cctx, &machinev1.CheckContinueRequest{Project: prep.Project, Agent: prep.Agent})
				}
				if err != nil {
					t.Reason, t.Code = errText(err), cmp.Or(reason.Of(err), "unreachable")
					return
				}
				t.Available = true
			}()
		}
	}
	wg.Wait()
	slices.SortFunc(res.Targets, func(a, b *localv1.ContinueTarget) int { return strings.Compare(a.MachineName, b.MachineName) })
	return res, nil
}

// errText is an error's message without connect's code before it.
func errText(err error) string {
	var ce *connect.Error
	if errors.As(err, &ce) {
		return ce.Message()
	}
	return err.Error()
}

// ContinueSessionOn moves session id to machine to (工单 #250): the session's
// machine freezes it (its turn ended first, or interrupted), snapshots its
// worktree; the snapshot and its events go to the other machine, which makes
// a session of its own of them; the first is then archived, pointing to it.
// Cut short before the other machine made it, both undo what they began and
// the session goes on where it was. progress hears how it goes.
func (o *Owner) ContinueSessionOn(ctx context.Context, id, to string, interrupt bool, progress func(*localv1.ContinueSessionOnProgress)) (*sessionv1.Session, error) {
	from, all, err := o.continueMachines(ctx, id)
	if err != nil {
		return nil, err
	}
	i := slices.IndexFunc(all, func(m *localv1.Machine) bool { return m.MachineId == to || m.MachineName == to })
	if i < 0 {
		return nil, connect.NewError(connect.CodeNotFound, fmt.Errorf("no machine %q", to))
	}
	target := all[i]
	if target.MachineId == from.MachineId {
		return nil, reason.New(connect.CodeInvalidArgument, "continue_same_machine", "the session is on that machine already")
	}
	src, err := o.continueEnd(ctx, from.MachineId)
	if err != nil {
		return nil, err
	}
	dst, err := o.continueEnd(ctx, target.MachineId)
	if err != nil {
		return nil, err
	}
	check, err := src.prepare(ctx, &machinev1.PrepareContinueRequest{SessionId: id, CheckOnly: true})
	if err != nil {
		return nil, err
	}
	there, err := dst.check(ctx, &machinev1.CheckContinueRequest{Project: check.Project, Agent: check.Agent, Commits: check.Commits})
	if err != nil {
		return nil, err
	}
	cid := "c_" + strings.ToLower(ulid.Make().String())
	stage := "preparing"
	if check.Busy && !interrupt {
		stage = "waiting"
	}
	progress(&localv1.ContinueSessionOnProgress{Stage: stage})
	if _, err := src.prepare(ctx, &machinev1.PrepareContinueRequest{SessionId: id, ContinueId: cid, Interrupt: interrupt}); err != nil {
		return nil, err // it undid its own
	}
	o.log.Info("moving a session", "session", id, "from", from.MachineName, "to", target.MachineName, "continue", cid)
	made, err := o.carryContinue(ctx, src, dst, cid, &machinev1.ReadContinueBundleRequest{ContinueId: cid, Have: there.Have},
		there.ProjectId, from.MachineName, target.MachineName, progress)
	if err == nil && dst.remote() {
		o.rep.sessionWritten(made.SessionId, made, false)
	}
	if err != nil {
		// Made there all the same (only its answer was lost)? Then it is done.
		ab, aerr := dst.abort(context.WithoutCancel(ctx), &machinev1.AbortContinueRequest{ContinueId: cid})
		switch {
		case aerr == nil && ab.SessionId != "":
			made = &sessionv1.Session{SessionId: ab.SessionId, MachineId: target.MachineId}
		case aerr != nil: // unknown: settled once it can be asked
			o.addPendingContinue(pendingContinue{ID: cid, Session: id, From: from.MachineId, To: target.MachineId})
			return nil, err
		default:
			src.abort(context.WithoutCancel(ctx), &machinev1.AbortContinueRequest{ContinueId: cid})
			return nil, err
		}
	}
	progress(&localv1.ContinueSessionOnProgress{Stage: "finishing", Session: made})
	p := pendingContinue{ID: cid, Session: id, From: from.MachineId, To: target.MachineId, ToSession: made.SessionId}
	if err := o.finishContinue(context.WithoutCancel(ctx), src, p); err != nil {
		o.log.Warn("the moved session's machine is told later", "session", id, "err", err)
		o.addPendingContinue(p)
	}
	return made, nil
}

// carryContinue passes the snapshot and events from src to dst, the header
// completed with what only this device knows.
func (o *Owner) carryContinue(ctx context.Context, src, dst continueEnd, cid string, req *machinev1.ReadContinueBundleRequest,
	projectID, fromName, toName string, progress func(*localv1.ContinueSessionOnProgress)) (*sessionv1.Session, error) {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	chunks := make(chan *machinev1.ContinueChunk)
	var readErr error
	read := make(chan struct{})
	go func() {
		defer close(read)
		readErr = src.read(ctx, req, func(c *machinev1.ContinueChunk) error {
			select {
			case chunks <- c:
				return nil
			case <-ctx.Done():
				return ctx.Err()
			}
		})
		close(chunks)
	}()
	var total, sent uint64
	var told time.Time
	next := func() (*machinev1.ContinueChunk, error) {
		c, ok := <-chunks
		if !ok {
			<-read
			if readErr != nil {
				return nil, readErr
			}
			progress(&localv1.ContinueSessionOnProgress{Stage: "restoring", Sent: sent, Total: total})
			return nil, io.EOF
		}
		switch k := c.Kind.(type) {
		case *machinev1.ContinueChunk_Header:
			k.Header.ProjectId, k.Header.FromMachineName, k.Header.ToMachineName = projectID, fromName, toName
			total = k.Header.BundleSize
			progress(&localv1.ContinueSessionOnProgress{Stage: "sending", Total: total})
		case *machinev1.ContinueChunk_Bundle:
			sent += uint64(len(k.Bundle))
			if time.Since(told) > 250*time.Millisecond || sent == total {
				told = time.Now()
				progress(&localv1.ContinueSessionOnProgress{Stage: "sending", Sent: sent, Total: total})
			}
		}
		return c, nil
	}
	res, err := dst.receive(ctx, next)
	cancel()
	<-read
	if err != nil {
		return nil, err
	}
	return res.Session, nil
}

// pendingContinue is a move the session's machine was not told the end of:
// that it went on as ToSession, or (ToSession "") whether it did, which the
// other machine says once it can be asked.
type pendingContinue struct {
	ID        string `json:"id"`
	Session   string `json:"session"`
	From      string `json:"from"`
	To        string `json:"to"`
	ToSession string `json:"to_session,omitempty"`
}

const kPendingContinues = "continues_pending"

var pendingMu sync.Mutex

func (o *Owner) pendingContinues() []pendingContinue {
	var ps []pendingContinue
	if b, _ := o.st.get(kPendingContinues); len(b) > 0 {
		json.Unmarshal(b, &ps)
	}
	return ps
}

func (o *Owner) addPendingContinue(p pendingContinue) {
	pendingMu.Lock()
	defer pendingMu.Unlock()
	ps := slices.DeleteFunc(o.pendingContinues(), func(q pendingContinue) bool { return q.ID == p.ID })
	b, _ := json.Marshal(append(ps, p))
	if err := o.st.set(kPendingContinues, b); err != nil {
		o.log.Warn("storing a move to finish later", "err", err)
	}
}

func (o *Owner) dropPendingContinue(id string) {
	pendingMu.Lock()
	defer pendingMu.Unlock()
	ps := slices.DeleteFunc(o.pendingContinues(), func(q pendingContinue) bool { return q.ID == id })
	b, _ := json.Marshal(ps)
	o.st.set(kPendingContinues, b)
}

func (o *Owner) finishContinue(ctx context.Context, src continueEnd, p pendingContinue) error {
	ctx, cancel := context.WithTimeout(ctx, time.Minute)
	defer cancel()
	res, err := src.finish(ctx, &machinev1.FinishContinueRequest{ContinueId: p.ID, SessionId: p.Session, ToSessionId: p.ToSession, ToMachineId: p.To})
	if err != nil {
		return err
	}
	if src.remote() {
		o.rep.sessionWritten(p.Session, res.Session, false)
	}
	return nil
}

// settleContinues tells the machines the ends of the moves they were not
// told, as they come back (the session's machine archives it, idempotently),
// until there are none.
func (o *Owner) settleContinues(ctx context.Context) {
	for {
		select {
		case <-ctx.Done():
			return
		case <-time.After(10 * time.Second):
		}
		for _, p := range o.pendingContinues() {
			if !o.Initialized() {
				break
			}
			src, err := o.continueEnd(ctx, p.From)
			if err != nil {
				continue
			}
			if p.ToSession == "" {
				dst, err := o.continueEnd(ctx, p.To)
				if err != nil {
					continue
				}
				ab, err := dst.abort(ctx, &machinev1.AbortContinueRequest{ContinueId: p.ID})
				if err != nil {
					continue
				}
				if ab.SessionId == "" { // not made there: it goes on where it was
					if _, err := src.abort(ctx, &machinev1.AbortContinueRequest{ContinueId: p.ID}); err == nil {
						o.dropPendingContinue(p.ID)
					}
					continue
				}
				p.ToSession = ab.SessionId
				o.addPendingContinue(p)
			}
			if err := o.finishContinue(ctx, src, p); err == nil {
				o.log.Info("a moved session's machine told", "session", p.Session, "to", p.ToSession)
				o.dropPendingContinue(p.ID)
			}
		}
	}
}
