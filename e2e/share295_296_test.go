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

	"connectrpc.com/connect"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/local/v1/localv1connect"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// 工单 #295 条目 2 and #296 条目 2, on real binaries: a web page a reply
// handed over is read back through ReadAttachment for its preview, by the
// desktop's owner and by the phone's own core (mobile.Start); and a
// session's draft written on one of the owner's devices reaches the other
// through the session's machine, the later write winning, until it is sent
// ("" then, on both).
func TestShareDraftsAndPagePreview(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	ctx := context.Background()
	desktop := w.app.client
	phone, st := newPhone(t, w)

	// The owner's session, started from the desktop: its reply hands over a page.
	page := "<!doctype html><title>周报</title><h1>本周周报</h1><script>document.body.append('script ran')</script>"
	prompt := "write out/report.html " + page + "\nwrite out/other.html <p>not handed over</p>\nsay 好了：[周报](out/report.html)，另见 [源码](main.go)。"
	r, err := desktop.StartSession(ctx, &localv1.StartSessionRequest{MachineId: st.LocalMachineId,
		Session: &sessionv1.StartSessionRequest{IdempotencyKey: "周报", ProjectId: "demo", Agent: "claude", Title: "周报", Prompt: prompt}})
	if err != nil {
		t.Fatal(err)
	}
	id := r.GetSession().GetSessionId()
	// The session as one device's list has it, once cond holds.
	listed := func(on localv1connect.LocalServiceClient, what string, cond func(*sessionv1.Session) bool) *sessionv1.Session {
		t.Helper()
		var s *sessionv1.Session
		eventually(t, time.Minute, what, func() bool {
			list, err := on.ListSessions(ctx, &localv1.ListSessionsRequest{})
			if err != nil {
				return false
			}
			i := slices.IndexFunc(list.Sessions, func(x *sessionv1.Session) bool { return x.SessionId == id })
			if i < 0 || !cond(list.Sessions[i]) {
				return false
			}
			s = list.Sessions[i]
			return true
		})
		return s
	}
	listed(desktop, "the session idle on the desktop", func(s *sessionv1.Session) bool { return s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE })
	listed(phone, "the session on the phone", func(s *sessionv1.Session) bool { return s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE })

	// ① The page's preview: its content as it is, on both devices; never a page no reply handed over.
	for name, on := range map[string]localv1connect.LocalServiceClient{"desktop": desktop, "phone": phone} {
		got, err := on.ReadAttachment(ctx, &sessionv1.ReadAttachmentRequest{SessionId: id, Path: "out/report.html"})
		if err != nil || strings.TrimSpace(string(got.Data)) != page || got.MediaType != "text/html" || got.Name != "report.html" {
			t.Fatalf("%s reads the page: %q %v", name, got.GetData(), err)
		}
		if _, err := on.ReadAttachment(ctx, &sessionv1.ReadAttachmentRequest{SessionId: id, Path: "out/other.html"}); connect.CodeOf(err) != connect.CodeNotFound {
			t.Fatalf("%s reads a page no reply handed over: %v", name, err)
		}
	}

	// ② Written half on the phone: the desktop has it, with no reload of the session.
	before := listed(desktop, "no draft yet", func(s *sessionv1.Session) bool { return s.Draft == nil })
	set := func(on localv1connect.LocalServiceClient, text string) *sessionv1.Session {
		t.Helper()
		res, err := on.SetSessionDraft(ctx, &sessionv1.SetSessionDraftRequest{SessionId: id, Text: text})
		if err != nil || res.GetSession().GetDraft().GetText() != text {
			t.Fatalf("set %q: %v %v", text, res.GetSession().GetDraft(), err)
		}
		return res.Session
	}
	fromPhone := set(phone, "手机上写到一半")
	onDesktop := listed(desktop, "the phone's draft on the desktop", func(s *sessionv1.Session) bool { return s.GetDraft().GetText() == "手机上写到一半" })
	if !onDesktop.UpdatedAt.AsTime().Equal(before.UpdatedAt.AsTime()) {
		t.Fatalf("a draft moved the session in lists: %v, was %v", onDesktop.UpdatedAt.AsTime(), before.UpdatedAt.AsTime())
	}

	// ③ Written on at the desktop: the phone has it, a later write.
	fromDesktop := set(desktop, "手机上写到一半，桌面接着写")
	onPhone := listed(phone, "the desktop's draft on the phone", func(s *sessionv1.Session) bool {
		return s.GetDraft().GetText() == "手机上写到一半，桌面接着写"
	})
	if !onPhone.Draft.UpdatedAt.AsTime().After(fromPhone.Draft.UpdatedAt.AsTime()) || !onPhone.Draft.UpdatedAt.AsTime().Equal(fromDesktop.Draft.UpdatedAt.AsTime()) {
		t.Fatalf("the later write: phone %v, desktop %v", fromPhone.Draft.UpdatedAt.AsTime(), onPhone.Draft.UpdatedAt.AsTime())
	}

	// ④ Sent from the phone: the words leave the desktop's copy too.
	set(phone, "")
	cleared := listed(desktop, "the draft gone on the desktop", func(s *sessionv1.Session) bool { return s.Draft != nil && s.Draft.Text == "" })

	if out := os.Getenv("AIDE_ANDROID_DRAFT_RECORD"); out != "" {
		// As the app reads them (api/Models.kt: Session.draft, ReadAttachmentResponse).
		got, _ := phone.ReadAttachment(ctx, &sessionv1.ReadAttachmentRequest{SessionId: id, Path: "out/report.html"})
		// Its conversation as its page streams it (LocalApi.streamSessionEvents: the basic view).
		stream, err := phone.StreamSessionEvents(ctx, &localv1.StreamSessionEventsRequest{SessionId: id, View: sessionv1.EventView_EVENT_VIEW_BASIC})
		if err != nil {
			t.Fatal(err)
		}
		var events []*sessionv1.SessionEvent
		for stream.Receive() {
			events = append(events, stream.Msg())
		}
		doc := map[string]json.RawMessage{
			"fromDesktop": appJSON(t, onPhone),
			"cleared":     appJSON(t, cleared),
			"page":        appJSON(t, got),
			"events":      appJSONs(t, events),
		}
		b, _ := json.MarshalIndent(doc, "", " ")
		if err := os.WriteFile(filepath.Clean(out), append(b, '\n'), 0o644); err != nil {
			t.Fatal(err)
		}
	}
}
