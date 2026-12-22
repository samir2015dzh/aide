package machine

import (
	"context"
	"errors"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/fake"
)

// waitFor waits until an event matches.
func (h *harness) waitFor(id, what string, match func(*sessionv1.SessionEvent) bool) {
	h.t.Helper()
	deadline := time.Now().Add(15 * time.Second)
	for {
		for _, e := range h.events(id) {
			if match(e) {
				return
			}
		}
		if time.Now().After(deadline) {
			h.t.Fatalf("no %s; events:\n%s", what, h.dump(id))
		}
		time.Sleep(10 * time.Millisecond)
	}
}

func (h *harness) said(id, text string) {
	h.t.Helper()
	h.waitFor(id, "agent message "+text, func(e *sessionv1.SessionEvent) bool { return e.GetAgentMessage().GetText() == text })
}

// sendNow sends without moving the wait mark: the caller waits for the
// turn already running.
func (h *harness) sendNow(id, text string) {
	h.t.Helper()
	if _, err := h.s.Send(context.Background(), h.p, id, text, nil); err != nil {
		h.t.Fatal(err)
	}
}

// turns lists the completed turns and the status changes.
func (h *harness) turns(id string) (completed []*sessionv1.TurnCompleted, statuses []sessionv1.SessionStatus) {
	for _, e := range h.events(id) {
		if tc := e.GetTurnCompleted(); tc != nil {
			completed = append(completed, tc)
		}
		if st := e.GetStatus(); st != nil {
			statuses = append(statuses, st.Status)
		}
	}
	return completed, statuses
}

// A message sent while the agent works joins the running turn.
func TestSendWhileRunningSteersTheTurn(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	id := h.start("say one\nsleep 300ms\nsay two")
	h.said(id, "one")
	h.sendNow(id, "write steered.txt from the steer\nsay steered")
	sess := h.wait(id, idle)
	completed, statuses := h.turns(id)
	if len(completed) != 1 || completed[0].Turn != 1 || completed[0].Result != "steered" || completed[0].DiffStat.GetFilesChanged() != 1 {
		t.Fatalf("turns: %v\n%s", completed, h.dump(id))
	}
	if strings.Count(statusNames(statuses), "IDLE") != 1 || sess.Progress.TurnCount != 1 {
		t.Fatalf("statuses %v, session %v", statuses, sess)
	}
	var users []string
	for _, e := range h.events(id) {
		if u := e.GetUserMessage(); u != nil {
			users = append(users, u.Text)
		}
	}
	if len(users) != 2 || !strings.HasPrefix(users[1], "write steered.txt") {
		t.Fatalf("user messages: %q", users)
	}
}

// An agent that cannot take input mid-turn (ACP) gets the message as the
// next turn, with no idle in between: a caller waiting for idle gets the
// answer to its message.
func TestSendWhileRunningQueuesNextTurn(t *testing.T) {
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"nosteer": noSteer{}})
	sess, err := h.s.Start(context.Background(), h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "nosteer", Prompt: "say one\nsleep 3s\nsay first"}) // time for both messages, on a slow runner too
	if err != nil {
		t.Fatal(err)
	}
	id := sess.SessionId
	h.said(id, "one")
	h.sendNow(id, "say second")
	h.sendNow(id, "say third")
	sess = h.wait(id, idle)
	completed, statuses := h.turns(id)
	if len(completed) != 2 || completed[0].Result != "first" || completed[1].Turn != 2 || completed[1].Result != "third" {
		t.Fatalf("turns: %v\n%s", completed, h.dump(id))
	}
	if strings.Count(statusNames(statuses), "IDLE") != 1 || sess.Progress.TurnCount != 2 {
		t.Fatalf("an idle between the turns: %v", statuses)
	}
	if !strings.Contains(h.dump(id), "say second\\n\\nsay third") {
		t.Fatalf("both messages are the second turn's prompt:\n%s", h.dump(id))
	}
}

// Messages sent before the session starts join its first prompt.
func TestSendWhileQueuedJoinsThePrompt(t *testing.T) {
	h := newHarness(t, Limits{MaxConcurrent: 1, IdleProcessTTL: time.Hour})
	busy := h.start("sleep 400ms\nsay busy")
	id := h.start("say queued")
	if s, _ := h.s.Get(h.p, id); s.Status != sessionv1.SessionStatus_SESSION_STATUS_QUEUED {
		t.Fatalf("second session is %v", s.Status)
	}
	h.sendNow(id, "say extra")
	h.wait(busy, idle)
	h.wait(id, idle)
	completed, _ := h.turns(id)
	if len(completed) != 1 || completed[0].Result != "extra" {
		t.Fatalf("turns: %v\n%s", completed, h.dump(id))
	}
}

