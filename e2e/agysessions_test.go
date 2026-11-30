package e2e

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/agyapp/agyfixture"
)

// agyAppWorld is the environment of a machine with Antigravity (its ACP
// server, signed in) and the Antigravity app's own conversations
// (工单 #184): one in the app's database, titled; one only in its plain
// log; one an older version's encrypted file, which can't be read. Its
// server answers /usage (工单 #185), and offers its models other than
// Gemini only to a client that names itself t3-code (工单 #187).
func agyAppWorld(t *testing.T) []string {
	t.Helper()
	gemini := t.TempDir()
	os.Mkdir(filepath.Join(gemini, "antigravity-acp"), 0o700)
	os.WriteFile(filepath.Join(gemini, "antigravity-acp", "settings.json"), []byte(`{"auth":{"type":"oauth-personal"}}`), 0o600)
	app := filepath.Join(gemini, "antigravity")
	work := filepath.Join(t.TempDir(), "site")
	at := time.Now().Add(-2 * time.Hour).Truncate(time.Second)
	agyfixture.Conversation(t, app, "6a1f0c3e-2b4d-4e5f-8a9b-0c1d2e3f4a5b", "改登录页", "file:///"+strings.TrimPrefix(filepath.ToSlash(work), "/"), []agyfixture.Turn{
		{User: true, Text: "登录按钮太小了", At: at},
		{Text: "已经放大到 44px。", At: at.Add(time.Minute)},
	})
	logs := filepath.Join(app, "brain", "7b2f0c3e-2b4d-4e5f-8a9b-0c1d2e3f4a5b", ".system_generated", "logs")
	os.MkdirAll(logs, 0o755)
	os.WriteFile(filepath.Join(logs, "transcript.jsonl"), []byte(
		`{"type":"USER_INPUT","source":"USER_EXPLICIT","content":"<USER_REQUEST>写个周报</USER_REQUEST>","created_at":"`+at.Add(-24*time.Hour).UTC().Format(time.RFC3339)+`"}`+"\n"+
			`{"type":"PLANNER_RESPONSE","content":"周报写好了。"}`+"\n"), 0o644)
	os.WriteFile(filepath.Join(app, "conversations", "8c3f0c3e-2b4d-4e5f-8a9b-0c1d2e3f4a5b.pb"), []byte("\x8a\x11sealed"), 0o644)
	old := at.Add(-72 * time.Hour) // last written three days ago: listed last
	os.Chtimes(filepath.Join(app, "conversations", "8c3f0c3e-2b4d-4e5f-8a9b-0c1d2e3f4a5b.pb"), old, old)
	// Its server answers /usage with its plan's limits by group (工单 #185).
	usage := `### Session Usage\n- **Session total:** data not available yet\n\n### Quota Limits\n- **Gemini Models**\n  - **Weekly Limit Remaining:** 91% remaining (resets Oct 02, 2026, 08:22 UTC)\n- **Claude and GPT models**\n  - **Weekly Limit Remaining:** 100% remaining`
	// What only Antigravity's server does, for it alone (the world's other
	// fake agents stay as they are): its models, Gemini's, and Claude's too
	// to a client it knows, T3 Code (工单 #187).
	bin := filepath.Join(t.TempDir(), "antigravity")
	os.WriteFile(bin, []byte("#!/bin/sh\n"+
		"export FAKE_ACP_AGY_STORE='"+gemini+"' FAKE_ACP_AGENT_VERSION=1.5.2 FAKE_ACP_USAGE='"+usage+"'\n"+
		"export FAKE_ACP_OPTIONS=1 FAKE_ACP_MODELS=gemini-3.8-flash,gemini-3.8-pro FAKE_ACP_T3_MODELS=claude-opus-5-5\n"+
		"exec '"+filepath.Join(binaries(t), "fakeacp")+"' \"$@\"\n"), 0o755)
	return []string{"GEMINI_HOME=" + gemini, "AIDE_ANTIGRAVITY_BIN=" + bin}
}

