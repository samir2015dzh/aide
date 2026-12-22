package e2e

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/local/v1/localv1connect"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// 工单 #306, end to end with real binaries: three of the owner's sessions
// break off (stopped by hand, the agent's process killed from outside, its
// quota used up), and the phone (the Android app's own core) reads each with
// its true reason, worked out by the apps from what the machine says already.
// The phone puts one away: the desktop's list has it put away, also after
// aided restarts, and it is back by itself once the session breaks off
// again. The phone goes on with each, in the same session, as the app's 继续
// does: asked twice, it runs once, and the agent resumes its conversation. A
// session on a machine that is offline can't go on: the call fails, and the
// phone still lists it. What the phone read is recorded for the app's
// InterruptionsUiTest (AIDE_ANDROID_UNFINISHED_RECORD names the file;
// apps/android/app/src/test/resources/unfinished306-recorded.json holds one).
func TestUnfinishedSessions306(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	gemini := func() []string {
		return []string{"AIDE_GEMINI_BIN=" + filepath.Join(binaries(t), "fakeacp"), "FAKE_ACP_STATE=" + filepath.Join(t.TempDir(), "fakeacp")}
	}
	w := newOwnerMac(t, gemini(), &localv1.GrantSpec{Agents: []string{"gemini"}})
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	phone, home := newPhone(t, w)

	start := func(machine, project, title, prompt string) string {
		t.Helper()
		var id string
		eventually(t, time.Minute, title+" started", func() bool {
			r, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{MachineId: machine, Session: &sessionv1.StartSessionRequest{
				IdempotencyKey: title, Agent: "gemini", ProjectId: project, Title: title, Prompt: prompt}})
			if err == nil {
				id = r.Session.SessionId
			}
			return err == nil
		})
		return id
	}
	read := func(c localv1connect.LocalServiceClient, id, what string, ok func(*sessionv1.Session) bool) *sessionv1.Session {
		t.Helper()
		var got *sessionv1.Session
		eventually(t, time.Minute, what, func() bool {
			res, err := c.ListSessions(ctx, &localv1.ListSessionsRequest{})
			if err != nil {
				return false
			}
			i := slices.IndexFunc(res.Sessions, func(s *sessionv1.Session) bool { return s.SessionId == id })
			if i < 0 || !ok(res.Sessions[i]) {
				return false
			}
			got = res.Sessions[i]
			return true
		})
		return got
	}
	broke := func(kind sessionv1.FailureKind) func(*sessionv1.Session) bool {
		return func(s *sessionv1.Session) bool { return s.GetProgress().GetLastFailure().GetKind() == kind }
	}
	const (
		byHand = sessionv1.FailureKind_FAILURE_KIND_INTERRUPTED
		exited = sessionv1.FailureKind_FAILURE_KIND_AGENT_CRASHED
		quota  = sessionv1.FailureKind_FAILURE_KIND_QUOTA
	)

	stop := func(id string) {
		t.Helper()
		read(w.app.client, id, "at work", func(s *sessionv1.Session) bool {
			return s.Status == sessionv1.SessionStatus_SESSION_STATUS_RUNNING && strings.Contains(s.GetProgress().GetLastMessageExcerpt(), "开工了")
		})
		if _, err := w.app.client.InterruptSession(ctx, &localv1.InterruptSessionRequest{SessionId: id}); err != nil {
			t.Fatal(err)
		}
	}
	const work = "say 开工了\nshell echo ready\nsleep 10m"
	stopped := start(home.LocalMachineId, "demo", "改登录页", work)
	stop(stopped)
	pidFile := filepath.Join(t.TempDir(), "pid")
	killed := ""
	if runtime.GOOS == "windows" { // no $PPID there: the agent ends itself
		killed = start(home.LocalMachineId, "demo", "整理测试", "say 开工了\ncrash")
	} else {
		killed = start(home.LocalMachineId, "demo", "整理测试", fmt.Sprintf("say 开工了\nshell echo $PPID > %[1]s.new && mv %[1]s.new %[1]s\nsleep 10m", pidFile))
		eventually(t, time.Minute, "the agent's process id", func() bool { _, err := os.Stat(pidFile); return err == nil })
		b, _ := os.ReadFile(pidFile)
		pid, err := strconv.Atoi(strings.TrimSpace(string(b)))
		if err != nil {
			t.Fatal(err)
		}
		killProcess(pid)
	}
	spent := start(home.LocalMachineId, "demo", "写发布说明", "say 开工了\nquota 2h")

	three := []*sessionv1.Session{
		read(phone, stopped, "stopped by hand, on the phone", broke(byHand)),
		read(phone, killed, "its process gone, on the phone", broke(exited)),
		read(phone, spent, "out of quota, on the phone", broke(quota)),
	}
	if three[2].Progress.LastFailure.ResetsAt == nil {
		t.Fatalf("the quota's reset: %v", three[2].Progress.LastFailure)
	}

	// Put away from the phone: so on the desktop too, and still once aided restarted.
	if r, err := phone.SetInterruptionDismissed(ctx, &sessionv1.SetInterruptionDismissedRequest{SessionId: spent, Dismissed: true}); err != nil || !r.Session.GetInterruptionDismissed() {
		t.Fatalf("put away: %v %v", r, err)
	}
	away := func(s *sessionv1.Session) bool { return s.InterruptionDismissed && broke(quota)(s) }
	read(w.app.client, spent, "put away on the desktop", away)
	w.restartOwner(false)
	read(w.app.client, spent, "still put away after the restart", away)
	dismissed := read(phone, spent, "and on the phone", away)
	// It breaks off again: back by itself.
	eventually(t, time.Minute, "asked again", func() bool {
		_, err := phone.SendMessage(ctx, &localv1.SendMessageRequest{SessionId: spent, Text: "quota 3h", ClientMessageId: "again"})
		return err == nil
	})
	read(phone, spent, "back after the new interruption", func(s *sessionv1.Session) bool { return !s.InterruptionDismissed && broke(quota)(s) })

	// 继续, from the phone: twice (a double tap), run once, in the same session, the agent's conversation resumed.
	const goOn = "继续刚才没做完的任务。"
	count := func() int {
		res, err := phone.ListSessions(ctx, &localv1.ListSessionsRequest{})
		if err != nil {
			t.Fatal(err)
		}
		return len(res.Sessions)
	}
	before := count()
	for _, id := range []string{stopped, killed, spent} {
		s := read(phone, id, "read before going on", func(*sessionv1.Session) bool { return true })
		key := fmt.Sprintf("continue-%s-%d", id, s.Progress.LastEventSeq)
		for range 2 {
			if _, err := phone.SendMessage(ctx, &localv1.SendMessageRequest{SessionId: id, Text: goOn, ClientMessageId: key}); err != nil {
				t.Fatalf("continue %s: %v", s.Title, err)
			}
		}
		read(phone, id, s.Title+" went on and ended well", func(s *sessionv1.Session) bool {
			return s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.GetProgress().GetLastFailure() == nil
		})
		ev, err := phone.ListSessionEvents(ctx, &localv1.ListSessionEventsRequest{SessionId: id})
		if err != nil {
			t.Fatal(err)
		}
		asked := 0
		for _, e := range ev.Events {
			if e.GetUserMessage().GetText() == goOn {
				asked++
			}
		}
		if first := slices.ContainsFunc(ev.Events, func(e *sessionv1.SessionEvent) bool {
			return strings.Contains(e.GetUserMessage().GetText(), "say 开工了")
		}); asked != 1 || !first {
			t.Fatalf("%s: asked to go on %d times, its first prompt there %v", s.Title, asked, first)
		}
		if _, err := phone.SendMessage(ctx, &localv1.SendMessageRequest{SessionId: id, Text: "history"}); err != nil {
			t.Fatal(err)
		}
		read(phone, id, s.Title+"'s agent has its earlier turns", func(s *sessionv1.Session) bool {
			_, n, ok := strings.Cut(s.GetProgress().GetLastMessageExcerpt(), "history: ")
			return ok && n[0] >= '2'
		})
	}
	if n := count(); n != before {
		t.Fatalf("%d sessions, %d before: going on started another", n, before)
	}

	// On a machine that is offline: it can't go on, and stays listed with its reason.
	other, _ := w.otherMac("work-mac", gemini())
	daemon := w.logs[len(w.logs)-1]
	st := w.logInMachineOnly(other, home, "work-mac")
	if _, err := other.AddProject(ctx, &localv1.AddProjectRequest{MachineId: st.LocalMachineId, ProjectId: "billing", Path: gitRepo(t, map[string]string{"README.md": "# billing\n"})}); err != nil {
		t.Fatal(err)
	}
	there := start(st.LocalMachineId, "billing", "对账脚本", work)
	stop(there)
	read(phone, there, "stopped on work-mac, on the phone", broke(byHand))
	scr := &heldScreen{sessions: map[string]*sessionv1.Session{}}
	scr.follow(ctx, t, phone)
	onScreen := func() (s *sessionv1.Session) { scr.mu.Lock(); defer scr.mu.Unlock(); return scr.sessions[there] }
	eventually(t, time.Minute, "on the phone's screen", func() bool { return broke(byHand)(onScreen()) })
	daemon.stop()
	eventually(t, time.Minute, "work-mac offline on the phone", func() bool {
		res, err := phone.ListMachines(ctx, &localv1.ListMachinesRequest{})
		return err == nil && slices.ContainsFunc(res.Machines, func(m *localv1.Machine) bool { return m.MachineId == st.LocalMachineId && !m.Online })
	})
	_, err := phone.SendMessage(ctx, &localv1.SendMessageRequest{SessionId: there, Text: goOn, ClientMessageId: "continue-there"})
	if connect.CodeOf(err) != connect.CodeUnavailable {
		t.Fatalf("going on with a session on an offline machine: %v", err)
	}
	t.Log("offline:", err)
	offline := onScreen() // as the app holds it, from its watch
	if !broke(byHand)(offline) {
		t.Fatalf("not listed with its reason any more: %v", offline)
	}

	if out := os.Getenv("AIDE_ANDROID_UNFINISHED_RECORD"); out != "" {
		doc := map[string]json.RawMessage{"broken": appJSONs(t, three), "dismissed": appJSON(t, dismissed), "offline": appJSON(t, offline)}
		b, _ := json.MarshalIndent(doc, "", " ")
		if err := os.WriteFile(filepath.Clean(out), append(b, '\n'), 0o644); err != nil {
			t.Fatal(err)
		}
	}
}
