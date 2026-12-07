package machine

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"strings"
	"unicode"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

// The owner's message that did not reach someone (工单 #233): sent again in
// its place, to each member as it is now, or, when it reached nobody, taken
// back. Before, 重发 posted a copy at the end and left the failed one where
// it was, failed for good, with nothing more to do with it.

// resendRoomMessage sends the owner's message again in its place: the
// members whose copies failed are woken again, each looked up as it is now
// (the room's member, its contact at the post office asked afresh), the
// failure goes from the message and it moves to the end of the room with
// this time. A copy delivered, answered or refused stays as it was.
func (n *Machine) resendRoomMessage(ctx context.Context, req *machinev1.PostRoomMessageRequest) (*machinev1.RoomMessage, error) {
	b := n.roomBook()
	b.mu.Lock()
	st, err := b.get(req.RoomId)
	if err != nil {
		b.mu.Unlock()
		return nil, err
	}
	if st.room.Shadow {
		b.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "room_read_only", "agent-to-agent shadow conversation is read-only")
	}
	i := slices.IndexFunc(st.msgs, func(m *machinev1.RoomMessage) bool { return m.MessageId == req.ResendOf })
	if i < 0 {
		b.mu.Unlock()
		return nil, reason.New(connect.CodeNotFound, "room_message_not_found", fmt.Sprintf("no message %s in room %s", req.ResendOf, req.RoomId))
	}
	msg := st.msgs[i]
	// The same tap twice (a retry of a request whose answer was lost): sent once.
	// Namespaced under "resend:" so reusing the original post key still resends.
	resendKey := ""
	if req.IdempotencyKey != "" {
		resendKey = "resend:" + req.IdempotencyKey
		if st.keys[resendKey] == msg.MessageId {
			b.mu.Unlock()
			return proto.Clone(msg).(*machinev1.RoomMessage), nil
		}
	}
	if msg.From != "owner" || msg.System || msg.Final {
		b.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "room_message_not_owners", "only the owner's own message can be sent again")
	}
	r := st.room
	var wakes []wake
	kept := msg.Deliveries[:0:0]
	for _, d := range msg.Deliveries {
		mem := memberOf(r, d.BotKey)
		if d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_FAILED || mem == nil {
			kept = append(kept, d)
			continue
		}
		wakes = append(wakes, wake{mem: proto.CloneOf(mem), text: msg.Text, light: msg.LightChat})
	}
	if len(wakes) == 0 {
		b.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "room_nothing_to_resend", "nobody this message failed to reach is in the room")
	}
	msg.Deliveries = kept
	var before []*machinev1.RoomMessage
	if len(kept) == 0 {
		// Reached nobody yet: the owner's word again, at the end, now (its answer comes after what was said since).
		st.msgs = append(slices.Delete(st.msgs, i, i+1), msg)
		msg.At = timestamppb.Now()
		r.Round, r.TraceId, r.Run, r.Archived = 0, newID("tr_"), machinev1.RoomRun_ROOM_RUN_UNSPECIFIED, false
		before = lastMsgs(st.msgs[:len(st.msgs)-1])
		r.SeenMessageId = msg.MessageId
		r.UpdatedAt = msg.At
	} else {
		// Partially delivered already: keep chronology and active roundtable state.
		r.Archived = false
		before = lastMsgs(st.msgs[:i])
		r.UpdatedAt = timestamppb.Now()
	}
	wakes = pending(msg, wakes)
	wakes = b.admit(st, msg, wakes)
	if resendKey != "" {
		st.keys[resendKey] = msg.MessageId
	}
	n.settleRun(st)
	room := cloneRoom(r)
	b.mu.Unlock()

	n.audit.Log(AuditRecord{Kind: "room.resend", Subject: "owner", Session: room.RoomId, Decision: "allow", Detail: "message=" + msg.MessageId})
	got := n.wakeAll(ctx, room, wakes, before)

	b.mu.Lock()
	defer b.mu.Unlock()
	if b.rooms[room.RoomId] != st {
		return proto.Clone(msg).(*machinev1.RoomMessage), nil
	}
	settle(msg, got)
	n.settleRun(st)
	if err := b.save(st); err != nil {
		return nil, err
	}
	return proto.Clone(msg).(*machinev1.RoomMessage), nil
}

