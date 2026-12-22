package e2e

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"log/slog"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"google.golang.org/protobuf/encoding/protojson"
	"google.golang.org/protobuf/proto"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/local/v1/localv1connect"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/mobile"
)

// TestAndroidBackgroundWork (工单 #276) is the Android app's end of a
// session whose agent leaves work running in the background between turns,
// on the core the app runs, as the app reads it (protojson): the phone
// starts the session; its list carries the work while the session waits
// (the row's chip, the page's tip); when the work ends the session's own
// turn is told woken, by what; a second session's work, stopped with its
// process, is told stopped. What the phone read is recorded for the app's
// BackgroundWorkUiTest (AIDE_ANDROID_BACKGROUND_RECORD names the file;
// apps/android/app/src/test/resources/background276-recorded.json holds one),
// which draws it on the app's pages.
func TestAndroidBackgroundWork(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	ctx := context.Background()
	phone, st := newPhone(t, w)

	start := func(title, prompt string) string {
		t.Helper()
		var id string
		eventually(t, time.Minute, "a session started from the phone: "+title, func() bool {
			r, err := phone.StartSession(ctx, &localv1.StartSessionRequest{MachineId: st.LocalMachineId,
				Session: &sessionv1.StartSessionRequest{IdempotencyKey: title, ProjectId: "demo", Agent: "claude", Title: title, Prompt: prompt}})
			id = r.GetSession().GetSessionId()
			return err == nil && id != ""
		})
		return id
	}
	// The session as the phone's list has it, once cond holds for it.
	listed := func(id, what string, cond func(*sessionv1.Session) bool) *sessionv1.Session {
		t.Helper()
		var s *sessionv1.Session
		eventually(t, time.Minute, what, func() bool {
			list, err := phone.ListSessions(ctx, &localv1.ListSessionsRequest{})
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
	// The session's events as its page streams them (LocalApi.streamSessionEvents: the basic view).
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
	idle := func(s *sessionv1.Session) bool { return s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE }

	// The work ends, and the session goes on by itself.
	woke := start("点检项目工单 #10", "say set the check up\nbackground 6s verify at 21:00")
	waiting := listed(woke, "the work in the background on the phone", func(s *sessionv1.Session) bool {
		return idle(s) && slices.Equal(s.BackgroundTasks, []string{"verify at 21:00"})
	})
	after := listed(woke, "the turn it began by itself, done", func(s *sessionv1.Session) bool {
		return idle(s) && s.GetProgress().GetTurnCount() == 2 && len(s.BackgroundTasks) == 0
	})
	wokeEvents := events(woke)
	if !slices.ContainsFunc(wokeEvents, func(e *sessionv1.SessionEvent) bool {
		ts := e.GetTurnStarted()
		return ts.GetTurn() == 2 && ts.GetWoken() && ts.GetWokenBy() == "verify at 21:00 completed"
	}) {
		t.Fatalf("turn 2, woken by the work's end: %v", wokeEvents)
	}

	// The work stops with its process, let go while the session is idle.
	stopped := start("夜间巡检", "say watching it\nbackground 1h watch the build")
	listed(stopped, "the second session's work on the phone", func(s *sessionv1.Session) bool { return idle(s) && len(s.BackgroundTasks) == 1 })
	if _, err := phone.InterruptSession(ctx, &localv1.InterruptSessionRequest{SessionId: stopped}); err != nil {
		t.Fatalf("stop: %v", err)
	}
	listed(stopped, "the work gone with its process", func(s *sessionv1.Session) bool { return len(s.BackgroundTasks) == 0 })
	var stoppedEvents []*sessionv1.SessionEvent
	eventually(t, 30*time.Second, "the work told stopped", func() bool {
		stoppedEvents = events(stopped)
		return slices.ContainsFunc(stoppedEvents, func(e *sessionv1.SessionEvent) bool {
			b := e.GetBackgroundStopped()
			return slices.Equal(b.GetTasks(), []string{"watch the build"}) && b.GetReason() == "released"
		})
	})

	// As the app reads them (api/Models.kt: Session.backgroundTasks, TurnStarted.woken and wokenBy, SessionEvent.backgroundStopped).
	doc := map[string]json.RawMessage{
		"waiting":        appJSON(t, waiting),
		"woken":          appJSON(t, after),
		"wokenEvents":    appJSONs(t, wokeEvents),
		"stoppedEvents":  appJSONs(t, stoppedEvents),
		"stoppedSession": appJSON(t, listed(stopped, "the second session, idle", idle)),
	}
	for key, want := range map[string]string{
		"waiting":       `"backgroundTasks":["verify at 21:00"]`,
		"wokenEvents":   `"woken":true,"wokenBy":"verify at 21:00 completed"`,
		"stoppedEvents": `"backgroundStopped":{"tasks":["watch the build"],"reason":"released"}`,
	} {
		if !strings.Contains(string(doc[key]), want) {
			t.Fatalf("the app reads %s in %s: %s", want, key, doc[key])
		}
	}
	if strings.Contains(string(doc["woken"]), "backgroundTasks") {
		t.Fatalf("no work in the background once it ended: %s", doc["woken"])
	}
	if out := os.Getenv("AIDE_ANDROID_BACKGROUND_RECORD"); out != "" {
		b, _ := json.MarshalIndent(doc, "", " ")
		if err := os.WriteFile(filepath.Clean(out), append(b, '\n'), 0o644); err != nil {
			t.Fatal(err)
		}
	}
}

// newPhone is the Android app's core, as TestPersonas' (its data outside
// t.TempDir: the core has no Close), logged in to w's account as a Pixel 9;
// and w's status.
func newPhone(t *testing.T, w *ownerMac) (localv1connect.LocalServiceClient, *localv1.GetStatusResponse) {
	t.Helper()
	phone, _, st := newPhoneCore(t, w)
	return phone, st
}

// newPhoneCore is newPhone with the core itself, to ask it as the app does.
func newPhoneCore(t *testing.T, w *ownerMac) (localv1connect.LocalServiceClient, *mobile.Core, *localv1.GetStatusResponse) {
	t.Helper()
	ctx := context.Background()
	st, err := w.app.client.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	phoneDir, err := os.MkdirTemp("", "aide-phone-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { os.RemoveAll(phoneDir) })
	core, err := mobile.Start(phoneDir, slog.Default())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(core.Pause)
	phone := localv1connect.NewLocalServiceClient(&http.Client{Transport: &bearer{token: core.Token(), next: http.DefaultTransport}}, fmt.Sprintf("http://127.0.0.1:%d", core.Port()))
	if _, err := phone.LogIn(ctx, &localv1.LogInRequest{RelayUrl: st.RelayUrl, Account: testAccount, Password: testPassword, Label: "Pixel 9", Platform: "android"}); err != nil {
		t.Fatalf("phone log in: %v", err)
	}
	return phone, core, st
}

// appJSON is m as the app's JSON codec has it: protojson, compacted.
func appJSON(t *testing.T, m proto.Message) json.RawMessage {
	t.Helper()
	b, err := protojson.Marshal(m)
	if err != nil {
		t.Fatal(err)
	}
	var c bytes.Buffer
	if err := json.Compact(&c, b); err != nil {
		t.Fatal(err)
	}
	return c.Bytes()
}

func appJSONs[M proto.Message](t *testing.T, ms []M) json.RawMessage {
	t.Helper()
	parts := make([]string, len(ms))
	for i, m := range ms {
		parts[i] = string(appJSON(t, m))
	}
	return json.RawMessage("[" + strings.Join(parts, ",") + "]")
}
