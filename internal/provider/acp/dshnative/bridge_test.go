package dshnative

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// A prompt Aide sent through the bridge (its rpcId starts "aide-")
// is the owner's; one typed in DSH itself, or another tool's, names no one.
func TestUserMessageFromAide(t *testing.T) {
	home := t.TempDir()
	viaAide := ev("user/message", map[string]any{"id": "m2", "role": "user", "content": text("from Aide"),
		"source": map[string]any{"kind": "user", "rpcId": "aide-01abc"}}, "surfaceOp", "append")
	viaOther := ev("user/message", map[string]any{"id": "m3", "role": "user", "content": text("from the web page"),
		"source": map[string]any{"kind": "user", "rpcId": "web-7"}}, "surfaceOp", "append")
	writeSession(t, home, map[string]any{"id": "s"}, true, events(0, userMsg("typed in DSH"), viaAide, viaOther))
	_, evs, err := Read(home, "s")
	if err != nil {
		t.Fatal(err)
	}
	var got []string
	for _, e := range evs {
		if m, ok := e.Kind.(*sessionv1.SessionEvent_UserMessage); ok {
			got = append(got, m.UserMessage.Text+"|"+m.UserMessage.From)
		}
	}
	want := []string{"typed in DSH|", "from Aide|owner", "from the web page|"}
	if len(got) != len(want) {
		t.Fatalf("%v", got)
	}
	for i := range want {
		if got[i] != want[i] {
			t.Errorf("%d: %q, want %q", i, got[i], want[i])
		}
	}
	if _, _, err := Held(home, "nope"); err != ErrNotFound {
		t.Errorf("Held of an unknown session: %v", err)
	}
	if held, _, err := Held(home, "s"); err != nil || held {
		t.Errorf("Held of a session nothing has open: %v %v", held, err)
	}
}

// The files Aide sent with a message (工单 #315) come back as its attachments,
// its pictures among them, not a second time as "[image]"; words of the
// person's own that only look like the list stay words, and a picture added
// in DSH is still named.
func TestUserMessageWithFiles(t *testing.T) {
	home := t.TempDir()
	list := "看图\n\n[Aide] Attached files, saved on this machine outside the worktree:\n- /d/a (1).png (image/png, 12.0 KiB, shown as an image)\n- C:\\d\\n.txt (text/plain, 3 bytes)"
	msg := func(rpc string, content ...any) map[string]any {
		return ev("user/message", map[string]any{"id": "m" + rpc, "role": "user", "content": content, "source": map[string]any{"kind": "user", "rpcId": rpc}}, "surfaceOp", "append")
	}
	block := func(s string) map[string]any { return map[string]any{"type": "text", "text": s} }
	img := map[string]any{"type": "image", "mediaType": "image/png", "data": "AAAA"}
	quote := "你说的「[Aide] Attached files, saved on this machine outside the worktree:\n- 」是什么"
	writeSession(t, home, map[string]any{"id": "s"}, true, events(0, msg("aide-1", block(list), img), msg("aide-2", block(quote)), msg("web-1", block("in DSH"), img)))
	_, evs, err := Read(home, "s")
	if err != nil {
		t.Fatal(err)
	}
	var got []*sessionv1.UserMessage
	for _, e := range evs {
		if m := e.GetUserMessage(); m != nil {
			got = append(got, m)
		}
	}
	if len(got) != 3 || got[0].Text != list || len(got[1].Attachments) != 0 || got[1].Text != quote || got[2].Text != "in DSH\n[image]" {
		t.Fatalf("%v", got)
	}
	a := got[0].Attachments
	if len(a) != 2 || a[0].Name != "a (1).png" || a[0].Path != "/d/a (1).png" || a[0].Size != 12<<10 || !a[0].Image || a[1].Name != "n.txt" || a[1].Size != 3 || a[1].Image {
		t.Fatalf("attachments: %v", a)
	}
}

