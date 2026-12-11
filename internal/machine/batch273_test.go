package machine

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// postbox catches the news a harness's machine hands the post office.
type postbox struct {
	mu   sync.Mutex
	sent []*inboxv1.Message
	// down: the post office can't be reached (the machine is offline).
	down bool
	// tries counts the calls to hand one over.
	tries int
}

func (p *postbox) send(m *inboxv1.Message) error {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.tries++
	if p.down {
		return errNotConnected
	}
	if slices.ContainsFunc(p.sent, func(x *inboxv1.Message) bool { return x.MessageId == m.MessageId }) {
		return nil // the post office keeps one message id once
	}
	p.sent = append(p.sent, m)
	return nil
}

func (p *postbox) setDown(down bool) {
	p.mu.Lock()
	p.down = down
	p.mu.Unlock()
}

// news is what reached the post office for session id.
func (p *postbox) news(id string) []*inboxv1.SessionNews {
	p.mu.Lock()
	defer p.mu.Unlock()
	var out []*inboxv1.SessionNews
	for _, m := range p.sent {
		if n := m.GetSessionNews(); n != nil && n.SessionId == id {
			out = append(out, n)
		}
	}
	return out
}

// waitNews waits for n news of session id, and for no more to follow.
func (p *postbox) waitNews(t *testing.T, id string, n int) []*inboxv1.SessionNews {
	t.Helper()
	deadline := time.Now().Add(10 * time.Second)
	for len(p.news(id)) < n && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	time.Sleep(200 * time.Millisecond)
	got := p.news(id)
	if len(got) != n {
		t.Fatalf("%d news of %s, want %d: %v", len(got), id, n, got)
	}
	return got
}

func newsHarness(t *testing.T) (*harness, *postbox) {
	h := newHarness(t, DefaultLimits())
	pb := &postbox{}
	h.n.newsOut.send = pb.send
	h.n.newsOut.retry = func(int) time.Duration { return 10 * time.Millisecond }
	h.n.receiptPR = func(context.Context, string) (*sessionv1.SessionPullRequest, error) {
		return &sessionv1.SessionPullRequest{Repo: "acme/widgets", Url: "https://github.com/acme/widgets/pull/7", Number: 7}, nil
	}
	return h, pb
}