// A failed turn takes the messages waiting for it along, and says so.
func TestFailedTurnDropsFollowUps(t *testing.T) {
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"nosteer": noSteer{}})
	sess, err := h.s.Start(context.Background(), h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "nosteer", Prompt: "say one\nsleep 300ms\nfail boom"})
	if err != nil {
		t.Fatal(err)
	}
	id := sess.SessionId
	h.said(id, "one")
	h.sendNow(id, "say never")
	h.wait(id, idle)
	completed, _ := h.turns(id)
	if len(completed) != 1 || !completed[0].IsError || !strings.Contains(h.dump(id), "1 message(s) sent during the turn were not delivered") {
		t.Fatalf("turns: %v\n%s", completed, h.dump(id))
	}
	h.send(id, "say again")
	h.wait(id, idle)
	if tc := h.lastTurn(id); tc.Result != "again" || tc.Turn != 2 {
		t.Fatalf("turn: %v", tc)
	}
}

func statusNames(st []sessionv1.SessionStatus) string {
	var b strings.Builder
	for _, s := range st {
		b.WriteString(s.String() + " ")
	}
	return b.String()
}

// noSteer is the fake provider without mid-turn input, like ACP agents.
type noSteer struct{ fake.Provider }

func (p noSteer) Start(ctx context.Context, spec provider.StartSpec) (provider.Session, error) {
	s, err := p.Provider.Start(ctx, spec)
	if err != nil {
		return nil, err
	}
	return noSteerSession{s}, nil
}

type noSteerSession struct{ provider.Session }

func (noSteerSession) Steer(context.Context, provider.Input) error {
	return errors.New("takes input only between turns")
}

// ownerHarness is newHarnessWith whose client is the owner.
func ownerHarness(t *testing.T, extra map[string]provider.Provider) *harness {
	h := newHarnessWith(t, DefaultLimits(), extra)
	h.p = &Principal{Kind: PrincipalOwner}
	return h
}

// ownerTurn starts a session of the owner's with agent, whose first turn
// runs prompt after it said "one".
func ownerTurn(h *harness, agent, prompt string) string {
	h.t.Helper()
	sess, err := h.s.Start(context.Background(), h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: agent, Prompt: "say one\n" + prompt})
	if err != nil {
		h.t.Fatal(err)
	}
	h.said(sess.SessionId, "one")
	return sess.SessionId
}

// sendAs sends text into the session as mode says; its id is the text.
func (h *harness) sendAs(id, text string, mode sessionv1.SendMode) *sessionv1.Session {
	h.t.Helper()
	sess, err := h.s.SendWithRequest(context.Background(), h.p, &sessionv1.SendMessageRequest{SessionId: id, Text: text, ClientMessageId: text, Mode: mode})
	if err != nil {
		h.t.Fatal(err)
	}
	return sess
}

// routes are the session's user messages after its first, in order, as
// "<turn> <route>: <text>".
func (h *harness) routes(id string) string {
	var out []string
	for _, e := range h.events(id) {
		if u := e.GetUserMessage(); u != nil {
			out = append(out, e.TurnId+" "+strings.TrimPrefix(u.Route.String(), "MESSAGE_ROUTE_")+": "+strings.ReplaceAll(u.Text, "\n\n", "+"))
		}
	}
	return strings.Join(out[1:], " | ")
}

// queuedText is what waits for the next turn, as "<route>: <text>".
func queuedText(sess *sessionv1.Session) string {
	var out []string
	for _, q := range sess.QueuedMessages {
		out = append(out, strings.TrimPrefix(q.Route.String(), "MESSAGE_ROUTE_")+": "+q.Text)
	}
	return strings.Join(out, " | ")
}

const (
	steerMode = sessionv1.SendMode_SEND_MODE_STEER
	queueMode = sessionv1.SendMode_SEND_MODE_QUEUE
)

