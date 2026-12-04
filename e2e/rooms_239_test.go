package e2e

import (
	"context"
	"slices"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// 工单 #239 R-02, R-03 E2E, through the owner daemon, its machine and a real
// relay, as the app does it: a room with the machine's coding agent. The
// owner's words go to it as they are: a #s_ in them naming no session fails
// nothing and throws its session away. A second word while its turn is under
// way (here: waiting on its question, which the owner answers in the
// session) gets a turn of its own after it, and each answer in the room is
// the answer to the word it answers; so does one that comes during the
// owner's own turn in the session. A room's turn interrupted in the session
// settles its word as not answered. A message the owner sends in the session
// while a turn for the room is under way is not taken into it: the room gets
// that turn's answer, and the owner's message a turn of its own after it.
func TestRoomWakesE2E(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	ctx := context.Background()
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	var machineID string
	eventually(t, 30*time.Second, "the machine online", func() bool {
		res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		for _, m := range res.GetMachines() {
			if err == nil && m.Local && m.Online {
				machineID = m.MachineId
			}
		}
		return machineID != ""
	})
	key := "m:" + machineID + "/claude"
	r, err := w.app.client.CreateRoom(ctx, &localv1.CreateRoomRequest{Name: "修 bug", Members: []*machinev1.CreateRoomMember{{BotKey: key, ProjectId: "demo", Name: "Claude Code"}}})
	if err != nil {
		t.Fatal(err)
	}
	post := func(text string) *machinev1.RoomMessage {
		t.Helper()
		m, err := w.app.client.PostRoomMessage(ctx, &localv1.PostRoomMessageRequest{MachineId: r.HostMachineId, RoomId: r.RoomId, Text: text, Mentions: []string{key}})
		if err != nil {
			t.Fatal(err)
		}
		return m
	}
	var room *machinev1.Room
	var msgs []*machinev1.RoomMessage
	answer := func(what string) *machinev1.RoomMessage {
		t.Helper()
		var got *machinev1.RoomMessage
		eventually(t, 60*time.Second, "the agent's "+what, func() bool {
			l, err := w.app.client.ListRoomMessages(ctx, &localv1.ListRoomMessagesRequest{MachineId: r.HostMachineId, RoomId: r.RoomId})
			if err != nil {
				return false
			}
			room, msgs = l.Room, l.Messages
			for _, m := range msgs {
				if m.From == key && strings.Contains(m.Text, what) {
					got = m
					return true
				}
			}
			return false
		})
		return got
	}

	m1 := post("say 一 #s_nosuchsession")
	if got := answer("一"); got.InReplyTo != m1.MessageId || strings.Contains(got.Text, "没完成") {
		t.Fatalf("its answer to a word naming no session: %v", got)
	}
	sid := room.Members[0].SessionId
	if sid == "" {
		t.Fatal("no session for the coding agent")
	}

	m2 := post("ask 确认|要继续吗|是,否")
	var qID, itemID string
	eventually(t, 60*time.Second, "its question", func() bool {
		res, err := w.app.client.ListSessionEvents(ctx, &localv1.ListSessionEventsRequest{SessionId: sid, View: sessionv1.EventView_EVENT_VIEW_FULL, Limit: 100})
		if err != nil {
			return false
		}
		for _, e := range res.Events {
			if q := e.GetQuestionAsked().GetQuestion(); q.GetQuestionId() != "" && len(q.GetItems()) > 0 {
				qID, itemID = q.QuestionId, q.Items[0].Id
			}
		}
		return qID != ""
	})
	m3 := post("say 三")
	if _, err := w.app.client.AnswerQuestion(ctx, &localv1.AnswerQuestionRequest{SessionId: sid, QuestionId: qID, Answers: []*sessionv1.Answer{{ItemId: itemID, Selected: []string{"是"}}}}); err != nil {
		t.Fatalf("AnswerQuestion: %v", err)
	}
	if got := answer("answer: 是"); got.InReplyTo != m2.MessageId {
		t.Fatalf("the answer to the question's turn: %v", got)
	}
	if got := answer("三"); got.InReplyTo != m3.MessageId {
		t.Fatalf("the third word's answer answers %s, not %s", got.InReplyTo, m3.MessageId)
	}
	if room.Members[0].SessionId != sid {
		t.Fatalf("the coding agent's session %s became %s", sid, room.Members[0].SessionId)
	}
	for _, m := range msgs {
		if m.From == "owner" && m.Deliveries[0].State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_REPLIED {
			t.Fatalf("%q: %v", m.Text, m.Deliveries[0])
		}
	}

	// The owner's own turn in the session (its question): the room's word waits for it, and is answered on its own.
	if _, err := w.app.client.SendMessage(ctx, &localv1.SendMessageRequest{SessionId: sid, Text: "ask 再确认|还继续吗|是,否"}); err != nil {
		t.Fatalf("SendMessage: %v", err)
	}
	firstQ := qID
	eventually(t, 60*time.Second, "the owner's turn's question", func() bool {
		res, err := w.app.client.ListSessionEvents(ctx, &localv1.ListSessionEventsRequest{SessionId: sid, View: sessionv1.EventView_EVENT_VIEW_FULL, Limit: 100})
		if err != nil {
			return false
		}
		for _, e := range res.Events {
			if q := e.GetQuestionAsked().GetQuestion(); q.GetQuestionId() != "" && q.QuestionId != firstQ && len(q.GetItems()) > 0 {
				qID, itemID = q.QuestionId, q.Items[0].Id
			}
		}
		return qID != firstQ
	})
	m4 := post("say 四")
	if _, err := w.app.client.AnswerQuestion(ctx, &localv1.AnswerQuestionRequest{SessionId: sid, QuestionId: qID, Answers: []*sessionv1.Answer{{ItemId: itemID, Selected: []string{"是"}}}}); err != nil {
		t.Fatalf("AnswerQuestion: %v", err)
	}
	if got := answer("四"); got.InReplyTo != m4.MessageId {
		t.Fatalf("the fourth word's answer answers %s, not %s", got.InReplyTo, m4.MessageId)
	}
	answers := 0
	for _, m := range msgs {
		if m.From == key && strings.Contains(m.Text, "answer:") {
			answers++
		}
	}
	if answers != 1 {
		t.Fatalf("the owner's own turn put in the room: %v", msgs)
	}

	// A turn for the room stopped in the session: its word is settled, not left taken.
	m5 := post("sleep 60s")
	eventually(t, 60*time.Second, "its turn under way", func() bool {
		res, err := w.app.client.ListSessions(ctx, &localv1.ListSessionsRequest{})
		for _, s := range res.GetSessions() {
			if err == nil && s.SessionId == sid {
				return s.Status == sessionv1.SessionStatus_SESSION_STATUS_RUNNING
			}
		}
		return false
	})
	if _, err := w.app.client.InterruptSession(ctx, &localv1.InterruptSessionRequest{SessionId: sid}); err != nil {
		t.Fatalf("InterruptSession: %v", err)
	}
	eventually(t, 60*time.Second, "the interrupted word settled", func() bool {
		l, err := w.app.client.ListRoomMessages(ctx, &localv1.ListRoomMessagesRequest{MachineId: r.HostMachineId, RoomId: r.RoomId})
		if err != nil {
			return false
		}
		for _, m := range l.Messages {
			if m.MessageId == m5.MessageId {
				d := m.Deliveries[0]
				return d.State == machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_FAILED && strings.Contains(d.Reason, "打断")
			}
		}
		return false
	})

	// The owner's own message in the session during a turn for the room (工单 #239, section 7.2).
	said := func(match func(*sessionv1.SessionEvent) bool) bool {
		res, err := w.app.client.ListSessionEvents(ctx, &localv1.ListSessionEventsRequest{SessionId: sid, View: sessionv1.EventView_EVENT_VIEW_FULL, Limit: 100})
		return err == nil && slices.ContainsFunc(res.Events, match)
	}
	m6 := post("say 开始六\nsleep 3s\nsay 房间回答六")
	eventually(t, 60*time.Second, "the room's turn under way", func() bool {
		return said(func(e *sessionv1.SessionEvent) bool { return e.GetAgentMessage().GetText() == "开始六" })
	})
	if _, err := w.app.client.SendMessage(ctx, &localv1.SendMessageRequest{SessionId: sid, Text: "say 所有者六"}); err != nil {
		t.Fatalf("SendMessage: %v", err)
	}
	if got := answer("房间回答六"); got.InReplyTo != m6.MessageId || strings.Contains(got.Text, "所有者") {
		t.Fatalf("the room's answer: %v", got)
	}
	eventually(t, 60*time.Second, "the owner's message's own turn", func() bool {
		return said(func(e *sessionv1.SessionEvent) bool { return e.GetTurnCompleted().GetResult() == "所有者六" })
	})
	answer("房间回答六")
	for _, m := range msgs {
		if strings.Contains(m.Text, "所有者六") {
			t.Fatalf("the owner's message put in the room: %v", m)
		}
	}
}
