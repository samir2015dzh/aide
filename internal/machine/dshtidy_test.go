package machine

import (
	"context"
	"errors"
	"slices"
	"strings"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
	"github.com/samir2015dzh/aide/internal/provider/fake"
)

// dshHarness: the harness's agent is the owner's personal agent Muse, and
// sessions run DSH (scripted).
func dshHarness(t *testing.T, dsh provider.Provider) (*harness, *postOffice) {
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{dshAgent: dsh})
	h.n.newsOut.send = (&postbox{}).send
	h.n.newsOut.retry = func(int) time.Duration { return 10 * time.Millisecond }
	h.n.grants = []*identityv1.Grant{{GrantId: "g_test", ClientId: "c_test", ClientLabel: "Muse", MachineIds: []string{"*"}}}
	po := &postOffice{states: map[string]string{}}
	h.n.acks.states = po.read
	return h, po
}

// archived runs the look for sessions read back as if d had passed, and
// tells whether id is archived.
func (h *harness) archivedAfter(id string, d time.Duration) bool {
	h.t.Helper()
	h.n.archiveReadBackDSH(context.Background(), time.Now().Add(d))
	h.s.mu.Lock()
	defer h.s.mu.Unlock()
	return h.s.live[id] == nil
}

// 工单 #317, 口径 1: a DSH session an agent dispatched is archived once the
// agent has acknowledged its last turn's receipt, and a while passed for it
// to go on; never before, in Aide and (noted for the plugin) in DSH Desktop,
// its record kept. Brought back, it stays until its next turn is read back.
func TestArchiveDSHReadBack(t *testing.T) {
	h, po := dshHarness(t, fake.Provider{})
	owner := &Principal{Kind: PrincipalOwner}
	id := h.startAgent(dshAgent, "say 做完了")
	h.wait(id, idle)
	msg := waitReceipt(t, h, id, sessionv1.ReceiptRecipient_STATE_SENT).Recipients[0].MessageId
	const later = dshArchiveAfter + time.Minute
	for _, s := range []string{"waiting", "taken", "held"} {
		po.set(msg, s)
		h.tick()
		if h.archivedAfter(id, later) {
			t.Fatalf("archived with its receipt %s", s)
		}
	}
	// The owner opens it first: the receipt is still waited for.
	if _, err := h.s.MarkSeen(context.Background(), owner, &sessionv1.MarkSessionSeenRequest{SessionId: id, Opened: true}); err != nil {
		t.Fatal(err)
	}
	po.set(msg, "handled")
	h.tick()
	if h.archivedAfter(id, time.Minute) {
		t.Fatal("archived a minute after it was read back: no time to go on")
	}
	ref := h.row(id).ProviderRef
	if !h.archivedAfter(id, later) {
		t.Fatal("not archived after its result was read back")
	}
	if v, _ := h.n.st.Get(dshArchiveKey(ref)); string(v) != "1" {
		t.Fatalf("not noted for DSH Desktop: %q", v)
	}
	if why := h.archiveReason(id); !strings.Contains(why, "by Aide") {
		t.Fatalf("archived, it says: %q", why)
	}
	if s, err := h.s.Get(owner, id); err != nil || s.Result != "做完了" {
		t.Fatalf("its record: %v %v", s, err)
	}

	// The owner brings it back: it stays, until its next turn is read back.
	if _, err := h.s.Unarchive(context.Background(), owner, id); err != nil {
		t.Fatal(err)
	}
	if h.archivedAfter(id, later) {
		t.Fatal("archived again after the owner brought it back")
	}
	h.send(id, "say 再来一轮")
	h.wait(id, idle)
	next := ""
	for deadline := time.Now().Add(10 * time.Second); next == "" && time.Now().Before(deadline); time.Sleep(10 * time.Millisecond) {
		if _, s := stateOf(t, h, id); s.Receipt.GetTurn() == 2 && s.Receipt.Recipients[0].State == sessionv1.ReceiptRecipient_STATE_SENT {
			next = s.Receipt.Recipients[0].MessageId
		}
	}
	if h.archivedAfter(id, later) {
		t.Fatal("archived on the turn before's receipt")
	}
	po.set(next, "handled")
	h.tick()
	if !h.archivedAfter(id, later) {
		t.Fatal("not archived after its next turn was read back")
	}
}