// reachedNobody: the owner's message every copy of which failed or was
// refused, so no member has it.
func reachedNobody(m *machinev1.RoomMessage) bool {
	if m.From != "owner" || m.System || len(m.Deliveries) == 0 {
		return false
	}
	for _, d := range m.Deliveries {
		if d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_FAILED && d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_REFUSED {
			return false
		}
	}
	return true
}

// DeleteRoomMessage takes back the owner's message that reached nobody: no
// member has it, so it goes from the room as if never said. One that
// reached someone stays (what they were told is part of the room).
func (n *Machine) DeleteRoomMessage(roomID, messageID string) error {
	b := n.roomBook()
	b.mu.Lock()
	defer b.mu.Unlock()
	st, err := b.get(roomID)
	if err != nil {
		return err
	}
	if st.room.Shadow {
		return reason.New(connect.CodeFailedPrecondition, "room_read_only", "agent-to-agent shadow conversation is read-only")
	}
	i := slices.IndexFunc(st.msgs, func(m *machinev1.RoomMessage) bool { return m.MessageId == messageID })
	if i < 0 {
		return reason.New(connect.CodeNotFound, "room_message_not_found", fmt.Sprintf("no message %s in room %s", messageID, roomID))
	}
	if !reachedNobody(st.msgs[i]) {
		return reason.New(connect.CodeFailedPrecondition, "room_message_delivered", "only a message that reached nobody can be deleted")
	}
	// Read up to it: read up to the one before it, so what came after and was not read stays unread (工单 #236).
	if st.room.SeenMessageId == messageID {
		st.room.SeenMessageId = ""
		if i > 0 {
			st.room.SeenMessageId = st.msgs[i-1].MessageId
		}
	}
	st.msgs = slices.Delete(st.msgs, i, i+1)
	for k, id := range st.keys {
		if id == messageID {
			delete(st.keys, k)
		}
	}
	n.settleRun(st)
	n.audit.Log(AuditRecord{Kind: "room.message.delete", Subject: "owner", Session: roomID, Decision: "allow", Detail: "message=" + messageID})
	return b.save(st)
}

// plainFailures puts a failure kept from before 工单 #139 into words (工单
// #233): such a room still showed the error's own text, "c_… has no inbox
// yet", under the message. The words are deliveryFailure's for the error the
// text names.
func plainFailures(st *roomState) bool {
	changed := false
	for _, m := range st.msgs {
		// A member's turn that did not finish, kept with the agent's own text (工单 #235).
		if rest, ok := strings.CutPrefix(m.Text, "这一轮没完成："); ok && m.From != "owner" && plainTurnFailure(rest) != rest {
			m.Text = "这一轮没完成：" + plainTurnFailure(rest)
			changed = true
		}
		for _, d := range m.Deliveries {
			if head, rest, ok := strings.Cut(d.Reason, " 这一轮没完成："); ok && d.State == machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_FAILED && plainTurnFailure(rest) != rest {
				d.Reason = head + " 这一轮没完成：" + plainTurnFailure(rest)
				changed = true
				continue
			}
			if d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_FAILED || d.Reason == "" || inWords(d.Reason) {
				continue
			}
			name := "对方"
			if mem := memberOf(st.room, d.BotKey); mem != nil && mem.Name != "" {
				name = mem.Name
			}
			d.Reason = deliveryFailure(name, legacyFailure(d.Reason))
			changed = true
		}
	}
	return changed
}

