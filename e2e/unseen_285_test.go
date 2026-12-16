package e2e

import (
	"context"
	"encoding/json"
	"net/http"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/local/v1/localv1connect"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/sessionstate"
)

// ownerSession is a session as the owner's app reads it (aided asking its
// machine).
func ownerSession285(t *testing.T, w *ownerMac, id string) *sessionv1.Session {
	t.Helper()
	res, err := w.app.client.ListSessions(context.Background(), &localv1.ListSessionsRequest{})
	if err != nil {
		t.Fatal(err)
	}
	for _, s := range res.Sessions {
		if s.SessionId == id {
			return s
		}
	}
	t.Fatalf("session %s not listed", id)
	return nil
}

func ownerState285(t *testing.T, w *ownerMac, id string) sessionv1.SessionState {
	return sessionstate.StateOf(ownerSession285(t, w, id))
}

// 工单 #285 ①, end to end with real binaries: a session the owner's
// personal agent (Muse, connected through the MCP gateway) started ends
// its turn; its receipt goes to Muse's inbox, and the owner's app shows a
// new result not opened. Muse lists it (taken): still not opened, nobody
// reported it. Muse acknowledges it handled (message_ack): within moments
// the owner's app shows it done, its receipt read and reported. Held for
// the owner instead (held=true), it stays a new result; so does a session
// the owner started, which no agent reports.
func TestUnseenClearedByAgentAck285(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	ctx := context.Background()
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	w.relay.stop()
	w.relayArgs = append(w.relayArgs, "--mcp")
	w.startRelay()
	// The Mac comes back to the restarted relay on its own time: the sessions below start on it, which the relay
	// refuses while it is not back ("no project "demo" on the machines online now; offline: owner-mac").
	eventually(t, 60*time.Second, "the Mac back online", func() bool {
		return !strings.Contains(w.cli(30*time.Second, "project", "list").stdout, "offline")
	})

	app := newOAuthApp(t, mcpAddress(t, w.app), "Muse")
	token := app.finish(app.connect(app.authorize())).Access
	muse, err := mcp.NewClient(&mcp.Implementation{Name: "Muse", Version: "1"}, nil).Connect(ctx, &mcp.StreamableClientTransport{Endpoint: app.resource,
		HTTPClient: &http.Client{Transport: &bearer{token: token, next: http.DefaultTransport}}}, nil)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { muse.Close() })
	slowly(t, 40*time.Second, "Muse among the contacts, with an inbox", func() bool {
		d := callTool(t, muse, "message_contacts", nil)
		return d.OK && strings.Contains(string(d.raw), `"kind":"mcp"`) && !strings.Contains(string(d.raw), `"has_inbox":false`)
	})
	list := func() messageList {
		t.Helper()
		var l messageList
		d := callTool(t, muse, "message_list", nil)
		json.Unmarshal(d.raw, &l)
		if !d.OK {
			t.Fatalf("message_list: %s", d.raw)
		}
		return l
	}
	// receipt has Muse start a session and take (list) its receipt.
	receipt := func(prompt string) messageDoc {
		t.Helper()
		if d := callTool(t, muse, "session_start", map[string]any{"project": "demo", "prompt": prompt}); !d.OK {
			t.Fatalf("session_start: %s", d.raw)
		}
		var got messageDoc
		eventually(t, time.Minute, "the session's receipt in Muse's inbox", func() bool {
			for _, m := range list().Messages {
				if m.News != nil && m.News.Kind == "turn_done" {
					got = m
					return true
				}
			}
			return false
		})
		return got
	}
	ack := func(id string, held bool) {
		t.Helper()
		args := map[string]any{"message_id": []string{id}}
		if held {
			args["held"] = true
		}
		if d := callTool(t, muse, "message_ack", args); !d.OK {
			t.Fatalf("message_ack: %s", d.raw)
		}
	}

	m := receipt("say 合并链跑完了")
	id := m.News.SessionID
	if st := ownerState285(t, w, id); st != sessionv1.SessionState_SESSION_STATE_DONE_UNSEEN {
		t.Fatalf("a finished turn nobody opened or reported: %v", st)
	}
	// Taken, not acknowledged: still new to the owner, past the machine's
	// first looks at the post office (every 10 s).
	time.Sleep(22 * time.Second)
	if st := ownerState285(t, w, id); st != sessionv1.SessionState_SESSION_STATE_DONE_UNSEEN {
		t.Fatalf("only taken by Muse: %v", st)
	}
	acked := time.Now()
	ack(m.ID, false)
	eventually(t, 30*time.Second, "the turn seen once Muse acknowledged its receipt", func() bool {
		return ownerState285(t, w, id) == sessionv1.SessionState_SESSION_STATE_DONE
	})
	took := time.Since(acked)
	s := ownerSession285(t, w, id)
	if s.Seen.GetTurns() != 1 || len(s.Receipt.GetRecipients()) != 1 || s.Receipt.Recipients[0].State != sessionv1.ReceiptRecipient_STATE_HANDLED {
		t.Fatalf("seen %v, receipt %v", s.Seen, s.Receipt)
	}
	t.Logf("acceptance ①: Muse's acknowledgement cleared the new result %v after it was made", took.Round(time.Millisecond))

	// Held for the owner: Muse did not report it, the owner is still to see it.
	held := receipt("say 这条留给主人看")
	ack(held.ID, true)
	time.Sleep(22 * time.Second)
	if st := ownerState285(t, w, held.News.SessionID); st != sessionv1.SessionState_SESSION_STATE_DONE_UNSEEN {
		t.Fatalf("held for the owner: %v", st)
	}

	// The owner's own session: no agent reports it.
	mine, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{MachineId: w.machineID(),
		Session: &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "claude", Prompt: "say 主人自己的"}})
	if err != nil {
		t.Fatal(err)
	}
	eventually(t, time.Minute, "the owner's session done", func() bool {
		return ownerSession285(t, w, mine.Session.SessionId).Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE
	})
	if st := ownerState285(t, w, mine.Session.SessionId); st != sessionv1.SessionState_SESSION_STATE_DONE_UNSEEN {
		t.Fatalf("the owner's own session: %v", st)
	}
}

