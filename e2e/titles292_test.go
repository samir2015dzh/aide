package e2e

import (
	"context"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// TestClaudeNamesItsSession (所有者 2026-12-18 裁定，工单 #292 跟进：让
// Claude Code 自己改名), as the phone sees it, with a stand-in Claude Code
// that names its conversations as Claude Code does: a session Aide titled
// by default takes the title Claude Code makes up from its first prompt; a
// /rename in the conversation renames it; the owner's rename from the phone
// goes to Claude Code too and stays; a session started with a title keeps
// it, and Claude Code is given it instead of making one up.
func TestClaudeNamesItsSession(t *testing.T) {
	unixOnly(t, "the stand-in Claude Code is started by path")
	if testing.Short() {
		t.Skip("e2e")
	}
	dir := t.TempDir()
	os.WriteFile(filepath.Join(dir, "signed-in"), nil, 0o600)
	w := newOwnerMac(t, []string{
		"AIDE_CLAUDE_BIN=" + filepath.Join(binaries(t), "fakeclaude"+exe), "FAKE_CLAUDE_DIR=" + dir,
	}, &localv1.GrantSpec{Agents: []string{"claude"}})
	ctx := context.Background()
	phone, st := newPhone(t, w)

	session := func(id string) *sessionv1.Session {
		t.Helper()
		list, err := phone.ListSessions(ctx, &localv1.ListSessionsRequest{})
		if err != nil {
			return nil
		}
		if i := slices.IndexFunc(list.Sessions, func(x *sessionv1.Session) bool { return x.SessionId == id }); i >= 0 {
			return list.Sessions[i]
		}
		return nil
	}
	start := func(key, title, prompt string) string {
		t.Helper()
		var id string
		eventually(t, time.Minute, "a Claude Code session started from the phone", func() bool {
			r, err := phone.StartSession(ctx, &localv1.StartSessionRequest{MachineId: st.LocalMachineId,
				Session: &sessionv1.StartSessionRequest{IdempotencyKey: key, ProjectId: "demo", Agent: "claude", Title: title, Prompt: prompt}})
			id = r.GetSession().GetSessionId()
			return err == nil && id != ""
		})
		return id
	}
	turns := func(id string, n uint32) {
		t.Helper()
		eventually(t, 2*time.Minute, "the turn done", func() bool {
			s := session(id)
			return s.GetStatus() == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.GetProgress().GetTurnCount() == n
		})
	}
	titled := func(id, want string) {
		t.Helper()
		eventually(t, 30*time.Second, "titled "+want, func() bool { return session(id).GetTitle() == want })
	}

	byDefault := start("by-default", "", "把登录页的按钮颜色改成蓝色，并补上测试")
	turns(byDefault, 1)
	titled(byDefault, "标题：把登录页的按钮颜色改")

	if _, err := phone.SendMessage(ctx, &localv1.SendMessageRequest{SessionId: byDefault, Text: "/rename 修登录页按钮"}); err != nil {
		t.Fatal(err)
	}
	turns(byDefault, 2)
	titled(byDefault, "修登录页按钮")

	if _, err := phone.RenameSession(ctx, &localv1.RenameSessionRequest{SessionId: byDefault, Title: "所有者起的名"}); err != nil {
		t.Fatal(err)
	}
	titled(byDefault, "所有者起的名")
	eventually(t, 30*time.Second, "Claude Code renamed too", func() bool { return claudeTitled(dir, "所有者起的名") })
	if _, err := phone.SendMessage(ctx, &localv1.SendMessageRequest{SessionId: byDefault, Text: "say again"}); err != nil {
		t.Fatal(err)
	}
	turns(byDefault, 3)
	if got := session(byDefault).GetTitle(); got != "所有者起的名" {
		t.Fatalf("the owner's name after a turn: %q", got)
	}

	named := start("named", "我起的名", "把设置页的开关文案统一一下")
	turns(named, 1)
	if got := session(named).GetTitle(); got != "我起的名" {
		t.Fatalf("a given title: %q", got)
	}
	if !claudeTitled(dir, "我起的名") {
		t.Fatal("Claude Code was not given the session's title")
	}
	b, _ := os.ReadFile(filepath.Join(dir, "requests"))
	if n := strings.Count(string(b), "generate_session_title"); n != 1 {
		t.Fatalf("asked Claude Code for a title %d times:\n%s", n, b)
	}
}

// claudeTitled tells whether the stand-in Claude Code holds a conversation
// named title.
func claudeTitled(dir, title string) bool {
	files, _ := filepath.Glob(filepath.Join(dir, "title-*"))
	for _, f := range files {
		if b, _ := os.ReadFile(f); string(b) == title {
			return true
		}
	}
	return false
}