// Preparing: DSH's configuration backed up (not its sessions or packages),
// the plugin's package written; nothing DSH reads changes.
func TestPrepareBridge(t *testing.T) {
	home := t.TempDir()
	for name, body := range map[string]string{
		"cordis.patch.yml":                       "a: 1\n",
		"settings.json":                          "{}",
		"profiles/desktop/package.json":          `{"dsh":{"profile":{"bundles":[]}}}`,
		"profiles/desktop/cordis.patch.yml":      "- insert: []\n",
		"profiles/desktop/node_modules/x/a.json": "{}",
		"profiles/acp/package.json":              "{}",
		"sessions/p/s/session.v4.jsonl":          "{}\n",
	} {
		os.MkdirAll(filepath.Dir(filepath.Join(home, name)), 0o700)
		os.WriteFile(filepath.Join(home, name), []byte(body), 0o600)
	}
	before := snapshot(t, home)
	p, err := PrepareBridge(home, time.Date(2026, 11, 19, 6, 0, 0, 0, time.UTC))
	if err != nil {
		t.Fatal(err)
	}
	want := []string{"cordis.patch.yml", "profiles/acp/package.json", "profiles/desktop/cordis.patch.yml", "profiles/desktop/package.json", "settings.json"}
	if !p.DesktopProfile || strings.Join(p.BackedUp, ",") != filepath.FromSlash(strings.Join(want, ",")) {
		t.Fatalf("backed up %v (desktop profile %v)", p.BackedUp, p.DesktopProfile)
	}
	if b, _ := os.ReadFile(filepath.Join(p.Backup, "profiles", "desktop", "package.json")); string(b) != `{"dsh":{"profile":{"bundles":[]}}}` {
		t.Fatalf("backup: %q", b)
	}
	if st, err := os.Stat(p.Package); err != nil || st.Size() == 0 || !strings.HasSuffix(p.Package, ".tgz") || filepath.Dir(p.Package) != BridgeDir(home) {
		t.Fatalf("package %s: %v", p.Package, err)
	}
	// What DSH reads is as it was (only aide-bridge/ is new).
	after := snapshot(t, home)
	for k, v := range before {
		if k != home && after[k] != v { // the home itself gained aide-bridge/
			t.Errorf("%s changed", k)
		}
	}
	for k := range after {
		if _, ok := before[k]; !ok && !strings.HasPrefix(k, BridgeDir(home)) {
			t.Errorf("new file %s", k)
		}
	}
	if _, err := PrepareBridge(filepath.Join(home, "nope"), time.Now()); err == nil {
		t.Error("no DSH home: no error")
	}
}

// An agent's message reads in Aide as it was written: the bridge's preface
// for the model is not part of it.
func TestUserMessageFromAgentWithoutPreface(t *testing.T) {
	home := t.TempDir()
	prefaced := ev("user/message", map[string]any{"id": "m2", "role": "user",
		"content": text("[Aide] A message (msg_01abc) from the agent Muse (c_muse), through the owner's Aide. To answer, call aide_message_send.\n\nhow far?"),
		"source":  map[string]any{"kind": "user", "rpcId": "aide-01abc"}}, "surfaceOp", "append")
	typed := ev("user/message", map[string]any{"id": "m3", "role": "user", "content": text("[Aide] A message typed in DSH\n\nkept"),
		"source": map[string]any{"kind": "user"}}, "surfaceOp", "append")
	writeSession(t, home, map[string]any{"id": "s"}, true, events(0, prefaced, typed))
	_, evs, err := ReadAs(home, "s", func(string) (string, string) { return "c_muse", "Muse" })
	if err != nil {
		t.Fatal(err)
	}
	var got []string
	for _, e := range evs {
		if m, ok := e.Kind.(*sessionv1.SessionEvent_UserMessage); ok {
			got = append(got, m.UserMessage.Text+"|"+m.UserMessage.From)
		}
	}
	if want := "how far?|c_muse;[Aide] A message typed in DSH\n\nkept|"; strings.Join(got, ";") != want {
		t.Fatalf("%q, want %q", strings.Join(got, ";"), want)
	}
}
