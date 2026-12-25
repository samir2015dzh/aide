package machine

import (
	"regexp"
	"slices"
	"strings"
	"time"
	"unicode/utf8"

	"google.golang.org/protobuf/types/known/timestamppb"

	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// Receipts its dispatcher gets, and a turn that ended not being taken for
// work done (工单 #277).
//
// A receipt went silently astray before: written to the agent's client id
// as it was when it asked for the turn, it was dropped as "not a contact"
// once the agent connected again (the MCP gateway gives each connection a
// key, so a client id, of its own, and revokes the older), and nothing but
// the machine's own log said so. Now a receipt goes to the client that
// took the place of the one it was for (Grant.replaces_client_ids, as the
// rooms do, roommove.go), and what became of it is kept with the session
// (Session.receipt): sent, waiting on the machine, or dropped and why.
//
// A turn can end with its work not done: the agent left work running in
// the background, says its work goes on, or did not leave what it was
// started expecting (files, a pull request). Such a turn's receipt is of
// its own kind, "turn_unfinished", saying why, and the session keeps why
// (Session.unfinished); work in the background that stops with its
// process, and so never wakes the session, is written to its dispatcher
// too ("background_stopped").

// unfinishedMeta is Session.unfinished as the session's metadata keeps it.
type unfinishedMeta struct {
	Turn    uint32          `json:"turn,omitempty"`
	Reasons []unfinishedWhy `json:"reasons,omitempty"`
	At      time.Time       `json:"at,omitzero"`
}

type unfinishedWhy struct {
	Kind   sessionv1.UnfinishedReason_Kind `json:"kind"`
	Detail string                          `json:"detail,omitempty"`
}

func (u *unfinishedMeta) toProto() *sessionv1.TurnUnfinished {
	if u == nil || len(u.Reasons) == 0 {
		return nil
	}
	p := &sessionv1.TurnUnfinished{Turn: u.Turn}
	if !u.At.IsZero() {
		p.At = timestamppb.New(u.At)
	}
	for _, r := range u.Reasons {
		p.Reasons = append(p.Reasons, &sessionv1.UnfinishedReason{Kind: r.Kind, Detail: r.Detail})
	}
	return p
}

func unfinishedOf(p *sessionv1.TurnUnfinished) *unfinishedMeta {
	if p == nil || len(p.Reasons) == 0 {
		return nil
	}
	u := &unfinishedMeta{Turn: p.Turn, At: p.At.AsTime()}
	for _, r := range p.Reasons {
		u.Reasons = append(u.Reasons, unfinishedWhy{r.Kind, r.Detail})
	}
	return u
}

// unfinishedProto is what the session shows: nothing while a turn runs,
// which is the work going on.
func unfinishedProto(st sessionv1.SessionStatus, u *unfinishedMeta) *sessionv1.TurnUnfinished {
	if turnBusy(st) {
		return nil
	}
	return u.toProto()
}

// receiptMeta is Session.receipt as the session's metadata keeps it.
type receiptMeta struct {
	Turn uint32      `json:"turn,omitempty"`
	Kind string      `json:"kind,omitempty"`
	To   []receiptTo `json:"to,omitempty"`
	// Kept: the session was brought back from the archive since (Unarchive),
	// so it is not archived for this turn's receipt again (dshtidy.go).
	Kept bool `json:"kept,omitempty"`
}

type receiptTo struct {
	Inbox          string                           `json:"inbox"`
	Name           string                           `json:"name,omitempty"`
	State          sessionv1.ReceiptRecipient_State `json:"state"`
	Reason         string                           `json:"reason,omitempty"`
	At             time.Time                        `json:"at,omitzero"`
	MessageID      string                           `json:"message_id"`
	RedirectedFrom string                           `json:"redirected_from,omitempty"`
	// Asker: written to as the agent that asked for the turn (not only as
	// the session's creator); its acknowledgement counts as the owner told
	// (receiptack.go, 工单 #285).
	Asker bool `json:"asker,omitempty"`
}

func (r *receiptMeta) proto() *sessionv1.ReceiptDelivery {
	if r == nil || len(r.To) == 0 {
		return nil
	}
	p := &sessionv1.ReceiptDelivery{Turn: r.Turn, Kind: r.Kind}
	for _, t := range r.To {
		rp := &sessionv1.ReceiptRecipient{Inbox: t.Inbox, Name: t.Name, State: t.State, Reason: t.Reason, MessageId: t.MessageID, RedirectedFrom: t.RedirectedFrom}
		if !t.At.IsZero() {
			rp.At = timestamppb.New(t.At)
		}
		p.Recipients = append(p.Recipients, rp)
	}
	return p
}

// editMeta changes session id's metadata with f, which says whether it
// changed it; kept and told when it did.
func (s *Sessions) editMeta(id string, f func(*sessionMeta) bool) {
	s.mu.Lock()
	l := s.live[id]
	s.mu.Unlock()
	if l == nil {
		s.metaMu.Lock()
		defer s.metaMu.Unlock()
		m := s.loadSessionMeta(id)
		if f(&m) {
			s.saveSessionMeta(id, m)
		}
		return
	}
	// Kept while it is held (工单 #297 #2): what is stored is never an
	// older copy than what was stored before it.
	l.mu.Lock()
	if !l.row.metaLoaded {
		l.row.meta = s.loadSessionMeta(id)
		l.row.metaLoaded = true
	}
	changed := f(&l.row.meta)
	if changed {
		s.saveSessionMeta(id, l.row.meta)
	}
	l.mu.Unlock()
	if changed {
		s.changed(id)
	}
}

// expectsPullRequest: session id was started expecting a pull request.
func (s *Sessions) expectsPullRequest(id string) bool {
	expect := false
	s.editMeta(id, func(m *sessionMeta) bool { expect = m.ExpectPullRequest; return false })
	return expect
}

// keepUnfinished keeps why the session's last turn is not the end of its
// work; nil: it is (or it failed, which its receipt says).
func (s *Sessions) keepUnfinished(id string, u *sessionv1.TurnUnfinished) {
	s.editMeta(id, func(m *sessionMeta) bool {
		if m.Unfinished == nil && u == nil {
			return false
		}
		m.Unfinished = unfinishedOf(u)
		return true
	})
}

// noteReceipt keeps where a turn's receipt goes, each recipient waiting
// until the post office has it; nil: the turn had no agent to write to.
func (s *Sessions) noteReceipt(id string, r *receiptMeta) {
	s.editMeta(id, func(m *sessionMeta) bool {
		if m.Receipt == nil && r == nil {
			return false
		}
		m.Receipt = r
		return true
	})
}

// receiptDelivered keeps what became of the receipt message msgID of
// session id; nothing when it is not the session's last receipt.
func (s *Sessions) receiptDelivered(id, msgID string, state sessionv1.ReceiptRecipient_State, reason, inbox, from string) {
	s.editMeta(id, func(m *sessionMeta) bool {
		if m.Receipt == nil {
			return false
		}
		for i := range m.Receipt.To {
			t := &m.Receipt.To[i]
			if t.MessageID != msgID {
				continue
			}
			if t.State == state && t.Reason == reason && (inbox == "" || t.Inbox == inbox) {
				return false
			}
			// A copy changed (工单 #297 #2): copies of the session's row
			// read the one they have outside its lock.
			c := *m.Receipt
			c.To = slices.Clone(m.Receipt.To)
			m.Receipt, t = &c, &c.To[i]
			t.State, t.Reason, t.At = state, reason, time.Now()
			if inbox != "" && inbox != t.Inbox {
				t.Inbox, t.RedirectedFrom = inbox, from
			}
			return true
		}
		return false
	})
}

// newsRecipient is an agent a session's news goes to.
type newsRecipient struct {
	addr *inboxv1.Address
	// redirectedFrom: the client it was for, which this one took the
	// place of (the agent connected again).
	redirectedFrom string
	// asker: the agent that asked for the turn.
	asker bool
}

// newsRecipients are whom news of s goes to: the turn's asker and the
// session's creator, agents only (an inbox of a client, c_), each where
// it is now (next: Machine.successors), once.
func newsRecipients(s noticeSession, next map[string]string) []newsRecipient {
	to := []*inboxv1.Address{{Inbox: s.asker, Session: s.askerConv}}
	if s.createdBy != s.asker {
		to = append(to, &inboxv1.Address{Inbox: s.createdBy, Session: s.creatorConv})
	}
	var out []newsRecipient
	for i, a := range to {
		if !strings.HasPrefix(a.Inbox, "c_") {
			continue
		}
		r := newsRecipient{addr: a, asker: i == 0}
		if nx := next[a.Inbox]; nx != "" && nx != a.Inbox {
			r.redirectedFrom, a.Inbox = a.Inbox, nx
		}
		if slices.ContainsFunc(out, func(o newsRecipient) bool {
			return o.addr.Inbox == a.Inbox && o.addr.Session == a.Session
		}) {
			continue
		}
		out = append(out, r)
	}
	return out
}

// isReceiptKind: news of kind k is a turn's receipt.
func isReceiptKind(k string) bool {
	switch k {
	case "turn_done", "turn_unfinished", "failure", "interrupted":
		return true
	}
	return false
}

// newsDelivered keeps with its session what became of news m, when m is
// a turn's receipt.
func (n *Machine) newsDelivered(m *inboxv1.Message, state sessionv1.ReceiptRecipient_State, reason, redirectedFrom string) {
	news := m.GetSessionNews()
	if news == nil || !isReceiptKind(news.Kind) || n.sessions == nil {
		return
	}
	inbox := ""
	if redirectedFrom != "" {
		inbox = m.GetTo().GetInbox()
	}
	n.sessions.receiptDelivered(news.SessionId, m.MessageId, state, reason, inbox, redirectedFrom)
}

// redirect points m, refused as not a contact, at the client that took
// the place of its recipient: the one it was for, "" for none.
func (n *Machine) redirect(m *inboxv1.Message) string {
	was := m.GetTo().GetInbox()
	nx := n.successors()[was]
	if nx == "" || nx == was {
		return ""
	}
	m.To.Inbox = nx
	return was
}

// turnUnfinished is why the turn e ended is not the end of the session's
// work, nil when it is; only a turn that ended as done is looked at (a
// failed or interrupted one says so in its own receipt). oc is the check
// of its expected outputs, rc what it left, expectPR whether it was
// started expecting a pull request.
func turnUnfinished(s noticeSession, e *sessionv1.SessionEvent, oc *sessionv1.OutputCheck, rc *receiptFacts, expectPR bool) *sessionv1.TurnUnfinished {
	tc := e.GetTurnCompleted()
	if tc == nil || tc.Failure != nil {
		return nil
	}
	var why []*sessionv1.UnfinishedReason
	add := func(k sessionv1.UnfinishedReason_Kind, detail string) {
		why = append(why, &sessionv1.UnfinishedReason{Kind: k, Detail: detail})
	}
	if len(s.background) > 0 {
		add(sessionv1.UnfinishedReason_KIND_BACKGROUND, strings.Join(s.background, "; "))
	}
	if said := saysUnfinished(tc.Result); said != "" {
		add(sessionv1.UnfinishedReason_KIND_SAYS_UNFINISHED, said)
	}
	if oc.GetState() == sessionv1.OutputCheck_STATE_MISSING {
		add(sessionv1.UnfinishedReason_KIND_OUTPUTS_MISSING, strings.Join(oc.Missing, ", "))
	}
	if expectPR && rc != nil && rc.pullRequest == "" {
		detail := rc.branch
		if rc.inPlace {
			detail = "" // no branch of its own (unfinishedText)
		}
		add(sessionv1.UnfinishedReason_KIND_NO_PULL_REQUEST, detail)
	}
	if len(why) == 0 {
		return nil
	}
	ts := e.Ts
	if ts == nil {
		ts = timestamppb.Now()
	}
	return &sessionv1.TurnUnfinished{Turn: tc.Turn, Reasons: why, At: ts}
}

// What a reply says when the work it reports on goes on, or is not done
// (the agent's own words, Chinese or English). A guess from words, so it
// is only said, with the words: nothing is stopped or run again for it.
var (
	unfinishedWords = []*regexp.Regexp{
		regexp.MustCompile(`(还|仍|都还|都仍)(在|正在)(跑|运行|执行|进行|处理|等)`),
		regexp.MustCompile(`正在后台|后台(还|仍)|在后台(跑|运行|执行)`),
		regexp.MustCompile(`(待|等|等到|等待)[^。！？!?\n]{0,24}(跑完|完成|结束|收拢|返回|合并|就绪)(后|之后|再|以后)`),
		regexp.MustCompile(`稍后(再|会|继续|回报|汇报|补上|跟进)`),
		regexp.MustCompile(`(尚未|还没有?|仍未|暂未)(完成|做完|跑完|结束|收拢|开始|开成?|提交|推送|验证)`),
		regexp.MustCompile(`(?i)\bstill (running|in progress|working|going|pending|executing|waiting)\b`),
		regexp.MustCompile(`(?i)\b(running|continues|continuing|working) in the background\b`),
		regexp.MustCompile(`(?i)\bonce (it|they|those|these|both|each|the \w+( \w+)?) (finish|finishes|complete|completes|is done|are done|return|returns|land|lands)\b`),
		regexp.MustCompile(`(?i)\bwaiting (for|on) [^.!?\n]{0,60}\b(to (finish|complete|return)|before)\b`),
		regexp.MustCompile(`(?i)\bI('ll| will) (check back|report back|follow up|continue once|pick (it|this) up|open the (pr|pull request)s? (once|when|after))`),
		regexp.MustCompile(`(?i)\b(is|are|work is|task is|tasks are) not (yet )?(finished|done|complete)\b`),
		regexp.MustCompile(`(?i)\bhaven't (yet )?(finished|completed|opened|pushed)\b`),
	}
	// Said just before, the words say the opposite ("no task is still
	// running", 「没有还在跑的」).
	unfinishedNegated = regexp.MustCompile(`(?i)(没有|无|不再|都已|均已|已全部|已经全部|\bno\b|\bnone\b|\bnothing\b|\bno longer\b|\bneither\b)[^。！？!?\n]{0,12}$`)
	sentenceEnd       = regexp.MustCompile(`[。！？!?\n]|\.(\s|$)`)
)

// saysUnfinished is the sentence of an agent's reply saying its work goes
// on or is not done, "" for none; at most 200 characters. The reply's end
// counts most: its last 4000 bytes are read.
func saysUnfinished(reply string) string {
	if len(reply) > 4000 {
		cut := len(reply) - 4000
		for cut < len(reply) && !utf8.RuneStart(reply[cut]) {
			cut++
		}
		reply = reply[cut:]
	}
	for _, re := range unfinishedWords {
		for _, loc := range re.FindAllStringIndex(reply, -1) {
			start, end := sentenceAround(reply, loc[0], loc[1])
			if unfinishedNegated.MatchString(reply[start:loc[0]]) {
				continue
			}
			return clipRunes(strings.TrimSpace(reply[start:end]), 200)
		}
	}
	return ""
}

// sentenceAround is the sentence of text that holds [from, to).
func sentenceAround(text string, from, to int) (int, int) {
	start := 0
	for _, loc := range sentenceEnd.FindAllStringIndex(text[:from], -1) {
		start = loc[1]
	}
	end := len(text)
	if loc := sentenceEnd.FindStringIndex(text[to:]); loc != nil {
		end = to + loc[1]
	}
	return start, end
}

func clipRunes(s string, n int) string {
	if utf8.RuneCountInString(s) <= n {
		return s
	}
	r := []rune(s)
	return string(r[:n]) + "…"
}

// unfinishedText says why, for the receipt's text.
func unfinishedText(b *strings.Builder, u *sessionv1.TurnUnfinished) {
	for _, r := range u.GetReasons() {
		b.WriteString("\n- ")
		switch r.Kind {
		case sessionv1.UnfinishedReason_KIND_BACKGROUND:
			b.WriteString("Work it left running in the background goes on: " + r.Detail + ". The session goes on by itself when it ends; its next turn writes another receipt.")
		case sessionv1.UnfinishedReason_KIND_SAYS_UNFINISHED:
			b.WriteString("Its reply says the work is not done: \"" + r.Detail + "\"")
		case sessionv1.UnfinishedReason_KIND_OUTPUTS_MISSING:
			b.WriteString("Expected outputs missing: " + r.Detail + ".")
		case sessionv1.UnfinishedReason_KIND_NO_PULL_REQUEST:
			if r.Detail == "" {
				b.WriteString("It was started expecting a pull request, but works in its project's folder, with no branch of its own.")
			} else {
				b.WriteString("It was started expecting a pull request, and its branch " + r.Detail + " has none.")
			}
		case sessionv1.UnfinishedReason_KIND_BACKGROUND_STOPPED:
			b.WriteString("The work it left in the background stopped with its process and will not wake it: " + r.Detail + ".")
		}
	}
}

// turnOf is the session's last turn's number, 0 when it is not live.
func (s *Sessions) turnOf(id string) uint32 {
	s.mu.Lock()
	l := s.live[id]
	s.mu.Unlock()
	if l == nil {
		return 0
	}
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.turn
}
