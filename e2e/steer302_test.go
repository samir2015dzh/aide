package e2e

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// TestSteerOrQueueThroughRelay (工单 #302): the owner's phone, on the core
// the app runs and through the relay, sends into a running turn as chosen:
// one for the next turn waits in the session, in sight; one steered goes
// into the turn past it, though it was sent later; a resend of either is the
// same message; one the turn does not take waits, said so; an agent that
// takes nothing mid-turn says so of its session. What the phone read is
// recorded for the app's SteerUiTest (AIDE_ANDROID_STEER_RECORD names the
// file; apps/android/app/src/test/resources/steer302-recorded.json holds
// one), which draws it on the app's pages.
func TestSteerOrQueueThroughRelay(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1", "AIDE_GEMINI_BIN=" + filepath.Join(binaries(t), "fakeacp"+exe),
		"FAKE_ACP_STATE=" + filepath.Join(t.TempDir(), "fakeacp")}, &localv1.GrantSpec{})
	ctx := context.Background()
	phone, st := newPhone(t, w)

	// The session as the phone's list has it.
	get := func(id string) *sessionv1.Session {
		t.Helper()
		list, err := phone.ListSessions(ctx, &localv1.ListSessionsRequest{})
		if err != nil {
			t.Fatal(err)
		}
		i := slices.IndexFunc(list.Sessions, func(x *sessionv1.Session) bool { return x.SessionId == id })
		if i < 0 {
			return &sessionv1.Session{}
		}
		return list.Sessions[i]
	}
	events := func(id string) []*sessionv1.SessionEvent {
		t.Helper()
		stream, err := phone.StreamSessionEvents(ctx, &localv1.StreamSessionEventsRequest{SessionId: id, View: sessionv1.EventView_EVENT_VIEW_BASIC})
		if err != nil {
			t.Fatal(err)
		}
		var out []*sessionv1.SessionEvent
		for stream.Receive() {
			out = append(out, stream.Msg())
		}
		if err := stream.Err(); err != nil {
			t.Fatal(err)
		}
		return out
	}
	// A session of the owner's, its first turn at work: it said 开工了 (ACP's
	// words are an event only once its next step begins).
	running := func(agent, title, prompt string) string {
		t.Helper()
		var id string
		eventually(t, time.Minute, "a session started from the phone: "+title, func() bool {
			r, err := phone.StartSession(ctx, &localv1.StartSessionRequest{MachineId: st.LocalMachineId,
				Session: &sessionv1.StartSessionRequest{IdempotencyKey: title, ProjectId: "demo", Agent: agent, Title: title, Prompt: prompt}})
			id = r.GetSession().GetSessionId()
			return err == nil && id != ""
		})
		eventually(t, time.Minute, title+" at work", func() bool {
			return get(id).Status == sessionv1.SessionStatus_SESSION_STATUS_RUNNING && (agent == "gemini" ||
				slices.ContainsFunc(events(id), func(e *sessionv1.SessionEvent) bool { return e.GetAgentMessage().GetText() == "开工了" }))
		})
		return id
	}
	send := func(id, text string, mode sessionv1.SendMode) *sessionv1.Session {
		t.Helper()
		r, err := phone.SendMessage(ctx, &localv1.SendMessageRequest{SessionId: id, Text: text, ClientMessageId: "cmid " + text, Mode: mode})
		if err != nil {
			t.Fatal(err)
		}
		return r.Session
	}
	waiting := func(s *sessionv1.Session) string {
		var out []string
		for _, q := range s.QueuedMessages {
			out = append(out, strings.TrimPrefix(q.Route.String(), "MESSAGE_ROUTE_")+" "+q.Text)
		}
		return strings.Join(out, " | ")
	}
	// The messages after the first, as the conversation has them.
	sent := func(id string) string {
		var out []string
		for _, e := range events(id) {
			if u := e.GetUserMessage(); u != nil {
				out = append(out, e.TurnId+" "+strings.TrimPrefix(u.Route.String(), "MESSAGE_ROUTE_")+" "+u.Text)
			}
		}
		return strings.Join(out[1:], " | ")
	}
	idle := func(id string, turns uint32) *sessionv1.Session {
		t.Helper()
		var s *sessionv1.Session
		eventually(t, time.Minute, "its turns done", func() bool {
			s = get(id)
			return s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.GetProgress().GetTurnCount() == turns
		})
		return s
	}
	const (
		steer = sessionv1.SendMode_SEND_MODE_STEER
		queue = sessionv1.SendMode_SEND_MODE_QUEUE
	)
	doc := map[string]json.RawMessage{}
	record := func(key, id string) {
		doc[key], doc[key+"Events"] = appJSON(t, get(id)), appJSONs(t, events(id))
	}

	a := running("claude", "改首页配色", "say 开工了\nsleep 6s\nsay 配色改好了")
	if s := get(a); s.Steer != sessionv1.SteerSupport_STEER_SUPPORT_YES {
		t.Fatalf("steer: %v", s.Steer)
	}
	record("running", a)
	for range 2 { // sent, and sent again as after a lost answer
		if got := waiting(send(a, "say 移动端也改好了", queue)); got != "QUEUED say 移动端也改好了" {
			t.Fatalf("waiting: %q", got)
		}
	}
	for range 2 {
		if got := waiting(send(a, "say 收到，按钮用深蓝", steer)); got != "QUEUED say 移动端也改好了" {
			t.Fatalf("waiting after the steer: %q", got)
		}
	}
	// As apps from before the choice send it: into the turn, where the agent takes it.
	send(a, "say 链接也是", sessionv1.SendMode_SEND_MODE_UNSPECIFIED)
	record("queued", a)
	s := idle(a, 2)
	if got, want := sent(a), "1 STEERED say 收到，按钮用深蓝 | 1 STEERED say 链接也是 | 2 QUEUED say 移动端也改好了"; got != want {
		t.Fatalf("messages %q, want %q", got, want)
	}
	if s.Result != "移动端也改好了" || waiting(s) != "" || s.Steer != 0 {
		t.Fatalf("done: %q, waiting %q, steer %v", s.Result, waiting(s), s.Steer)
	}
	record("done", a)

	b := running("claude", "代码审查", "refuse-steer\nsay 开工了\nsleep 3s\nsay 审完了")
	for range 2 {
		if got := waiting(send(b, "say 顺带看测试", steer)); got != "STEER_FAILED say 顺带看测试" {
			t.Fatalf("a steer not taken: %q", got)
		}
	}
	record("failed", b)
	idle(b, 2)
	if got := sent(b); got != "2 STEER_FAILED say 顺带看测试" {
		t.Fatalf("messages %q", got)
	}
	record("failedDone", b)

	c := running("gemini", "整理文档", "say 开工了\nsleep 6s\nsay 整理完了")
	if s := get(c); s.Steer != sessionv1.SteerSupport_STEER_SUPPORT_AGENT_CANNOT {
		t.Fatalf("steer: %v", s.Steer)
	}
	if got := waiting(send(c, "say 目录也更新", queue)); got != "QUEUED say 目录也更新" {
		t.Fatalf("waiting: %q", got)
	}
	record("cannot", c)
	idle(c, 2)
	if got := sent(c); got != "2 QUEUED say 目录也更新" {
		t.Fatalf("messages %q", got)
	}

	for key, want := range map[string]string{
		"running":      `"steer":"STEER_SUPPORT_YES"`,
		"queued":       `"clientMessageIds":["cmid say 移动端也改好了"],"route":"MESSAGE_ROUTE_QUEUED"`,
		"queuedEvents": `"route":"MESSAGE_ROUTE_STEERED"`,
		"failed":       `"route":"MESSAGE_ROUTE_STEER_FAILED"`,
		"cannot":       `"steer":"STEER_SUPPORT_AGENT_CANNOT"`,
	} {
		if !strings.Contains(string(doc[key]), want) {
			t.Fatalf("the app reads %s in %s: %s", want, key, doc[key])
		}
	}
	if out := os.Getenv("AIDE_ANDROID_STEER_RECORD"); out != "" {
		b, _ := json.MarshalIndent(doc, "", " ")
		if err := os.WriteFile(filepath.Clean(out), append(b, '\n'), 0o644); err != nil {
			t.Fatal(err)
		}
	}
}
