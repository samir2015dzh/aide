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

// 工单 #317, end to end with real binaries and the real plugin: the DSH
// sessions Aide makes don't pile up in DSH Desktop's list.
//
//	① One an agent (Muse) dispatched ends; it stays, its receipt taken, until
//	  Muse acknowledges that receipt; then it leaves the lists of Aide and of
//	  DSH Desktop, archived, and opens from the archive with what was said.
//	② One DSH made whose start then failed never gets a message: it is
//	  deleted, disk and sidebar, once DSH Desktop was started again.
//	③ The owner's own stay as they are: made in DSH Desktop, used or blank,
//	  and one the owner started from Aide.
func TestDSHSessionsTidied317(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	ctx := context.Background()
	home := t.TempDir()
	profile := filepath.Join(home, "profiles", "desktop")
	if err := os.MkdirAll(profile, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(profile, "package.json"), []byte(`{"dependencies":{"@aide/dsh-bridge":"0.9.0"}}`), 0o600); err != nil {
		t.Fatal(err)
	}
	host := startDSHHostScript(t, "dsh-native-host.mjs", home, "")
	// Offered as Aide finds it, and no more by DSH Desktop itself.
	const gone = `["magpie","gone"]`
	w := newOwnerMac(t, []string{"DSH_HOME=" + home, "AIDE_DEEPSEEK_BIN=" + filepath.Join(binaries(t), "fakeacp"+exe), "FAKE_ACP_STATE=" + t.TempDir(),
		"AIDE_DSH_DESKTOP_APP=DSH Desktop e2e none", "AIDE_DSH_ARCHIVE_AFTER=1s", "FAKE_ACP_CONFIG=1", "FAKE_ACP_PRESETS=",
		"FAKE_ACP_PROVIDERS=" + asJSON([]any{map[string]any{"id": "model", "groups": []any{map[string]any{"name": "Magpie", "models": []any{map[string]string{"value": gone, "name": "Gone"}}}}}})},
		&localv1.GrantSpec{Agents: []string{"deepseek"}})
	muse := w.addAgent("Muse", &localv1.GrantSpec{Agents: []string{"deepseek"}})
	cli := func(args ...string) result {
		return run(t, muse, time.Minute, filepath.Join(w.bin, "aide"), args...)
	}
	start := func(args ...string) sessionJSON {
		t.Helper()
		r := cli(append([]string{"session", "start", "--project", "demo", "--agent", "deepseek", "-o", "json"}, args...)...)
		s := firstSession(r.stdout)
		if s.SessionID == "" {
			t.Fatalf("start: %+v", r)
		}
		return s
	}
	const seconds = 10 * time.Second

	// The owner's: one in use and a blank one made in DSH Desktop, one started from Aide.
	made := func() string {
		t.Helper()
		host.ask(t, map[string]any{"create": w.repo})
		return host.next(t, "a session of the owner's", func(m map[string]any) bool { return m["created"] != nil })["created"].(string)
	}
	used, blank := made(), made()
	host.ask(t, map[string]any{"type": map[string]string{"sessionId": used, "text": "mine"}})
	st, err := w.app.client.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	mine, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{MachineId: st.LocalMachineId,
		Session: &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "deepseek", Title: "The owner's", Prompt: "from the app"}})
	if err != nil {
		t.Fatal(err)
	}

	// ①
	s := start("--title", "Dispatched", "--prompt", "do it")
	get := func(id string) sessionJSON {
		return firstSession(cli("session", "get", id, "-o", "json").stdout)
	}
	eventually(t, time.Minute, "the dispatched session done", func() bool { s = get(s.SessionID); return s.Status == "idle" && s.Ref != "" })
	var receipt string
	eventually(t, time.Minute, "its receipt in Muse's inbox", func() bool {
		var l messageList
		json.Unmarshal([]byte(cli("message", "list", "-o", "json").stdout), &l)
		for _, m := range l.Messages {
			if m.News != nil && m.News.SessionID == s.SessionID && m.News.Kind == "turn_done" {
				receipt = m.ID
			}
		}
		return receipt != ""
	})
	time.Sleep(35 * time.Second) // past aided's next look (every 30 s)
	if got := get(s.SessionID); got.Status != "idle" {
		t.Fatalf("its receipt taken, not acknowledged: %+v", got)
	}
	if r := cli("message", "ack", receipt); r.code != 0 {
		t.Fatalf("ack: %+v", r)
	}
	eventually(t, 75*time.Second, "archived in Aide once acknowledged", func() bool { return get(s.SessionID).Status == "archived" })
	if r := cli("session", "list", "-o", "json"); r.code != 0 || strings.Contains(r.stdout, s.SessionID) {
		t.Fatalf("still in the list: %+v", r)
	}
	if r := cli("session", "list", "--archived", "-o", "json"); !strings.Contains(r.stdout, s.SessionID) {
		t.Fatalf("not among the archived: %+v", r)
	}
	if got := get(s.SessionID); !strings.Contains(got.Result, "you said: do it") {
		t.Fatalf("its record: %+v", got)
	}
	eventually(t, 45*time.Second, "it archived in DSH Desktop", func() bool {
		var ok bool
		host.sidebar(t, "the sidebar", seconds, func(rows map[string]sidebarRow) bool { ok = rows[s.Ref].Archived; return true })
		return ok
	})

	// ②
	shell := start("--title", "Never sent", "--prompt", "lost", "--model", gone)
	eventually(t, time.Minute, "its start failed", func() bool { shell = get(shell.SessionID); return shell.LastFailure != nil })
	var left string
	host.sidebar(t, "the shell left in DSH", seconds, func(rows map[string]sidebarRow) bool {
		for id, r := range rows {
			if r.Title == "Never sent" && !slices.ContainsFunc(r.Texts, func(s string) bool { return strings.Contains(s, "lost") }) {
				left = id
			}
		}
		return left != ""
	})
	folder := func(id string) bool {
		m, _ := filepath.Glob(filepath.Join(home, "sessions", "*", id))
		return len(m) > 0
	}
	if !folder(left) {
		t.Fatal("the shell is not on DSH's disk")
	}
	host.stop()
	host = startDSHHostScript(t, "dsh-native-host.mjs", home, "")
	eventually(t, 75*time.Second, "the shell deleted after DSH Desktop was started again", func() bool { return !folder(left) })

	// ③, and ① again: opened from DSH's archive.
	for _, id := range []string{used, blank, s.Ref} {
		if !folder(id) {
			t.Fatalf("session %s is gone from DSH's disk", id)
		}
		host.ask(t, map[string]any{"open": id})
	}
	host.sidebar(t, "the owner's as they were, the archived one readable, the shell gone", seconds, func(rows map[string]sidebarRow) bool {
		_, still := rows[left]
		return !still && rows[used].Open && !rows[used].Archived && slices.Contains(rows[used].Texts, "you said: mine") &&
			rows[blank].Open && !rows[blank].Archived && len(rows[blank].Texts) == 0 &&
			rows[s.Ref].Open && rows[s.Ref].Archived && slices.ContainsFunc(rows[s.Ref].Texts, func(s string) bool { return strings.Contains(s, "you said: do it") })
	})
	l, err := w.app.client.ListSessions(ctx, &localv1.ListSessionsRequest{})
	if err != nil {
		t.Fatal(err)
	}
	if i := slices.IndexFunc(l.Sessions, func(x *sessionv1.Session) bool { return x.SessionId == mine.Session.SessionId }); i < 0 || l.Sessions[i].Status != sessionv1.SessionStatus_SESSION_STATUS_IDLE {
		t.Fatalf("the owner's session from Aide: %v", l.Sessions)
	}
}