// The owner chooses per message (工单 #302): one sent for the next turn
// waits, in sight, though the agent would take it now; one steered goes into
// the running turn past those waiting, which keep their order and are the
// next turn's prompt.
func TestSendModeSteerGoesPastTheQueue(t *testing.T) {
	h := ownerHarness(t, nil)
	id := ownerTurn(h, "fake", "sleep 1s\nsay first")
	if got := h.sendAs(id, "say A", queueMode); queuedText(got) != "QUEUED: say A" || got.Steer != sessionv1.SteerSupport_STEER_SUPPORT_YES {
		t.Fatalf("queued %q, steer %v", queuedText(got), got.Steer)
	}
	h.sendAs(id, "say B", queueMode)
	h.sendAs(id, "say now", steerMode)
	if got := h.sendAs(id, "say C", queueMode); queuedText(got) != "QUEUED: say A | QUEUED: say B | QUEUED: say C" {
		t.Fatalf("queued %q", queuedText(got))
	}
	if got := h.sendAs(id, "say A", queueMode); len(got.QueuedMessages) != 3 { // a resend is the same message
		t.Fatalf("after a resend: %q", queuedText(got))
	}
	sess := h.wait(id, idle)
	if got, want := h.routes(id), "1 STEERED: say now | 2 QUEUED: say A+say B+say C"; got != want {
		t.Fatalf("user messages %q, want %q\n%s", got, want, h.dump(id))
	}
	completed, _ := h.turns(id)
	if len(completed) != 2 || completed[0].Result != "now" || completed[1].Result != "C" {
		t.Fatalf("turns: %v", completed)
	}
	if len(sess.QueuedMessages) != 0 || sess.Steer != sessionv1.SteerSupport_STEER_SUPPORT_UNSPECIFIED {
		t.Fatalf("once idle: queued %q, steer %v", queuedText(sess), sess.Steer)
	}
}

// A steer the agent does not take waits for the next turn and says so, in
// the answer to the send, to its resend, and in the conversation (工单
// #302): whether its agent never takes one, or this turn does not.
func TestSendModeSteerFails(t *testing.T) {
	for agent, want := range map[string]sessionv1.SteerSupport{"nosteer": sessionv1.SteerSupport_STEER_SUPPORT_AGENT_CANNOT, "fake": sessionv1.SteerSupport_STEER_SUPPORT_YES} {
		t.Run(agent, func(t *testing.T) {
			h := ownerHarness(t, map[string]provider.Provider{"nosteer": noSteer{}})
			sess, err := h.s.Start(context.Background(), h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: agent, Prompt: "refuse-steer\nsay one\nsleep 1s\nsay first"})
			if err != nil {
				t.Fatal(err)
			}
			id := sess.SessionId
			h.said(id, "one")
			for range 2 { // sent, and sent again
				if got := h.sendAs(id, "say two", steerMode); queuedText(got) != "STEER_FAILED: say two" || got.Steer != want {
					t.Fatalf("queued %q, steer %v", queuedText(got), got.Steer)
				}
			}
			if got := h.sendAs(id, "say three", sessionv1.SendMode_SEND_MODE_UNSPECIFIED); queuedText(got) != "STEER_FAILED: say two | QUEUED: say three" {
				t.Fatalf("queued %q", queuedText(got))
			}
			h.wait(id, idle)
			if got, want := h.routes(id), "2 STEER_FAILED: say two+say three"; got != want {
				t.Fatalf("user messages %q, want %q\n%s", got, want, h.dump(id))
			}
			// The turn it was for is over: a turn of its own, said so.
			h.sendAs(id, "say late", steerMode)
			h.waitFor(id, "the late one's turn", func(e *sessionv1.SessionEvent) bool { return e.GetTurnCompleted().GetTurn() == 3 })
			if got := h.routes(id); !strings.HasSuffix(got, "| 3 STEER_FAILED: say late") {
				t.Fatalf("user messages %q", got)
			}
		})
	}
}

// Sent while the agent starts, one for the next turn is not put into the
// turn that begins, though the others are (工单 #302).
func TestSendModeWhilePreparing(t *testing.T) {
	h := ownerHarness(t, nil)
	letGo := h.rec.hold()
	defer letGo()
	sess, err := h.s.Start(context.Background(), h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "sleep 500ms\nsay one"})
	if err != nil {
		t.Fatal(err)
	}
	id := sess.SessionId
	h.wait(id, sessionv1.SessionStatus_SESSION_STATUS_PREPARING)
	h.sendAs(id, "say next", queueMode)
	if got := h.sendAs(id, "say also", sessionv1.SendMode_SEND_MODE_UNSPECIFIED); queuedText(got) != "QUEUED: say next" {
		t.Fatalf("queued %q", queuedText(got))
	}
	letGo()
	h.wait(id, idle)
	if got, want := h.routes(id), "1 STEERED: say also | 2 QUEUED: say next"; got != want {
		t.Fatalf("user messages %q, want %q\n%s", got, want, h.dump(id))
	}
}

// One for the next turn does not answer the running one's question.
func TestSendModeQueueAnswersNoQuestion(t *testing.T) {
	h := ownerHarness(t, nil)
	id := ownerTurn(h, "fake", "ask Pick|Which?|red,blue")
	h.wait(id, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT)
	if got := h.sendAs(id, "say later", queueMode); queuedText(got) != "QUEUED: say later" || got.Progress.PendingQuestion == nil {
		t.Fatalf("queued %q, question %v", queuedText(got), got.Progress.PendingQuestion)
	}
	h.sendAs(id, "blue", sessionv1.SendMode_SEND_MODE_UNSPECIFIED)
	h.said(id, "answer: blue")
	h.said(id, "later")
	if got := h.routes(id); got != "2 QUEUED: say later" {
		t.Fatalf("user messages %q", got)
	}
}