// inWords: a failure the machine already says in words (deliveryFailure,
// a turn that did not finish, a room stopped, post-office expiry).
func inWords(s string) bool {
	return strings.HasPrefix(s, "没送到 ") || strings.HasPrefix(s, "房间停下了") || strings.HasPrefix(s, "在邮局放太久过期了") || strings.Contains(s, " 这一轮没完成：")
}

// legacyFailure is the error an old failure's text stood for.
func legacyFailure(s string) error {
	switch l := strings.ToLower(s); {
	case strings.Contains(l, "no inbox"):
		return errNoInbox
	case strings.Contains(l, "not among the owner's contacts"):
		return errNotContact
	case strings.Contains(l, "not connected"), strings.Contains(l, "unavailable"), strings.Contains(l, "deadline exceeded"):
		return errNotConnected
	}
	return errors.New(s)
}

// turnFailureWords is how a member's turn that did not finish is said to the
// owner in a room (工单 #235): what kind of failure, in words, where to read
// the rest; never the agent's or the provider's own text, which stays in its
// session (the session page shows it folded, 工单 #139 P12).
func turnFailureWords(f *sessionv1.Failure) string {
	words := map[sessionv1.FailureKind]string{
		sessionv1.FailureKind_FAILURE_KIND_AUTH:                 "它在那台机器上没登录",
		sessionv1.FailureKind_FAILURE_KIND_MISSING_CREDENTIALS:  "它在那台机器上没配置密钥",
		sessionv1.FailureKind_FAILURE_KIND_QUOTA:                "额度已用完",
		sessionv1.FailureKind_FAILURE_KIND_RATE_LIMIT:           "模型服务限流",
		sessionv1.FailureKind_FAILURE_KIND_PROVIDER_ERROR:       "模型服务出错",
		sessionv1.FailureKind_FAILURE_KIND_NETWORK:              "网络出错",
		sessionv1.FailureKind_FAILURE_KIND_CONTEXT_OVERFLOW:     "上下文已满",
		sessionv1.FailureKind_FAILURE_KIND_MODEL_UNAVAILABLE:    "模型不可用",
		sessionv1.FailureKind_FAILURE_KIND_INVALID_REQUEST:      "请求被模型服务拒绝",
		sessionv1.FailureKind_FAILURE_KIND_REFUSED:              "模型拒绝执行",
		sessionv1.FailureKind_FAILURE_KIND_LIMIT_REACHED:        "达到步数上限",
		sessionv1.FailureKind_FAILURE_KIND_RESUME_REJECTED:      "没能接着原来的对话",
		sessionv1.FailureKind_FAILURE_KIND_AGENT_CRASHED:        "Agent 进程意外退出",
		sessionv1.FailureKind_FAILURE_KIND_STALLED:              "长时间没有进展",
		sessionv1.FailureKind_FAILURE_KIND_TIMEOUT:              "超过时长上限",
		sessionv1.FailureKind_FAILURE_KIND_START_FAILED:         "Agent 没能启动",
		sessionv1.FailureKind_FAILURE_KIND_BASE_REF_UNAVAILABLE: "找不到要基于的代码版本",
		sessionv1.FailureKind_FAILURE_KIND_INTERRUPTED:          "被打断了，没有回答",
		sessionv1.FailureKind_FAILURE_KIND_MEMORY_LIMIT:         "内存超过上限，被内存护栏停下了",
	}
	w := words[f.GetKind()]
	if w == "" {
		w = "出错了"
	}
	return w + "（详情在它的会话里）"
}

// plainTurnFailure is a member's failure as the host says it (工单 #235):
// one in words (from a machine that says it so) as it is; the raw text a
// machine from before sent, or one that names no kind, as the words for an
// error with the rest in its session.
func plainTurnFailure(s string) string {
	if s == "" || hasHan(s) {
		return s
	}
	return "出错了（详情在它的会话里）"
}

func hasHan(s string) bool {
	for _, r := range s {
		if unicode.Is(unicode.Han, r) {
			return true
		}
	}
	return false
}
