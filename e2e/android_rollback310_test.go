package e2e

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// TestAndroidRollback (工单 #310) rolls a session back from the Android app's
// own core, asked in the JSON the app sends: a preview to before the owner's
// second message; a file changes, and the rollback on that preview is refused
// for the reason the app looks again on; on a new one it is done, the file no
// snapshot holds kept, and the phone's events say so. What the phone was
// answered is recorded for the app's RollbackUiTest
// (AIDE_ANDROID_ROLLBACK_RECORD names the file;
// apps/android/app/src/test/resources/rollback310-recorded.json holds one).
func TestAndroidRollback(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	ctx := context.Background()
	phone, core, st := newPhoneCore(t, w)
	ask := func(method, body string) (int, json.RawMessage) {
		t.Helper()
		req, _ := http.NewRequestWithContext(ctx, "POST", fmt.Sprintf("http://127.0.0.1:%d/aide.local.v1.LocalService/%s", core.Port(), method), strings.NewReader(body))
		req.Header.Set("Authorization", "Bearer "+core.Token())
		req.Header.Set("Content-Type", "application/json")
		req.Header.Set("Connect-Protocol-Version", "1")
		res, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		b, _ := io.ReadAll(res.Body)
		var c bytes.Buffer
		if err := json.Compact(&c, b); err != nil {
			t.Fatalf("%s: %d %s", method, res.StatusCode, b)
		}
		return res.StatusCode, c.Bytes()
	}

	var id string
	eventually(t, time.Minute, "a session started from the phone", func() bool {
		r, err := phone.StartSession(ctx, &localv1.StartSessionRequest{MachineId: st.LocalMachineId,
			Session: &sessionv1.StartSessionRequest{IdempotencyKey: "rollback", ProjectId: "demo", Agent: "claude", Title: "登录页改版", Prompt: "write 方案.md 一\nsay 第一版方案写好了。"}})
		id = r.GetSession().GetSessionId()
		return err == nil && id != ""
	})
	idle := func(turns uint32) *sessionv1.Session {
		t.Helper()
		var s *sessionv1.Session
		eventually(t, time.Minute, fmt.Sprintf("idle after turn %d", turns), func() bool {
			list, err := phone.ListSessions(ctx, &localv1.ListSessionsRequest{})
			if err != nil {
				return false
			}
			for _, x := range list.Sessions {
				if x.SessionId == id {
					s = x
				}
			}
			return s.GetStatus() == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.GetProgress().GetTurnCount() == turns
		})
		return s
	}
	idle(1)
	const second = "write 方案.md 二\nwrite src/登录页.tsx two\nsay 登录页也改好了。"
	if _, err := phone.SendMessage(ctx, &localv1.SendMessageRequest{SessionId: id, Text: second, ClientMessageId: "second"}); err != nil {
		t.Fatal(err)
	}
	doc := map[string]json.RawMessage{"session": appJSON(t, idle(2))}
	machines, err := phone.ListMachines(ctx, &localv1.ListMachinesRequest{})
	if err != nil || len(machines.Machines) != 1 {
		t.Fatalf("machines: %v %v", machines, err)
	}
	doc["machine"] = appJSON(t, machines.Machines[0])

	events := func(what string, last func(*sessionv1.SessionEvent) bool) []*sessionv1.SessionEvent {
		t.Helper()
		sctx, cancel := context.WithTimeout(ctx, time.Minute)
		defer cancel()
		stream, err := phone.StreamSessionEvents(sctx, &localv1.StreamSessionEventsRequest{SessionId: id, View: sessionv1.EventView_EVENT_VIEW_BASIC})
		if err != nil {
			t.Fatal(err)
		}
		defer stream.Close()
		var got []*sessionv1.SessionEvent
		for stream.Receive() {
			got = append(got, stream.Msg())
			if last(got[len(got)-1]) {
				return got
			}
		}
		t.Fatalf("%s: %v", what, stream.Err())
		return nil
	}
	turns := events("the second turn", func(e *sessionv1.SessionEvent) bool { return e.GetTurnCompleted().GetTurn() == 2 })
	doc["events"] = appJSONs(t, turns)
	var seq uint64
	for _, e := range turns {
		if e.GetUserMessage().GetText() == second {
			seq = e.Seq
		}
	}
	if seq == 0 {
		t.Fatalf("no second message in %s", doc["events"])
	}

	wt := w.worktree(id)
	mine := filepath.Join(wt, "笔记.txt")
	write := func(name, text string) {
		t.Helper()
		if err := os.WriteFile(name, []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	write(mine, "手写的\n")
	type file struct{ Path, Change string }
	var p struct {
		Token        string
		ChangedCount int
		Changed      []file
		NewCount     int
		NewFiles     []file
	}
	preview := func() json.RawMessage {
		t.Helper()
		code, b := ask("PreviewSessionRollback", fmt.Sprintf(`{"sessionId":%q,"messageSeq":%d}`, id, seq))
		if err := json.Unmarshal(b, &p); code != 200 || err != nil {
			t.Fatalf("preview: %d %s", code, b)
		}
		return b
	}
	back := func() (int, json.RawMessage) {
		t.Helper()
		return ask("RollbackSession", fmt.Sprintf(`{"sessionId":%q,"messageSeq":%d,"previewToken":%q}`, id, seq, p.Token))
	}
	doc["preview"] = preview()
	if p.Token == "" || p.ChangedCount != 2 || p.NewCount != 1 || p.NewFiles[0].Path != "笔记.txt" {
		t.Fatalf("preview: %s", doc["preview"])
	}

	// Changed since: nothing is rolled back, for the reason the app reads.
	write(filepath.Join(wt, "方案.md"), "二，又改了\n")
	code, b := back()
	if code == 200 || !strings.Contains(string(b), `"reason":"rollback_preview_stale"`) {
		t.Fatalf("on a stale preview: %d %s", code, b)
	}
	doc["stale"] = b
	if b, _ := os.ReadFile(filepath.Join(wt, "方案.md")); string(b) != "二，又改了\n" {
		t.Fatalf("after the refused rollback: %q", b)
	}
	doc["again"] = preview()
	if !strings.Contains(string(doc["again"]), `"uncommittedCount":1`) {
		t.Fatalf("the new preview: %s", doc["again"])
	}
	code, b = back()
	if code != 200 {
		t.Fatalf("rollback: %d %s", code, b)
	}
	doc["rolledBack"] = b
	if s := idle(1); s.SessionId != id {
		t.Fatalf("after the rollback: %v", s)
	}
	if b, _ := os.ReadFile(mine); string(b) != "手写的\n" {
		t.Fatalf("the file no snapshot holds: %q", b)
	}
	if b, _ := os.ReadFile(filepath.Join(wt, "方案.md")); strings.TrimSpace(string(b)) != "一" {
		t.Fatalf("方案.md: %q", b)
	}
	if _, err := os.Stat(filepath.Join(wt, "src")); !os.IsNotExist(err) {
		t.Fatalf("src: %v", err)
	}
	doc["eventsAfter"] = appJSONs(t, events("the rollback", func(e *sessionv1.SessionEvent) bool { return e.GetRolledBack() != nil }))

	if out := os.Getenv("AIDE_ANDROID_ROLLBACK_RECORD"); out != "" {
		b, _ := json.MarshalIndent(doc, "", " ")
		if err := os.WriteFile(filepath.Clean(out), append(b, '\n'), 0o644); err != nil {
			t.Fatal(err)
		}
	}
}
