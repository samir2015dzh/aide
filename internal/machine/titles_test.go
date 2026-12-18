package machine

import (
	"context"
	"testing"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// The agent names its conversation (所有者 2026-12-18 裁定，工单 #292 跟进：
// 让 Claude Code 自己改名): a title it made up replaces only Aide's default
// one, from the first prompt; a rename replaces any, the owner's too. The
// owner's rename stops it making one up, and what it named the session is
// audited as the agent's doing.
func TestAgentNamesItsSession(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	title := func(id string) string {
		t.Helper()
		s, err := h.s.Get(owner, id)
		if err != nil {
			t.Fatal(err)
		}
		return s.Title
	}

	byDefault := h.start("made-up-title 登录页按钮改蓝\nsay ok")
	h.wait(byDefault, idle)
	if got := title(byDefault); got != "登录页按钮改蓝" {
		t.Fatalf("made up over the default title: %q", got)
	}
	if !h.rec.spec(-1).AutoTitle {
		t.Fatal("a session titled by default is not the agent's to title")
	}
	h.send(byDefault, "made-up-title 又想了一个\nsay ok")
	h.wait(byDefault, idle)
	if got := title(byDefault); got != "登录页按钮改蓝" {
		t.Fatalf("made up again: %q", got)
	}
	h.send(byDefault, "rename 它改的名\nsay ok")
	h.wait(byDefault, idle)
	if got := title(byDefault); got != "它改的名" {
		t.Fatalf("renamed: %q", got)
	}

	sess, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Title: "我起的名", Prompt: "made-up-title 不该用\nsay ok"})
	if err != nil {
		t.Fatal(err)
	}
	named := sess.SessionId
	h.wait(named, idle)
	if got := title(named); got != "我起的名" {
		t.Fatalf("made up over a given title: %q", got)
	}
	if h.rec.spec(-1).AutoTitle {
		t.Fatal("a given title is the agent's to title")
	}
	h.send(named, "rename 它改的\nsay ok")
	h.wait(named, idle)
	if got := title(named); got != "它改的" {
		t.Fatalf("renamed over a given title: %q", got)
	}

	renamed := h.start("say one")
	h.wait(renamed, idle)
	if _, err := h.s.Rename(ctx, owner, renamed, "所有者的名"); err != nil {
		t.Fatal(err)
	}
	h.send(renamed, "made-up-title 不该用\nsay ok")
	h.wait(renamed, idle)
	if got := title(renamed); got != "所有者的名" {
		t.Fatalf("made up over the owner's: %q", got)
	}
	if m := h.s.loadSessionMeta(renamed); m.TitleBy != titleSet {
		t.Fatalf("renamed by the owner: title by %q", m.TitleBy)
	}

	var agentRenames int
	for _, r := range h.auditOf("session.rename") {
		if r.Detail != "" {
			agentRenames++
			if r.Subject != "fake" {
				t.Fatalf("audited as %q: %+v", r.Subject, r)
			}
		}
	}
	if agentRenames != 3 {
		t.Fatalf("%d renames by the agent audited", agentRenames)
	}
}