// The owner's message to a turn an agent asked for has a turn of its own:
// the session says so before (steer) and while it waits, also after a
// restart of aided (工单 #302).
func TestSteerIntoAnothersTurn(t *testing.T) {
	h := ownerHarness(t, nil)
	id := ownerTurn(h, "fake", "say first")
	h.wait(id, idle)
	agent := &Principal{Kind: PrincipalClient, ClientID: "c_other", Grant: &identityv1.Grant{ProjectIds: []string{"*"}, Agents: []string{"*"}, TaskVisibility: identityv1.TaskVisibility_TASK_VISIBILITY_ALL}}
	if _, _, err := h.s.Deliver(context.Background(), agent, id, "", "say two\nsleep 1s\nsay done", &sessionv1.MessageReceived{MessageId: "msg_1", Text: "do two"}, nil, false); err != nil {
		t.Fatal(err)
	}
	h.said(id, "two")
	got := h.sendAs(id, "say mine", steerMode)
	if queuedText(got) != "STEER_FAILED: say mine" || got.Steer != sessionv1.SteerSupport_STEER_SUPPORT_OTHERS_TURN {
		t.Fatalf("queued %q, steer %v", queuedText(got), got.Steer)
	}
	if ms := h.s.loadAsked(id); len(ms) != 1 || ms[0].route != sessionv1.MessageRoute_MESSAGE_ROUTE_STEER_FAILED {
		t.Fatalf("stored: %+v", ms)
	}
	h.said(id, "mine")
	if got := h.routes(id); got != "3 STEER_FAILED: say mine" {
		t.Fatalf("user messages %q", got)
	}
}

// steerLog is the fake provider noting what its sessions are steered, as
// it comes.
type steerLog struct {
	fake.Provider
	mu  sync.Mutex
	got []string
}

func (p *steerLog) Start(ctx context.Context, spec provider.StartSpec) (provider.Session, error) {
	s, err := p.Provider.Start(ctx, spec)
	return steerLogSession{s, p}, err
}

type steerLogSession struct {
	provider.Session
	log *steerLog
}

func (s steerLogSession) CanSteer() bool { return true }

func (s steerLogSession) Steer(ctx context.Context, in provider.Input) error {
	err := s.Session.Steer(ctx, in)
	s.log.mu.Lock()
	s.log.got = append(s.log.got, in.Text)
	s.log.mu.Unlock()
	time.Sleep(time.Duration(len(in.Text)%3) * time.Millisecond) // its answer takes a while
	return err
}

// Messages steered at the same time from two devices are in the
// conversation in the order the agent got them (工单 #302).
func TestSteersAreRecordedInOrder(t *testing.T) {
	p := &steerLog{}
	h := ownerHarness(t, map[string]provider.Provider{"logged": p})
	id := ownerTurn(h, "logged", "sleep 2s\nsay first")
	var wg sync.WaitGroup
	for i := range 12 {
		wg.Go(func() { h.sendAs(id, "say "+strings.Repeat("x", i+1), steerMode) })
	}
	wg.Wait()
	h.wait(id, idle)
	var users []string
	for _, e := range h.events(id) {
		if u := e.GetUserMessage(); u != nil {
			users = append(users, u.Text)
		}
	}
	if len(p.got) != 12 || !slices.Equal(users[1:], p.got) {
		t.Fatalf("recorded %q\ngot      %q", users[1:], p.got)
	}
}

// Interrupting is neither way (工单 #302): the turn ends and what waited for
// the next one is not sent, as before there was a choice, said in the
// conversation and gone from what waits.
func TestInterruptDropsWhatWaits(t *testing.T) {
	h := ownerHarness(t, nil)
	id := ownerTurn(h, "fake", "sleep 10s\nsay first")
	h.sendAs(id, "say A", queueMode)
	if _, err := h.s.Interrupt(context.Background(), h.p, id); err != nil {
		t.Fatal(err)
	}
	if sess := h.wait(id, idle); len(sess.QueuedMessages) != 0 {
		t.Fatalf("still waiting: %q", queuedText(sess))
	}
	h.waitFor(id, "the dropped message told", func(e *sessionv1.SessionEvent) bool {
		return strings.Contains(e.GetError().GetMessage(), "not delivered")
	})
	if got := h.routes(id); got != "" {
		t.Fatalf("user messages %q", got)
	}
}
