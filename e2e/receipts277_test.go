package e2e

import (
	"encoding/json"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// TestUnfinishedTurnReceipt (工单 #277): the 点检 #18 case, real aided,
// relay and CLI. An agent starts a session under a name; the session
// leaves work running in the background, says its work goes on, and ends
// its turn. The receipt reaches the agent's inbox under that name, of a
// kind of its own ("turn_unfinished", saying why), and a list under no
// name says one waits for that name, instead of nothing; session get
// keeps why the work is not done and that the receipt was sent. The turn
// the session begins by itself as the work ends writes a receipt of work
// done, and the session's unfinished goes.
func TestUnfinishedTurnReceipt(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	const as = "muse"
	s, r := w.startSession(30*time.Second, "--as", as, "--prompt",
		"say 采集端与主系统两个分支任务还在跑，待收拢后跑验证、开成对 PR。\nbackground 12s 采集端分支任务")
	if s.SessionID == "" {
		t.Fatalf("start: %+v", r)
	}
	type unfinished struct {
		Turn    int `json:"turn"`
		Reasons []struct {
			Kind   string `json:"kind"`
			Detail string `json:"detail"`
		} `json:"reasons"`
	}
	type listDoc struct {
		OK       bool `json:"ok"`
		Messages []struct {
			ID   string `json:"id"`
			To   string `json:"to"`
			Text string `json:"text"`
			News *struct {
				Kind       string      `json:"kind"`
				SessionID  string      `json:"session_id"`
				Turn       int         `json:"turn"`
				Unfinished *unfinished `json:"unfinished"`
			} `json:"news"`
		} `json:"messages"`
		Elsewhere []struct {
			As      string `json:"as"`
			Waiting int    `json:"waiting"`
		} `json:"elsewhere"`
	}
	list := func(args ...string) listDoc {
		t.Helper()
		var l listDoc
		r := w.cli(30*time.Second, append([]string{"message", "list", "-o", "json"}, args...)...)
		if err := json.Unmarshal([]byte(r.stdout), &l); err != nil || !l.OK {
			t.Fatalf("message list %v: %+v", args, r)
		}
		return l
	}

	// Under no name: nothing for the agent itself, but one waits for "muse".
	var bare listDoc
	eventually(t, 60*time.Second, "the receipt waiting for the name", func() bool {
		bare = list()
		return len(bare.Elsewhere) == 1
	})
	if len(bare.Messages) != 0 || bare.Elsewhere[0].As != as || bare.Elsewhere[0].Waiting != 1 {
		t.Fatalf("under no name: %+v", bare)
	}
	if r := w.cli(30*time.Second, "message", "list"); !strings.Contains(r.stdout, `1 more wait for your name "muse": list them with --as muse.`) {
		t.Fatalf("text view under no name: %s", r.stdout)
	}

	l := list("--as", as)
	if len(l.Messages) != 1 {
		t.Fatalf("under the name: %+v", l)
	}
	m := l.Messages[0]
	if m.News == nil || m.News.Kind != "turn_unfinished" || m.News.SessionID != s.SessionID || m.News.Turn != 1 || m.News.Unfinished == nil {
		t.Fatalf("the receipt: %+v", m)
	}
	if u := m.News.Unfinished; len(u.Reasons) != 2 || u.Reasons[0].Kind != "background" || u.Reasons[0].Detail != "采集端分支任务" ||
		u.Reasons[1].Kind != "says_unfinished" || !strings.Contains(u.Reasons[1].Detail, "还在跑") {
		t.Fatalf("why: %+v", u)
	}
	if !strings.Contains(m.Text, "ended, but its work is NOT finished") {
		t.Fatalf("text: %q", m.Text)
	}

	type got struct {
		Status     string      `json:"status"`
		Turns      int         `json:"turns"`
		Unfinished *unfinished `json:"unfinished"`
		Receipt    *struct {
			Turn       int    `json:"turn"`
			Kind       string `json:"kind"`
			Recipients []struct {
				Inbox, As, State string
			} `json:"recipients"`
		} `json:"receipt"`
	}
	var g got
	get := func() got {
		t.Helper()
		var g got
		if err := unmarshalSession(w.cli(30*time.Second, "session", "get", s.SessionID, "-o", "json").stdout, &g); err != nil {
			t.Fatal(err)
		}
		return g
	}
	// The receipt is read before it is acknowledged, when it can only be on
	// its way or sent: once it is, the machine makes it handled whenever it
	// next asks the post office (receiptack.go), at any moment (工单 #301).
	state := func(turn int, want string) func() bool {
		return func() bool {
			g = get()
			return g.Receipt != nil && g.Receipt.Turn == turn && len(g.Receipt.Recipients) == 1 && g.Receipt.Recipients[0].State == want
		}
	}
	eventually(t, 10*time.Second, "the receipt sent", state(1, "sent"))
	if g.Unfinished == nil || g.Unfinished.Turn != 1 || len(g.Unfinished.Reasons) != 2 {
		t.Fatalf("session get, unfinished: %+v", g)
	}
	if g.Receipt.Kind != "turn_unfinished" || g.Receipt.Recipients[0].As != as || !strings.HasPrefix(g.Receipt.Recipients[0].Inbox, "c_") {
		t.Fatalf("session get, receipt: %+v", g.Receipt)
	}
	w.cli(30*time.Second, "--as", as, "message", "ack", m.ID)

	// The work ends: the session goes on by itself, and that turn is done.
	eventually(t, 60*time.Second, "the woken turn's receipt", func() bool {
		l = list("--as", as)
		return len(l.Messages) == 1
	})
	if n := l.Messages[0].News; n == nil || n.Kind != "turn_done" || n.Turn != 2 || n.Unfinished != nil {
		t.Fatalf("the woken turn's receipt: %+v", l.Messages[0])
	}
	eventually(t, 30*time.Second, "the woken turn's receipt sent", state(2, "sent"))
	if g.Unfinished != nil || g.Receipt.Kind != "turn_done" {
		t.Fatalf("after the work ended: %+v", g)
	}
	// Acknowledged, it ends handled, and stays the receipt of work done.
	w.cli(30*time.Second, "--as", as, "message", "ack", l.Messages[0].ID)
	eventually(t, 60*time.Second, "the woken turn's receipt handled", state(2, "handled"))
	if g.Unfinished != nil || g.Receipt.Kind != "turn_done" {
		t.Fatalf("after it was acknowledged: %+v", g)
	}
}