// heldScreen holds the sessions a screen follows through LocalService.
// Watch, keeping the later of two states as the apps decided before 工单
// #285 (@aide/core isLaterState: by last event, then updated_at; nothing
// kept of what was seen from an earlier one): what the machine's side of
// the fix alone must hold up against.
type heldScreen struct {
	mu       sync.Mutex
	sessions map[string]*sessionv1.Session
}

func (h *heldScreen) follow(ctx context.Context, t *testing.T, client localv1connect.LocalServiceClient) {
	stream, err := client.Watch(ctx, &localv1.WatchRequest{})
	if err != nil {
		t.Fatal(err)
	}
	go func() {
		for stream.Receive() {
			h.mu.Lock()
			for _, x := range stream.Msg().Sessions {
				old := h.sessions[x.SessionId]
				if old == nil {
					h.sessions[x.SessionId] = x
					continue
				}
				eo, en := old.GetProgress().GetLastEventSeq(), x.GetProgress().GetLastEventSeq()
				if en > eo || en == eo && !x.UpdatedAt.AsTime().Before(old.UpdatedAt.AsTime()) {
					h.sessions[x.SessionId] = x
				}
			}
			h.mu.Unlock()
		}
	}()
}

func (h *heldScreen) state(id string) sessionv1.SessionState {
	h.mu.Lock()
	defer h.mu.Unlock()
	if s := h.sessions[id]; s != nil {
		return sessionstate.StateOf(s)
	}
	return sessionv1.SessionState_SESSION_STATE_UNSPECIFIED
}

// 工单 #285 ②, the sample's case end to end: a session whose turns ended
// one after another (as DSH's #279 one) shows as a new result; aided
// restarts (its machine with it) while the app stays open, holding the
// session as it was; the owner opens it once. Before the fix the app kept
// what it held, the session read back after the restart being a moment
// "earlier" (its updated_at back from the store in whole seconds, its last
// event from the last stored row), and dropped the opened state for the
// same reason: the result stayed new however often it was opened, until
// the app restarted. Now it is done at once, and stays so.
func TestUnseenOpenedAfterRestart285(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	s, r := w.startSession(time.Minute, "--title", "桥插件换装", "--prompt", "say 第一步换好了", "--wait")
	if s.SessionID == "" {
		t.Fatalf("start: %+v", r)
	}
	if _, r := w.send(time.Minute, s.SessionID, "say 第二步也好了"); r.code != 0 {
		t.Fatalf("send: %+v", r)
	}
	w.waitStatus(s.SessionID, "idle")
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	scr := &heldScreen{sessions: map[string]*sessionv1.Session{}}
	scr.follow(ctx, t, w.app.client)
	eventually(t, 30*time.Second, "a new result on the screen", func() bool {
		return scr.state(s.SessionID) == sessionv1.SessionState_SESSION_STATE_DONE_UNSEEN
	})
	scr.mu.Lock()
	before := scr.sessions[s.SessionID]
	scr.mu.Unlock()
	if before.Progress.GetTurnCount() != 2 {
		t.Fatalf("turns: %v", before.Progress)
	}

	w.restartOwner(false)
	scr.follow(ctx, t, w.app.client) // the app's watch, again, keeping what it held
	back := ownerSession285(t, w, s.SessionID)
	t.Logf("held seq %d at %v; read back after the restart seq %d at %v", before.Progress.LastEventSeq, before.UpdatedAt.AsTime(),
		back.Progress.LastEventSeq, back.UpdatedAt.AsTime())
	opened := time.Now()
	if _, err := w.app.client.MarkSessionSeen(ctx, &sessionv1.MarkSessionSeenRequest{SessionId: s.SessionID, Opened: true}); err != nil {
		t.Fatal(err)
	}
	eventually(t, 10*time.Second, "opened once, the result done on the screen", func() bool {
		return scr.state(s.SessionID) == sessionv1.SessionState_SESSION_STATE_DONE
	})
	t.Logf("acceptance ②: opened once after the restart, done on the screen %v later", time.Since(opened).Round(time.Millisecond))
	time.Sleep(3 * time.Second)
	if st := scr.state(s.SessionID); st != sessionv1.SessionState_SESSION_STATE_DONE {
		t.Fatalf("back again: %v", st)
	}
}