// TestAntigravityAppSessions: the owner sees the conversations the
// Antigravity app keeps on each machine, this computer's in process and
// another's through the relay, and reads one end to end (工单 #184). A
// machine with no Antigravity app has none and says so (no folder); an id
// is never a path.
func TestAntigravityAppSessions(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	ctx := context.Background()
	at := time.Now().Add(-time.Hour).Truncate(time.Second)
	gemini := t.TempDir()
	agyfixture.Conversation(t, filepath.Join(gemini, "antigravity"), "6a1f0c3e-2b4d-4e5f-8a9b-0c1d2e3f4a5b", "本机的", "", []agyfixture.Turn{{User: true, Text: "这台", At: at}, {Text: "好。", At: at}})
	w := newOwnerMac(t, []string{"GEMINI_HOME=" + gemini}, &localv1.GrantSpec{})
	st, err := w.app.client.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	other := t.TempDir()
	agyfixture.Conversation(t, filepath.Join(other, "antigravity"), "7b2f0c3e-2b4d-4e5f-8a9b-0c1d2e3f4a5b", "那台的", "file:///srv/notes", []agyfixture.Turn{{User: true, Text: "那台", At: at.Add(time.Minute)}, {Text: "收到。", At: at.Add(2 * time.Minute)}})
	work, _ := w.otherMac("work-pc", []string{"GEMINI_HOME=" + other})
	w.logInMachineOnly(work, st, "work-pc")
	bare, _ := w.otherMac("bare-pc", []string{"GEMINI_HOME=" + t.TempDir()})
	w.logInMachineOnly(bare, st, "bare-pc")

	var list *localv1.ListAntigravitySessionsResponse
	eventually(t, time.Minute, "all three machines answer", func() bool {
		list, err = w.app.client.ListAntigravitySessions(ctx, &localv1.ListAntigravitySessionsRequest{})
		return err == nil && len(list.Unreachable) == 0 && len(list.Folders) == 3
	})
	var got []string
	for _, e := range list.Sessions {
		got = append(got, fmt.Sprint(e.MachineName, " ", e.Session.Title, " ", e.Session.Cwd, " ", e.Session.Source, " ", e.Session.Turns))
	}
	if want := "work-pc 那台的 /srv/notes db 2\nowner-mac 本机的  db 2"; strings.Join(got, "\n") != want {
		t.Fatalf("listed:\n%s\nwant:\n%s", strings.Join(got, "\n"), want)
	}
	folders := 0
	for _, f := range list.Folders {
		if f.Folder != "" {
			folders++
		}
	}
	if folders != 2 {
		t.Fatalf("folders: %v", list.Folders)
	}
	read := func(machine, id string) string {
		t.Helper()
		res, err := w.app.client.ReadAntigravitySession(ctx, &localv1.ReadAntigravitySessionRequest{MachineId: machine, SessionId: id, View: sessionv1.EventView_EVENT_VIEW_FULL})
		if err != nil {
			t.Fatalf("read %s on %s: %v", id, machine, err)
		}
		var out []string
		for _, e := range res.Events {
			switch k := e.Kind.(type) {
			case *sessionv1.SessionEvent_UserMessage:
				out = append(out, "user: "+k.UserMessage.Text)
			case *sessionv1.SessionEvent_AgentMessage:
				out = append(out, "agy: "+k.AgentMessage.Text)
			}
		}
		return res.Session.Title + ": " + strings.Join(out, "; ")
	}
	if got := read("work-pc", "7b2f0c3e-2b4d-4e5f-8a9b-0c1d2e3f4a5b"); got != "那台的: user: 那台; agy: 收到。" {
		t.Fatalf("work-pc's: %s", got)
	}
	if got := read("owner-mac", "6a1f0c3e-2b4d-4e5f-8a9b-0c1d2e3f4a5b"); got != "本机的: user: 这台; agy: 好。" {
		t.Fatalf("this computer's: %s", got)
	}
	if _, err := w.app.client.ReadAntigravitySession(ctx, &localv1.ReadAntigravitySessionRequest{MachineId: "work-pc", SessionId: "../../x"}); connect.CodeOf(err) != connect.CodeNotFound {
		t.Fatalf("a path for an id: %v", err)
	}
}
