package machine

import (
	"context"
	"errors"
	"strings"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// newsHarnessWith is newsHarness with limits of its own.
func newsHarnessWith(t *testing.T, lim Limits) (*harness, *postbox) {
	h := newHarness(t, lim)
	pb := &postbox{}
	h.n.newsOut.send = pb.send
	h.n.newsOut.retry = func(int) time.Duration { return 10 * time.Millisecond }
	h.n.receiptPR = func(context.Context, string) (*sessionv1.SessionPullRequest, error) {
		return &sessionv1.SessionPullRequest{Repo: "acme/widgets", Url: "https://github.com/acme/widgets/pull/7", Number: 7}, nil
	}
	return h, pb
}

func reasonKinds(u *sessionv1.TurnUnfinished) []sessionv1.UnfinishedReason_Kind {
	var out []sessionv1.UnfinishedReason_Kind
	for _, r := range u.GetReasons() {
		out = append(out, r.Kind)
	}
	return out
}

// sentText is the text of the news message the post office has for
// session id at index i.
func (p *postbox) sentText(id string, i int) string {
	p.mu.Lock()
	defer p.mu.Unlock()
	for _, m := range p.sent {
		if m.GetSessionNews().GetSessionId() == id {
			if i == 0 {
				return m.Text
			}
			i--
		}
	}
	return ""
}

// waitReceipt waits for the session's receipt record to say state for
// all its recipients.
func waitReceipt(t *testing.T, h *harness, id string, state sessionv1.ReceiptRecipient_State) *sessionv1.ReceiptDelivery {
	t.Helper()
	deadline := time.Now().Add(10 * time.Second)
	for {
		s, err := h.s.Get(h.p, id)
		if err != nil {
			t.Fatal(err)
		}
		r := s.Receipt
		ok := r != nil && len(r.Recipients) > 0
		for _, x := range r.GetRecipients() {
			ok = ok && x.State == state
		}
		if ok {
			return r
		}
		if time.Now().After(deadline) {
			t.Fatalf("receipt never %v: %v", state, r)
		}
		time.Sleep(10 * time.Millisecond)
	}
}

// TestUnfinishedTurnReceipt (工单 #277, the 点检 #18 case): a session that
// ends its turn with work still running in the background, and says so,
// writes its dispatcher a receipt that is not one of work done; the turn
// it begins by itself when the work ends writes one of work done.
func TestUnfinishedTurnReceipt(t *testing.T) {
	h, pb := newsHarnessWith(t, DefaultLimits())
	id := h.start("say 采集端与主系统两个分支任务还在跑，待收拢后跑验证、开成对 PR。\nbackground 800ms 采集端分支任务")
	h.wait(id, idle)
	n := pb.waitNews(t, id, 1)[0]
	if n.Kind != "turn_unfinished" || n.Turn != 1 {
		t.Fatalf("receipt of a turn whose work goes on: %v", n)
	}
	kinds := reasonKinds(n.Unfinished)
	if len(kinds) != 2 || kinds[0] != sessionv1.UnfinishedReason_KIND_BACKGROUND || kinds[1] != sessionv1.UnfinishedReason_KIND_SAYS_UNFINISHED {
		t.Fatalf("why: %v", n.Unfinished)
	}
	if d := n.Unfinished.Reasons[0].Detail; d != "采集端分支任务" {
		t.Fatalf("background detail: %q", d)
	}
	if d := n.Unfinished.Reasons[1].Detail; !strings.Contains(d, "还在跑") {
		t.Fatalf("its words: %q", d)
	}
	text := pb.sentText(id, 0)
	if !strings.HasPrefix(text, "Turn 1 of session "+id+" ended, but its work is NOT finished:") || !strings.Contains(text, "采集端分支任务") {
		t.Fatalf("receipt text: %q", text)
	}
	r := waitReceipt(t, h, id, sessionv1.ReceiptRecipient_STATE_SENT)
	if r.Turn != 1 || r.Kind != "turn_unfinished" || r.Recipients[0].Inbox != "c_test" || r.Recipients[0].MessageId == "" {
		t.Fatalf("receipt record: %v", r)
	}
	s, _ := h.s.Get(h.p, id)
	if s.Unfinished == nil || s.Unfinished.Turn != 1 || len(s.Unfinished.Reasons) != 2 {
		t.Fatalf("session's unfinished: %v", s.Unfinished)
	}

	// The work ends; the turn it began by itself is done.
	h.waitFor(id, "the woken turn's end", func(e *sessionv1.SessionEvent) bool { return e.GetTurnCompleted().GetTurn() == 2 })
	h.wait(id, idle)
	n = pb.waitNews(t, id, 2)[1]
	if n.Kind != "turn_done" || n.Turn != 2 || n.Unfinished != nil {
		t.Fatalf("receipt of the woken turn: %v", n)
	}
	deadline := time.Now().Add(5 * time.Second)
	for {
		s, _ = h.s.Get(h.p, id)
		if s.Unfinished == nil && s.Receipt.GetTurn() == 2 || time.Now().After(deadline) {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	if s.Unfinished != nil || s.Receipt.GetTurn() != 2 || s.Receipt.GetKind() != "turn_done" {
		t.Fatalf("after work done: %v %v", s.Unfinished, s.Receipt)
	}
}

// TestDoneTurnReceiptUnchanged (工单 #277): a turn done is still
// "turn_done", with no unfinished, and the session keeps that its receipt
// was sent.
func TestDoneTurnReceiptUnchanged(t *testing.T) {
	h, pb := newsHarness(t)
	id := h.start("say all done: tests pass, PR opened")
	h.wait(id, idle)
	n := pb.waitNews(t, id, 1)[0]
	if n.Kind != "turn_done" || n.Unfinished != nil {
		t.Fatalf("a turn done: %v", n)
	}
	waitReceipt(t, h, id, sessionv1.ReceiptRecipient_STATE_SENT)
	if s, _ := h.s.Get(h.p, id); s.Unfinished != nil {
		t.Fatalf("unfinished: %v", s.Unfinished)
	}
}

// TestBackgroundStoppedIsWritten (工单 #277): work left in the background
// that stops with the process will never wake the session: its
// dispatcher is written, and the session says its work is not done.
func TestBackgroundStoppedIsWritten(t *testing.T) {
	lim := DefaultLimits()
	lim.IdleProcessTTL, lim.BackgroundProcessTTL = 50*time.Millisecond, 300*time.Millisecond
	h, pb := newsHarnessWith(t, lim)
	id := h.start("say set the check up\nbackground 1h verify at 21:00")
	h.wait(id, idle)
	got := pb.waitNews(t, id, 2)
	if got[0].Kind != "turn_unfinished" || got[1].Kind != "background_stopped" {
		t.Fatalf("news: %v", got)
	}
	u := got[1].Unfinished
	if len(u.GetReasons()) != 1 || u.Reasons[0].Kind != sessionv1.UnfinishedReason_KIND_BACKGROUND_STOPPED || u.Reasons[0].Detail != "verify at 21:00" || u.Turn != 1 {
		t.Fatalf("why: %v", u)
	}
	if text := pb.sentText(id, 1); !strings.Contains(text, "will not go on by itself") || !strings.Contains(text, "aide message send --to "+id) {
		t.Fatalf("text: %q", text)
	}
	deadline := time.Now().Add(5 * time.Second)
	var s *sessionv1.Session
	for {
		s, _ = h.s.Get(h.p, id)
		if len(s.Unfinished.GetReasons()) == 1 || time.Now().After(deadline) {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	if k := reasonKinds(s.Unfinished); len(k) != 1 || k[0] != sessionv1.UnfinishedReason_KIND_BACKGROUND_STOPPED {
		t.Fatalf("session's unfinished: %v", s.Unfinished)
	}
}

// TestExpectPullRequest (工单 #277): a session started expecting a pull
// request whose branch has none ends its turn unfinished; with one, done.
func TestExpectPullRequest(t *testing.T) {
	h, pb := newsHarness(t)
	pr := &sessionv1.SessionPullRequest{Repo: "acme/widgets", None: true}
	h.n.receiptPR = func(context.Context, string) (*sessionv1.SessionPullRequest, error) { return pr, nil }
	s, err := h.s.Start(context.Background(), h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "say pushed", ExpectPullRequest: true})
	if err != nil {
		t.Fatal(err)
	}
	if !s.ExpectPullRequest {
		t.Fatal("not kept as started")
	}
	id := s.SessionId
	h.wait(id, idle)
	n := pb.waitNews(t, id, 1)[0]
	if k := reasonKinds(n.Unfinished); n.Kind != "turn_unfinished" || len(k) != 1 || k[0] != sessionv1.UnfinishedReason_KIND_NO_PULL_REQUEST || n.Unfinished.Reasons[0].Detail != n.Branch {
		t.Fatalf("no pull request: %v", n)
	}
	pr = &sessionv1.SessionPullRequest{Repo: "acme/widgets", Url: "https://github.com/acme/widgets/pull/9", Number: 9}
	h.send(id, "say opened")
	h.wait(id, idle)
	if n := pb.waitNews(t, id, 2)[1]; n.Kind != "turn_done" || n.PullRequestUrl == "" {
		t.Fatalf("with a pull request: %v", n)
	}
}

// TestReceiptFollowsTheAgent (工单 #277, the receipt that never reached
// the dispatcher): the agent that started the session connected again
// (a new MCP connection: a client of its own, the old one revoked); its
// receipt goes to the new client, and the session says so. One that can
// go nowhere is dropped, and the session says that too.
func TestReceiptFollowsTheAgent(t *testing.T) {
	h, pb := newsHarness(t)
	id := h.start("say first")
	h.wait(id, idle)
	pb.waitNews(t, id, 1)

	// It connects again: the old client is no contact any more.
	h.n.mu.Lock()
	h.n.grants = []*identityv1.Grant{{GrantId: "g_new", ClientId: "c_new", MachineIds: []string{"*"}, ReplacesClientIds: []string{"c_test"}}}
	h.n.mu.Unlock()
	contacts := func(m *inboxv1.Message) error {
		if m.GetTo().GetInbox() != "c_new" {
			return errors.Join(errors.New(m.GetTo().GetInbox()), errNotContact)
		}
		return pb.send(m)
	}
	h.n.newsOut.send = contacts
	h.s.Send(context.Background(), h.p, id, "say second", nil)
	h.wait(id, idle)
	n := pb.waitNews(t, id, 2)[1]
	if n.Turn != 2 {
		t.Fatalf("second receipt: %v", n)
	}
	pb.mu.Lock()
	to := pb.sent[len(pb.sent)-1].To.Inbox
	pb.mu.Unlock()
	if to != "c_new" {
		t.Fatalf("written to %s", to)
	}
	r := waitReceipt(t, h, id, sessionv1.ReceiptRecipient_STATE_SENT)
	if x := r.Recipients[0]; x.Inbox != "c_new" || x.RedirectedFrom != "c_test" || r.Turn != 2 {
		t.Fatalf("receipt record: %v", r)
	}

	// Waiting in the outbox for the old client (written before the grant
	// came): sent to the new one once it can be.
	m := &inboxv1.Message{MessageId: "msg_01jyyyyyyyyyyyyyyyyyyyyyyy", To: &inboxv1.Address{Inbox: "c_test"},
		SessionNews: &inboxv1.SessionNews{Kind: "turn_done", SessionId: "s_gone"}}
	m.SentAt = r.Recipients[0].At
	h.n.keepNews(m)
	h.n.sendWaitingNews()
	if w := h.n.waitingNews(); len(w) != 0 {
		t.Fatalf("still waiting: %v", w)
	}

	// Nowhere to go: dropped, and the session says why.
	h.n.mu.Lock()
	h.n.grants = nil
	h.n.mu.Unlock()
	h.s.Send(context.Background(), h.p, id, "say third", nil)
	h.wait(id, idle)
	r = waitReceipt(t, h, id, sessionv1.ReceiptRecipient_STATE_DROPPED)
	if x := r.Recipients[0]; r.Turn != 3 || !strings.Contains(x.Reason, "not among the owner's contacts") {
		t.Fatalf("dropped: %v", r)
	}
}

// TestReceiptWaitingIsShown (工单 #277): a receipt the post office can't
// take yet is waiting on the machine, and the session says so; once
// delivered, sent.
func TestReceiptWaitingIsShown(t *testing.T) {
	h, pb := newsHarness(t)
	pb.setDown(true)
	id := h.start("say offline")
	h.wait(id, idle)
	// Waiting from when it is written; after its three tries, saying why.
	r := waitReceipt(t, h, id, sessionv1.ReceiptRecipient_STATE_WAITING)
	deadline := time.Now().Add(10 * time.Second)
	for !strings.Contains(r.Recipients[0].Reason, "can't be reached") && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
		r = waitReceipt(t, h, id, sessionv1.ReceiptRecipient_STATE_WAITING)
	}
	if !strings.Contains(r.Recipients[0].Reason, "can't be reached") {
		t.Fatalf("waiting: %v", r)
	}
	pb.setDown(false)
	h.n.sendWaitingNews()
	waitReceipt(t, h, id, sessionv1.ReceiptRecipient_STATE_SENT)
}

// TestSaysUnfinished: the words of a reply that say its work goes on,
// and those that only seem to.
func TestSaysUnfinished(t *testing.T) {
	for _, c := range []struct {
		reply string
		says  bool
	}{
		{"采集端与主系统两个分支任务还在跑，待收拢后跑验证、开成对 PR。", true},
		{"已派出两个子任务，等它们跑完后再合并。", true},
		{"测试还没跑完，稍后再汇报结果。", true},
		{"PR 尚未开，分支已推送。", true},
		{"The two branch agents are still running; I'll open the PRs once they finish.", true},
		{"Waiting for the build to finish before I verify.", true},
		{"The migration is running in the background.", true},
		{"All done. Tests pass, PR #12 is open.", false},
		{"全部完成：测试通过，已开 PR。", false},
		{"没有还在跑的任务，全部收拢完毕。", false},
		{"No task is still running.", false},
		{"Nothing is still in progress; all merged.", false},
		{"", false},
	} {
		got := saysUnfinished(c.reply)
		if (got != "") != c.says {
			t.Errorf("%q: says %q", c.reply, got)
		}
	}
	long := strings.Repeat("前文。", 3000) + "最后：子任务还在跑。"
	if got := saysUnfinished(long); got != "最后：子任务还在跑。" {
		t.Errorf("the end of a long reply: %q", got)
	}
}