// TestTurnReceipts (工单 #273): each turn's end is one receipt in the
// starter's inbox, with how it ended (done, failed or interrupted), when,
// its result, branch and pull request; also while the starter follows the
// session, where a question is not written.
func TestTurnReceipts(t *testing.T) {
	h, pb := newsHarness(t)
	id := h.start("say all done")
	h.wait(id, idle)
	n := pb.waitNews(t, id, 1)[0]
	if n.Kind != "turn_done" || n.Turn != 1 || n.Result != "all done" || n.EndedAt == nil || n.Branch == "" ||
		n.Repo != "acme/widgets" || n.PullRequestUrl != "https://github.com/acme/widgets/pull/7" || n.OutputCheck != nil {
		t.Fatalf("receipt of a turn done: %v", n)
	}
	if time.Since(n.EndedAt.AsTime()) > time.Minute {
		t.Fatalf("ended at %v", n.EndedAt.AsTime())
	}
	pb.mu.Lock()
	text := pb.sent[0].Text
	pb.mu.Unlock()
	if !strings.Contains(text, "Branch: "+n.Branch) || !strings.Contains(text, "Pull request: https://github.com/acme/widgets/pull/7") {
		t.Fatalf("receipt text: %q", text)
	}

	h.send(id, "fail the build broke")
	h.wait(id, idle)
	n = pb.waitNews(t, id, 2)[1]
	if n.Kind != "failure" || n.Turn != 2 || n.Failure == sessionv1.FailureKind_FAILURE_KIND_UNSPECIFIED || n.EndedAt == nil || n.Branch == "" {
		t.Fatalf("receipt of a failed turn: %v", n)
	}

	h.send(id, "say half way\nsleep 20s")
	h.wait(id, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	if _, err := h.s.Interrupt(context.Background(), h.p, id); err != nil {
		t.Fatal(err)
	}
	h.wait(id, idle)
	n = pb.waitNews(t, id, 3)[2]
	if n.Kind != "interrupted" || n.Turn != 3 || n.Failure != sessionv1.FailureKind_FAILURE_KIND_INTERRUPTED || n.EndedAt == nil {
		t.Fatalf("receipt of an interrupted turn: %v", n)
	}

	// Following the session (an open --wait): the receipt still comes; a
	// question does not.
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	go h.s.Stream(ctx, h.p, &sessionv1.StreamEventsRequest{SessionId: id, Follow: true}, func(*sessionv1.SessionEvent) error { return nil })
	deadline := time.Now().Add(5 * time.Second)
	for !h.s.following(id, "c_test") && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	h.send(id, "ask Color|Which color?|Red,Blue")
	h.wait(id, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT)
	if _, err := h.s.AnswerQuestion(context.Background(), h.p, &sessionv1.AnswerQuestionRequest{SessionId: id, Decline: true}); err != nil {
		t.Fatal(err)
	}
	h.wait(id, idle)
	got := pb.waitNews(t, id, 4)
	if n := got[3]; n.Kind != "turn_done" || n.Turn != 4 {
		t.Fatalf("receipt while following (and no question news): %v", got)
	}
}

// TestReceiptWaitsForThePostOffice (工单 #273): a receipt written while the
// post office can't be reached is kept, after a restart too, and handed
// over once the machine is connected again; one the owner's contacts don't
// know is dropped with an audit record.
func TestReceiptWaitsForThePostOffice(t *testing.T) {
	h, pb := newsHarness(t)
	pb.setDown(true)
	id := h.start("say offline")
	h.wait(id, idle)
	deadline := time.Now().Add(5 * time.Second)
	for len(h.n.waitingNews()) != 1 && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	if w := h.n.waitingNews(); len(w) != 1 || w[0].GetSessionNews().GetKind() != "turn_done" {
		t.Fatalf("outbox: %v", w)
	}
	// Three tries, then it waits.
	deadline = time.Now().Add(5 * time.Second)
	for {
		pb.mu.Lock()
		tries := pb.tries
		pb.mu.Unlock()
		if tries >= 3 || time.Now().After(deadline) {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	time.Sleep(100 * time.Millisecond)
	if len(pb.news(id)) != 0 || len(h.n.waitingNews()) != 1 {
		t.Fatal("sent while offline")
	}
	pb.setDown(false)
	h.n.sendWaitingNews() // connected again
	if got := pb.news(id); len(got) != 1 || got[0].Result != "offline" {
		t.Fatalf("after reconnecting: %v", got)
	}
	if w := h.n.waitingNews(); len(w) != 0 {
		t.Fatalf("outbox after sending: %v", w)
	}
	h.n.sendWaitingNews()
	if got := pb.news(id); len(got) != 1 {
		t.Fatalf("sent twice: %v", got)
	}

	// Refused for good: dropped and audited.
	h.n.newsOut.send = func(*inboxv1.Message) error { return errors.Join(errors.New("c_x"), errNotContact) }
	h.send(id, "say nobody")
	h.wait(id, idle)
	deadline = time.Now().Add(5 * time.Second)
	for !strings.Contains(h.auditText(), `"session.news"`) && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	if a := h.auditText(); !strings.Contains(a, `"session.news"`) || !strings.Contains(a, `"drop"`) {
		t.Fatalf("audit: %s", a)
	}
	if w := h.n.waitingNews(); len(w) != 0 {
		t.Fatalf("a refused receipt stays: %v", w)
	}
}

// TestNewsOutboxSurvivesARestart: what waits is in the machine's store.
func TestNewsOutboxSurvivesARestart(t *testing.T) {
	dir := t.TempDir()
	n, err := Open(Config{DataDir: dir})
	if err != nil {
		t.Fatal(err)
	}
	n.newsOut.send = func(*inboxv1.Message) error { return errNotConnected }
	n.newsOut.retry = func(int) time.Duration { return time.Millisecond }
	m := &inboxv1.Message{MessageId: "msg_01jzzzzzzzzzzzzzzzzzzzzzzz", To: &inboxv1.Address{Inbox: "c_x"},
		SessionNews: &inboxv1.SessionNews{Kind: "turn_done", SessionId: "s_x"}}
	m.SentAt = timestamppb.Now()
	n.sendNews(m, "s_x")
	n.Close()
	n, err = Open(Config{DataDir: dir})
	if err != nil {
		t.Fatal(err)
	}
	defer n.Close()
	var got []string
	n.newsOut.send = func(m *inboxv1.Message) error { got = append(got, m.MessageId); return nil }
	n.sendWaitingNews()
	if len(got) != 1 || got[0] != m.MessageId {
		t.Fatalf("after a restart: %v", got)
	}
}

// TestClosingWaitsForTheReceipt (工单 #273): a machine closing stops the
// pull request lookup of a receipt under way (its git and gh hold the
// project's folder open on Windows) and waits for the receipt to be kept
// before its store closes.
func TestClosingWaitsForTheReceipt(t *testing.T) {
	h, pb := newsHarness(t)
	looking := make(chan struct{})
	var once sync.Once
	h.n.receiptPR = func(ctx context.Context, _ string) (*sessionv1.SessionPullRequest, error) {
		once.Do(func() { close(looking) })
		<-ctx.Done()
		return nil, ctx.Err()
	}
	pb.setDown(true)
	id := h.start("say done")
	select {
	case <-looking:
	case <-time.After(10 * time.Second):
		t.Fatal("no pull request lookup for the receipt")
	}
	// What Close does first, before its store closes (the harness closes
	// it at the end).
	closed := make(chan struct{})
	go func() {
		h.n.stopOnce.Do(func() { close(h.n.stopCh) })
		h.n.newsOut.close()
		close(closed)
	}()
	select {
	case <-closed:
	case <-time.After(5 * time.Second):
		t.Fatal("closing waits for the pull request lookup to time out")
	}
	if w := h.n.waitingNews(); len(w) != 1 || w[0].GetSessionNews().GetSessionId() != id {
		t.Fatalf("the receipt kept for the next start: %v", w)
	}
	if h.n.newsOut.begin() {
		t.Fatal("news work starts after the machine closed")
	}
}

// TestExpectedOutputs (工单 #274): a session started expecting files is
// checked at each turn's end: complete, or missing with those missing, in
// session get and in the receipt; one expecting nothing has no check.
func TestExpectedOutputs(t *testing.T) {
	h, pb := newsHarness(t)
	for _, bad := range [][]string{{"/etc/passwd"}, {"../outside.txt"}, {"a/../../b"}} {
		_, err := h.s.Start(context.Background(), h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "say x", ExpectedOutputs: bad})
		if connect.CodeOf(err) != connect.CodeInvalidArgument {
			t.Fatalf("expecting %q: %v", bad, err)
		}
	}
	s, err := h.s.Start(context.Background(), h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake",
		Prompt: "write out/report.md hello", ExpectedOutputs: []string{"out/report.md", " out/summary.json ", "out/report.md"}})
	if err != nil {
		t.Fatal(err)
	}
	id := s.SessionId
	if !slices.Equal(s.ExpectedOutputs, []string{"out/report.md", "out/summary.json"}) || s.OutputCheck != nil {
		t.Fatalf("as started: %v %v", s.ExpectedOutputs, s.OutputCheck)
	}
	h.wait(id, idle)
	n := pb.waitNews(t, id, 1)[0]
	oc := n.OutputCheck
	if oc == nil || oc.State != sessionv1.OutputCheck_STATE_MISSING || !slices.Equal(oc.Missing, []string{"out/summary.json"}) || oc.Turn != 1 {
		t.Fatalf("receipt's check: %v", oc)
	}
	got, err := h.s.Get(h.p, id)
	if err != nil {
		t.Fatal(err)
	}
	if got.OutputCheck == nil || got.OutputCheck.State != sessionv1.OutputCheck_STATE_MISSING || !slices.Equal(got.OutputCheck.Missing, []string{"out/summary.json"}) ||
		got.Status != idle {
		t.Fatalf("session's check (and status, unchanged): %v %v", got.OutputCheck, got.Status)
	}
	pb.mu.Lock()
	text := pb.sent[0].Text
	pb.mu.Unlock()
	if !strings.Contains(text, "1 of 2 missing: out/summary.json") {
		t.Fatalf("receipt text: %q", text)
	}

	h.send(id, "write out/summary.json {}")
	h.wait(id, idle)
	n = pb.waitNews(t, id, 2)[1]
	if oc := n.OutputCheck; oc == nil || oc.State != sessionv1.OutputCheck_STATE_COMPLETE || len(oc.Missing) != 0 || oc.Turn != 2 {
		t.Fatalf("complete: %v", oc)
	}
	if got, _ := h.s.Get(h.p, id); got.OutputCheck.GetState() != sessionv1.OutputCheck_STATE_COMPLETE {
		t.Fatalf("session's check: %v", got.OutputCheck)
	}
	if h.rec.count() != 1 {
		t.Fatalf("%d starts: a missing output must not run the session again", h.rec.count())
	}

	// Expecting nothing: no check anywhere.
	plain := h.start("say plain")
	h.wait(plain, idle)
	if n := pb.waitNews(t, plain, 1)[0]; n.OutputCheck != nil {
		t.Fatalf("receipt of a session expecting nothing: %v", n.OutputCheck)
	}
	if got, _ := h.s.Get(h.p, plain); got.OutputCheck != nil || len(got.ExpectedOutputs) != 0 {
		t.Fatalf("session expecting nothing: %v", got)
	}
}

func TestMissingOutputs(t *testing.T) {
	dir := t.TempDir()
	os.MkdirAll(filepath.Join(dir, "a"), 0o755)
	os.WriteFile(filepath.Join(dir, "a", "b.txt"), []byte("x"), 0o644)
	if got := missingOutputs(dir, []string{"a/b.txt", "a", "c.txt"}); !slices.Equal(got, []string{"c.txt"}) {
		t.Fatalf("missing: %v", got)
	}
	if got := missingOutputs("", []string{"a/b.txt"}); !slices.Equal(got, []string{"a/b.txt"}) {
		t.Fatalf("without a workspace: %v", got)
	}
}

// TestAutomationRunHistory (工单 #275): every run is a row, newest first:
// one that succeeded, one that failed, one missed (how many times), one
// skipped, with its planned time and session, and how the session's turn
// ended; a deleted session's row says so; deleting the automation drops
// its history.
func TestAutomationRunHistory(t *testing.T) {
	h, now := autoHarness(t)
	ctx := context.Background()
	a := h.enable(h.mustSave(newAutomation("hourly", "say hi", sched(machinev1.AutomationSchedule_KIND_HOURLY, 0, 15, 0))))
	loc := now.Location()
	at := func(hh, mm int) time.Time { return time.Date(2026, 11, 30, hh, mm, 0, 0, loc) }

	// 08:15, 09:15, 10:15, 11:15 went by while aided was not running.
	*now = at(11, 40)
	h.n.automationTick(ctx, *now)
	// 12:15 on time: it succeeds.
	*now = at(12, 15)
	h.n.automationTick(ctx, *now)
	ok := h.automation(a.AutomationId).LastSessionId
	h.wait(ok, idle)
	// 13:15: its prompt now fails.
	a = h.automation(a.AutomationId)
	a.Prompt = "fail no luck"
	h.mustSave(a)
	*now = at(13, 15)
	h.n.automationTick(ctx, *now)
	failed := h.automation(a.AutomationId).LastSessionId
	h.wait(failed, idle)
	// 14:15 while a slow run is at work: skipped.
	a = h.automation(a.AutomationId)
	a.Prompt = "sleep 20s"
	h.mustSave(a)
	*now = at(14, 15)
	h.n.automationTick(ctx, *now)
	slow := h.automation(a.AutomationId).LastSessionId
	h.wait(slow, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	*now = at(15, 15)
	h.n.automationTick(ctx, *now)

	runs := func() []*machinev1.AutomationRun {
		t.Helper()
		deadline := time.Now().Add(5 * time.Second)
		for {
			res, err := h.n.AutomationRuns(a.AutomationId)
			if err != nil {
				t.Fatal(err)
			}
			done := true
			for _, r := range res.Runs {
				if r.SessionId != "" && r.SessionId != slow && r.EndedAt == nil && r.Outcome == machinev1.AutomationRun_OUTCOME_STARTED {
					done = false
				}
			}
			if done || time.Now().After(deadline) {
				return res.Runs
			}
			time.Sleep(10 * time.Millisecond)
		}
	}
	rs := runs()
	if len(rs) != 5 {
		t.Fatalf("%d runs: %v", len(rs), rs)
	}
	skipped, running, bad, good, missed := rs[0], rs[1], rs[2], rs[3], rs[4]
	if missed.Outcome != machinev1.AutomationRun_OUTCOME_MISSED || missed.MissedCount != 4 || !missed.ScheduledFor.AsTime().Equal(at(8, 15)) || missed.Error == "" {
		t.Fatalf("missed: %v", missed)
	}
	if good.Outcome != machinev1.AutomationRun_OUTCOME_STARTED || good.SessionId != ok || !good.ScheduledFor.AsTime().Equal(at(12, 15)) ||
		good.EndedAt == nil || good.Failure != sessionv1.FailureKind_FAILURE_KIND_UNSPECIFIED {
		t.Fatalf("succeeded: %v", good)
	}
	if bad.SessionId != failed || bad.EndedAt == nil || bad.Failure == sessionv1.FailureKind_FAILURE_KIND_UNSPECIFIED {
		t.Fatalf("failed: %v", bad)
	}
	if running.SessionId != slow || running.EndedAt != nil {
		t.Fatalf("running: %v", running)
	}
	if skipped.Outcome != machinev1.AutomationRun_OUTCOME_SKIPPED || skipped.SessionId != slow || !skipped.ScheduledFor.AsTime().Equal(at(15, 15)) {
		t.Fatalf("skipped: %v", skipped)
	}
	// Owner's later turns in a run's session change nothing.
	h.send(ok, "fail later")
	h.wait(ok, idle)
	if r := runs()[3]; r.Failure != sessionv1.FailureKind_FAILURE_KIND_UNSPECIFIED {
		t.Fatalf("a later turn changed the run: %v", r)
	}
	h.s.Interrupt(ctx, h.p, slow)
	h.wait(slow, idle)

	// A deleted session's run says so.
	if _, err := h.s.Archive(ctx, h.p, ok); err != nil {
		t.Fatal(err)
	}
	if err := h.s.Delete(ctx, h.p, ok); err != nil {
		t.Fatal(err)
	}
	if r := runs()[3]; !r.SessionGone {
		t.Fatalf("deleted session: %v", r)
	}
	if r := runs()[2]; r.SessionGone {
		t.Fatalf("a kept session reads as gone: %v", r)
	}

	// Deleting the automation drops its history.
	if err := h.n.DeleteAutomation(a.AutomationId); err != nil {
		t.Fatal(err)
	}
	if _, err := h.n.AutomationRuns(a.AutomationId); connect.CodeOf(err) != connect.CodeNotFound {
		t.Fatalf("runs of a deleted automation: %v", err)
	}
	if runs, _ := h.n.loadRuns(a.AutomationId); len(runs) != 0 {
		t.Fatalf("history kept: %v", runs)
	}
}

func TestTrimRuns(t *testing.T) {
	now := time.Date(2026, 12, 11, 0, 0, 0, 0, time.UTC)
	var runs []*machinev1.AutomationRun
	for i := range 300 {
		runs = append(runs, &machinev1.AutomationRun{At: timestamppb.New(now.Add(-time.Duration(i) * time.Hour))})
	}
	if got := trimRuns(runs, now); len(got) != automationRunsKept {
		t.Fatalf("kept %d of 300 hourly runs", len(got))
	}
	runs = runs[:0]
	for i := range 100 {
		runs = append(runs, &machinev1.AutomationRun{At: timestamppb.New(now.Add(-time.Duration(i) * 24 * time.Hour))})
	}
	if got := trimRuns(runs, now); len(got) != 91 {
		t.Fatalf("kept %d of 100 daily runs, want 91 (90 days)", len(got))
	}
}