// A result longer than its receipt carries is read back only once the agent
// fetched it whole; an interrupted turn's receipt counts.
func TestArchiveDSHLongAndInterrupted(t *testing.T) {
	h, po := dshHarness(t, fake.Provider{})
	const later = dshArchiveAfter + time.Minute
	handled := func(id string) {
		t.Helper()
		po.set(waitReceipt(t, h, id, sessionv1.ReceiptRecipient_STATE_SENT).Recipients[0].MessageId, "handled")
		h.tick()
	}

	long := h.startAgent(dshAgent, "say "+strings.Repeat("长", newsResultChars+1))
	h.wait(long, idle)
	// waitReceipt reads the session as the agent: start from no such read.
	handled(long)
	h.s.editMeta(long, func(m *sessionMeta) bool { m.ResultRead = nil; return true })
	h.s.Get(&Principal{Kind: PrincipalOwner}, long)
	h.s.Get(&Principal{Kind: PrincipalClient, ClientID: "c_other", Grant: h.p.Grant}, long)
	if h.archivedAfter(long, later) {
		t.Fatal("archived with only the start of its result read by the agent that asked")
	}
	if _, err := h.s.Get(h.p, long); err != nil {
		t.Fatal(err)
	}
	if !h.archivedAfter(long, later) {
		t.Fatal("not archived with its whole result read")
	}

	cut := h.startAgent(dshAgent, "hang")
	h.wait(cut, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	if _, err := h.s.Interrupt(context.Background(), h.p, cut); err != nil {
		t.Fatal(err)
	}
	h.wait(cut, idle)
	if h.archivedAfter(cut, later) {
		t.Fatal("archived before its receipt was acknowledged")
	}
	handled(cut)
	if s := h.row(cut); s.Seen.GetTurns() != 0 {
		t.Fatalf("an interrupted turn counted as seen by the owner: %v", s.Seen)
	}
	if !h.archivedAfter(cut, later) {
		t.Fatal("an interrupted one whose receipt was acknowledged is not archived")
	}
}

// What stays in the list: one the owner started, one of another agent's,
// one whose turn failed, one the owner pinned or has a draft in, one with
// work left, and one at work again.
func TestArchiveDSHReadBackNot(t *testing.T) {
	h, po := dshHarness(t, fake.Provider{})
	owner := &Principal{Kind: PrincipalOwner}
	const later = dshArchiveAfter + time.Minute
	started := func(agent, prompt string) string {
		id := h.startAgent(agent, prompt)
		h.wait(id, idle)
		po.set(waitReceipt(t, h, id, sessionv1.ReceiptRecipient_STATE_SENT).Recipients[0].MessageId, "handled")
		h.tick()
		return id
	}
	own, err := h.s.Start(context.Background(), owner, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: dshAgent, Prompt: "say 我自己的"})
	if err != nil {
		t.Fatal(err)
	}
	waitIdle(h, own.SessionId)
	keep := map[string]string{
		"the owner's":     own.SessionId,
		"another agent's": started("fake", "say 好了"),
		"failed":          started(dshAgent, "fail 出错了"),
	}
	for what, f := range map[string]func(*sessionMeta){
		"pinned":     func(m *sessionMeta) { m.Pinned = true },
		"with draft": func(m *sessionMeta) { m.Draft = &draftMeta{Text: "x"} },
		"unfinished": func(m *sessionMeta) { m.Unfinished = &unfinishedMeta{Turn: 1} },
	} {
		id := started(dshAgent, "say 好了")
		h.s.editMeta(id, func(m *sessionMeta) bool { f(m); return true })
		keep[what] = id
	}
	waiting := started(dshAgent, "say 好了")
	l := h.s.live[waiting]
	l.mu.Lock()
	l.pending = message{text: "还没发出去"}
	l.mu.Unlock()
	keep["with a message to send"] = waiting
	busy := started(dshAgent, "say 好了")
	h.send(busy, "hang")
	h.wait(busy, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	keep["at work again"] = busy
	for what, id := range keep {
		if h.archivedAfter(id, later) {
			t.Errorf("archived: %s", what)
		}
	}
}

// 工单 #317, 口径 2: each DSH session Aide makes is noted before DSH makes
// it, also when its start fails; the plugin is asked to delete them, and
// refuses one that got a message. Only ids Aide made are ever asked about.
func TestDiscardDSHShells(t *testing.T) {
	home := t.TempDir()
	t.Setenv("DSH_HOME", home)
	fb := startFakeBridge(t, home)
	bad := &failsToStart{}
	h, _ := dshHarness(t, bad)
	ctx := context.Background()
	notes := func() []string {
		kv, err := h.n.st.WithPrefix(dshShellPrefix)
		if err != nil {
			t.Fatal(err)
		}
		var out []string
		for k := range kv {
			out = append(out, strings.TrimPrefix(k, dshShellPrefix))
		}
		slices.Sort(out)
		return out
	}

	// A start that fails after DSH made the session leaves its id noted.
	id := h.startAgent(dshAgent, "say 好")
	waitIdle(h, id)
	if got := notes(); len(got) == 0 || !slices.Contains(got, dshnative.SessionID(bad.ref)) {
		t.Fatalf("noted %v, want session-%s", got, bad.ref)
	}
	for _, k := range notes() {
		h.n.st.Delete(dshShellPrefix + k)
	}

	// One from before there were notes; one a session of Aide's still has.
	h.n.st.Set(dshShellsNoted, nil)
	h.n.st.Delete(dshShellsNoted)
	l := h.s.live[id]
	l.mu.Lock()
	l.row.ProviderRef = "r_old"
	l.mu.Unlock()
	h.s.storeRow(l, false)
	if err := h.s.w.sync(writeOp{}); err != nil {
		t.Fatal(err)
	}
	old := []byte("1000")
	for _, ref := range []string{"r_used", "r_busy", "r_gone"} {
		h.n.st.Set(dshShellPrefix+ref, old)
	}
	h.s.noteDSHShell(dshAgent, "r_new", true) // on its way: DSH doesn't have it yet
	h.s.noteDSHShell("claude", "r_claude", true)
	fb.discErr = map[string]string{"r_used": "used", "r_busy": "busy", "r_gone": "not-found", "r_new": "not-found"}

	dial := func() *dshnative.Bridge {
		b, err := dshnative.DialBridge(ctx, home)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { b.Close() })
		return b
	}
	var a dshAttacher
	h.n.discardDSHShells(ctx, dial(), &a) // an older plugin
	if len(fb.discarded) != 0 || len(notes()) != 4 {
		t.Fatalf("an older plugin: asked %v, notes %v", fb.discarded, notes())
	}
	fb.features = append(fb.features, "discard")
	b := dial()
	h.n.discardDSHShells(ctx, b, &a)
	if want := []string{"r_old"}; !slices.Equal(fb.discarded, want) {
		t.Fatalf("deleted %v, want %v", fb.discarded, want)
	}
	if got, want := notes(), []string{"r_busy", "r_new"}; !slices.Equal(got, want) {
		t.Fatalf("left %v, want %v", got, want)
	}
	if ref := h.row(id).ProviderRef; ref != "" {
		t.Fatalf("the session goes on in the deleted DSH session %q", ref)
	}
	if v, _ := h.n.st.Get(dshAttachedKey("r_old")); v == nil {
		t.Fatal("a deleted session would be given its place in the sidebar again")
	}

	// DSH Desktop restarted: it has it open no more.
	fb.mu.Lock()
	delete(fb.discErr, "r_busy")
	fb.mu.Unlock()
	h.n.discardDSHShells(ctx, b, &a)
	if len(fb.discarded) != 1 {
		t.Fatalf("asked before the minute: %v", fb.discarded)
	}
	a.discardLater = nil
	h.n.discardDSHShells(ctx, b, &a)
	if !slices.Contains(fb.discarded, "r_busy") || !slices.Equal(notes(), []string{"r_new"}) {
		t.Fatalf("deleted %v, left %v", fb.discarded, notes())
	}
}

// waitIdle waits until nothing runs in the session, whoever may see it.
func waitIdle(h *harness, id string) {
	h.t.Helper()
	for deadline := time.Now().Add(10 * time.Second); turnBusy(h.row(id).Status); time.Sleep(10 * time.Millisecond) {
		if time.Now().After(deadline) {
			h.t.Fatalf("still at work: %v", h.row(id).Status)
		}
	}
}

// failsToStart is DSH making a session under the id it is given, whose
// start then fails.
type failsToStart struct {
	fake.Provider
	ref string
}

func (f *failsToStart) Start(_ context.Context, spec provider.StartSpec) (provider.Session, error) {
	f.ref = spec.NewRef
	return nil, errors.New("model not offered")
}
