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

// TestCompactionNotice (工单 #292 条目 4): when an agent compacts its
// context mid-turn, the session's conversation says so where it happened, as
// the phone streams it: Claude Code (its compact_boundary line), Codex (its
// contextCompaction item and the older thread/compacted beside it: told
// once) and DeepSeek Harness, which says nothing of it over ACP and writes it
// in its session's log, where Aide finds it once the context it reports
// drops. A DSH session of the owner's own, read from its log, says its
// compaction the same way. What the phone read is recorded for the app's
// CompactionUiTest (AIDE_ANDROID_COMPACTION_RECORD names the file;
// apps/android/app/src/test/resources/compaction292-recorded.json holds one).
func TestCompactionNotice(t *testing.T) {
	unixOnly(t, "its fake codex is a shell script")
	if testing.Short() {
		t.Skip("e2e")
	}
	dir, dshHome := t.TempDir(), t.TempDir()
	os.WriteFile(filepath.Join(dir, "signed-in"), nil, 0o600)
	codex := filepath.Join(dir, "codex")
	os.WriteFile(codex, []byte(`#!/bin/sh
case "$1" in
--version) echo "codex-cli 0.178.0";;
login) echo "Logged in using ChatGPT";;
*) FAKE_CODEX_COMMANDS=1 exec `+filepath.Join(binaries(t), "fakecodex")+` "$@";;
esac
`), 0o755)
	w := newOwnerMac(t, []string{
		"AIDE_CLAUDE_BIN=" + filepath.Join(binaries(t), "fakeclaude"+exe), "FAKE_CLAUDE_DIR=" + dir,
		"AIDE_CODEX_BIN=" + codex,
		"AIDE_DEEPSEEK_BIN=" + filepath.Join(binaries(t), "fakeacp"+exe), "FAKE_ACP_STATE=" + t.TempDir(), "DSH_HOME=" + dshHome,
	}, &localv1.GrantSpec{Agents: []string{"claude", "codex", "deepseek"}})
	ctx := context.Background()
	phone, st := newPhone(t, w)

	// A session started from the phone, done with its first turn; its events as its page streams them.
	run := func(agent, title, prompt string) (*sessionv1.Session, []*sessionv1.SessionEvent) {
		t.Helper()
		var id string
		eventually(t, time.Minute, "a "+agent+" session started from the phone", func() bool {
			r, err := phone.StartSession(ctx, &localv1.StartSessionRequest{MachineId: st.LocalMachineId,
				Session: &sessionv1.StartSessionRequest{IdempotencyKey: title, ProjectId: "demo", Agent: agent, Title: title, Prompt: prompt}})
			id = r.GetSession().GetSessionId()
			return err == nil && id != ""
		})
		var s *sessionv1.Session
		eventually(t, 2*time.Minute, agent+"'s turn done", func() bool {
			list, err := phone.ListSessions(ctx, &localv1.ListSessionsRequest{})
			if err != nil {
				return false
			}
			i := slices.IndexFunc(list.Sessions, func(x *sessionv1.Session) bool { return x.SessionId == id })
			if i < 0 || list.Sessions[i].Status != sessionv1.SessionStatus_SESSION_STATUS_IDLE || list.Sessions[i].GetProgress().GetTurnCount() != 1 {
				return false
			}
			s = list.Sessions[i]
			return true
		})
		stream, err := phone.StreamSessionEvents(ctx, &localv1.StreamSessionEventsRequest{SessionId: id, View: sessionv1.EventView_EVENT_VIEW_BASIC})
		if err != nil {
			t.Fatal(err)
		}
		var evs []*sessionv1.SessionEvent
		for stream.Receive() {
			evs = append(evs, stream.Msg())
		}
		if err := stream.Err(); err != nil {
			t.Fatal(err)
		}
		return s, evs
	}
	// Where the compactions are in the conversation: the kinds of events around them, in order.
	compactedIn := func(what string, evs []*sessionv1.SessionEvent, want int) {
		t.Helper()
		var kinds []string
		n := 0
		for _, e := range evs {
			switch {
			case e.GetStatus().GetReason() == "compacted":
				if e.GetStatus().GetStatus() != sessionv1.SessionStatus_SESSION_STATUS_UNSPECIFIED || e.Seq == 0 {
					t.Fatalf("%s: a compaction changes no status, and is kept: %v", what, e)
				}
				n++
				kinds = append(kinds, "compacted")
			case e.GetUserMessage() != nil:
				kinds = append(kinds, "user")
			case e.GetAgentMessage() != nil:
				kinds = append(kinds, "agent")
			}
		}
		if n != want {
			t.Fatalf("%s: %d compactions told, want %d: %v", what, n, want, kinds)
		}
		if want > 0 && (kinds[0] != "user" || kinds[len(kinds)-1] != "agent") {
			t.Fatalf("%s: the compaction between the prompt and the reply: %v", what, kinds)
		}
	}

	prompt := "请把这个工单拆成几步做完，做完前先把上下文压一下\ncompact-now"
	claude, claudeEvents := run("claude", "压缩 · Claude Code", prompt)
	compactedIn("Claude Code", claudeEvents, 1)
	_, codexEvents := run("codex", "压缩 · Codex", prompt)
	compactedIn("Codex", codexEvents, 1)
	dsh, deepEvents := run("deepseek", "压缩 · DSH", "context-size 131072\nsay 先看一遍\ncompact\nsay 压缩后接着做完了")
	compactedIn("DSH", deepEvents, 1)
	// A turn that does not compact says nothing of it.
	_, plain := run("claude", "不压缩", "hello")
	compactedIn("no compaction", plain, 0)

	// The owner's own DSH session, read from its log on this machine.
	writeDSHLog(t, dshHome, map[string]any{"id": "desktop-c1", "cwd": w.repo}, append(dshTurn(0, 1, "整理一下这个仓库的文档", "整理好了。"),
		dshEvents(6, dshEvent("compaction/start", map[string]any{"compactionId": "k", "turn": 1}), dshEvent("compaction/end", map[string]any{"compactionId": "k", "turn": 1}))...))
	native, err := phone.ReadDSHSession(ctx, &localv1.ReadDSHSessionRequest{MachineId: st.LocalMachineId, SessionId: "desktop-c1", View: sessionv1.EventView_EVENT_VIEW_BASIC})
	if err != nil {
		t.Fatal(err)
	}
	if n := slices.IndexFunc(native.Events, func(e *sessionv1.SessionEvent) bool { return e.GetStatus().GetReason() == "compacted" }); n < 0 {
		t.Fatalf("the DSH session's own compaction: %v", native.Events)
	}

	// As the app reads them (api/Models.kt: SessionEvent.status, StatusChanged.reason).
	doc := map[string]json.RawMessage{
		"claude":       appJSON(t, claude),
		"claudeEvents": appJSONs(t, claudeEvents),
		"codexEvents":  appJSONs(t, codexEvents),
		"dsh":          appJSON(t, dsh),
		"dshEvents":    appJSONs(t, deepEvents),
		"dshNative":    appJSON(t, native.Session),
		"nativeEvents": appJSONs(t, native.Events),
	}
	for _, key := range []string{"claudeEvents", "codexEvents", "dshEvents", "nativeEvents"} {
		if !strings.Contains(string(doc[key]), `"status":{"reason":"compacted"}`) {
			t.Fatalf("the app reads the compaction in %s: %s", key, doc[key])
		}
	}
	if out := os.Getenv("AIDE_ANDROID_COMPACTION_RECORD"); out != "" {
		b, _ := json.MarshalIndent(doc, "", " ")
		b = []byte(strings.ReplaceAll(string(b), w.repo, "/work/demo")) // no test machine's folder in the app's fixture
		if err := os.WriteFile(filepath.Clean(out), append(b, '\n'), 0o644); err != nil {
			t.Fatal(err)
		}
	}
}
