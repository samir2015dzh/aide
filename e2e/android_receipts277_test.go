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

// TestAndroidUnfinishedTurn (工单 #277) is the Android app's end of a
// session whose turn ended without its work being done, as the app reads it
// (protojson) from the core it runs: an agent's session 点检工单 #18, started
// under the name muse expecting a pull request, says its branch tasks still
// run and ends its turn — unfinished, why, and its receipt sent to muse; a
// second session of the agent's, done, has neither the mark nor anything but
// a receipt of work done. What the phone read is recorded for the app's
// UnfinishedUiTest (AIDE_ANDROID_UNFINISHED_RECORD names the file;
// apps/android/app/src/test/resources/unfinished277-recorded.json holds one).
func TestAndroidUnfinishedTurn(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	ctx := context.Background()
	phone, _ := newPhone(t, w)

	start := func(args ...string) string {
		t.Helper()
		s, r := w.startSession(30*time.Second, append([]string{"--as", "muse"}, args...)...)
		if s.SessionID == "" {
			t.Fatalf("start: %+v", r)
		}
		return s.SessionID
	}
	unfinished := start("--expect-pr", "--title", "点检工单 #18", "--prompt", "say 采集端与主系统两个分支任务还在跑，待收拢后跑验证、开成对 PR。")
	done := start("--title", "例行巡检", "--prompt", "say 巡检做完了，没有发现问题。")

	// The session as the phone's list has it, its receipt sent.
	listed := func(id string) *sessionv1.Session {
		t.Helper()
		var s *sessionv1.Session
		eventually(t, time.Minute, "the session's receipt sent, on the phone", func() bool {
			list, err := phone.ListSessions(ctx, &localv1.ListSessionsRequest{})
			if err != nil {
				return false
			}
			i := slices.IndexFunc(list.Sessions, func(x *sessionv1.Session) bool { return x.SessionId == id })
			if i < 0 {
				return false
			}
			s = list.Sessions[i]
			rs := s.GetReceipt().GetRecipients()
			return s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && len(rs) == 1 && rs[0].State == sessionv1.ReceiptRecipient_STATE_SENT
		})
		return s
	}
	stream, err := phone.StreamSessionEvents(ctx, &localv1.StreamSessionEventsRequest{SessionId: unfinished, View: sessionv1.EventView_EVENT_VIEW_BASIC})
	if err != nil {
		t.Fatal(err)
	}
	var events []*sessionv1.SessionEvent
	for stream.Receive() {
		events = append(events, stream.Msg())
	}
	if err := stream.Err(); err != nil {
		t.Fatal(err)
	}

	// As the app reads them (api/Models.kt: Session.unfinished, receipt, expectPullRequest).
	doc := map[string]json.RawMessage{
		"unfinished":       appJSON(t, listed(unfinished)),
		"done":             appJSON(t, listed(done)),
		"unfinishedEvents": appJSONs(t, events),
	}
	for key, want := range map[string][]string{
		"unfinished": {
			`"expectPullRequest":true`,
			`"unfinished":{"turn":1,"reasons":[{"kind":"KIND_SAYS_UNFINISHED","detail":"采集端与主系统两个分支任务还在跑，待收拢后跑验证、开成对 PR。"},{"kind":"KIND_NO_PULL_REQUEST","detail":"aide/`,
			`"receipt":{"turn":1,"kind":"turn_unfinished","recipients":[{"inbox":"c_`,
			`"name":"muse","state":"STATE_SENT"`,
		},
		"done": {`"receipt":{"turn":1,"kind":"turn_done","recipients":[{"inbox":"c_`, `"state":"STATE_SENT"`},
	} {
		for _, want := range want {
			if !strings.Contains(string(doc[key]), want) {
				t.Fatalf("the app reads %s in %s: %s", want, key, doc[key])
			}
		}
	}
	if strings.Contains(string(doc["done"]), `"unfinished"`) {
		t.Fatalf("a session whose work is done is not unfinished: %s", doc["done"])
	}
	if out := os.Getenv("AIDE_ANDROID_UNFINISHED_RECORD"); out != "" {
		b, _ := json.MarshalIndent(doc, "", " ")
		if err := os.WriteFile(filepath.Clean(out), append(b, '\n'), 0o644); err != nil {
			t.Fatal(err)
		}
	}
}
