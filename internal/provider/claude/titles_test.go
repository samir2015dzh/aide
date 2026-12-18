package claude

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/provider"
)

// titleEvents reads s's events until want EventTitle have come (or a
// turn ended after which none is due: until done says so).
func titleEvents(t *testing.T, s provider.Session, want int) []provider.Event {
	t.Helper()
	var got []provider.Event
	deadline := time.After(10 * time.Second)
	for len(got) < want {
		select {
		case e := <-s.Events():
			if e.Kind == provider.EventTitle {
				got = append(got, e)
			}
		case <-deadline:
			t.Fatalf("titles %+v, want %d", got, want)
		}
	}
	return got
}

// Claude Code's renames are the session's title (所有者 2026-12-18 裁定，
// 工单 #292 跟进): not the title it says as it starts, before it answers
// initialize, nor the echo of a rename Aide asked for; a title Aide holds
// that is not its default goes to it before the first prompt.
func TestClaudeRenamesAreFollowed(t *testing.T) {
	scripted(t)
	dir := t.TempDir()
	bin := filepath.Join(dir, "claude")
	script := "#!/bin/sh\n" +
		`echo '{"type":"system","subtype":"session_title_changed","title":"它存着的旧名"}'` + "\n" +
		"read init\n" +
		`echo '{"type":"control_response","response":{"subtype":"success","request_id":"aide-init","response":{}}}'` + "\n" +
		"read rename\necho \"$rename\" > " + filepath.Join(dir, "start-rename") + "\n" +
		`echo '{"type":"system","subtype":"session_title_changed","title":"起的名"}'` + "\n" +
		"read prompt\n" +
		`echo '{"type":"system","subtype":"session_title_changed","title":"它改的名"}'` + "\n" +
		`echo '{"type":"result","subtype":"success","result":"ok","usage":{"input_tokens":1,"output_tokens":1}}'` + "\n" +
		"read rename\necho \"$rename\" > " + filepath.Join(dir, "rename") + "\n" +
		`echo '{"type":"system","subtype":"session_title_changed","title":"所有者改的名"}'` + "\n" +
		`echo '{"type":"system","subtype":"session_title_changed","title":"又改的名"}'` + "\n" +
		"sleep 2\n"
	if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	s, err := (&Provider{Binary: bin}).Start(context.Background(), provider.StartSpec{WorkDir: dir, Prompt: "hi", Title: "起的名", Env: os.Environ()})
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	got := titleEvents(t, s, 1)
	if got[0].Text != "它改的名" || got[0].Generated {
		t.Fatalf("first title %+v", got[0])
	}
	if err := s.(provider.Titler).SetTitle(context.Background(), "所有者改的名"); err != nil {
		t.Fatal(err)
	}
	got = titleEvents(t, s, 1)
	if got[0].Text != "又改的名" || got[0].Generated {
		t.Fatalf("title after the owner's %+v", got[0])
	}
	for file, want := range map[string]string{"start-rename": "起的名", "rename": "所有者改的名"} {
		b, _ := os.ReadFile(filepath.Join(dir, file))
		var r struct {
			Type    string `json:"type"`
			Request struct {
				Subtype, Title, Source string
			} `json:"request"`
		}
		if json.Unmarshal(b, &r) != nil || r.Type != "control_request" || r.Request.Subtype != "rename_session" || r.Request.Title != want || r.Request.Source != "host" {
			t.Fatalf("%s: %s", file, b)
		}
	}
}

// A new session Aide titled by default asks Claude Code for the title it
// makes up from the first prompt, after that prompt; it comes as a
// generated title.
func TestClaudeMadeUpTitle(t *testing.T) {
	scripted(t)
	dir := t.TempDir()
	bin := filepath.Join(dir, "claude")
	script := "#!/bin/sh\nread init\n" +
		`echo '{"type":"control_response","response":{"subtype":"success","request_id":"aide-init","response":{}}}'` + "\n" +
		"read prompt\nread ask\necho \"$ask\" > " + filepath.Join(dir, "ask") + "\n" +
		`echo '{"type":"control_response","response":{"subtype":"success","request_id":"aide-title","response":{"title":"登录页按钮改蓝"}}}'` + "\n" +
		`echo '{"type":"result","subtype":"success","result":"ok","usage":{"input_tokens":1,"output_tokens":1}}'` + "\nsleep 2\n"
	if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	prompt := "把登录页的按钮颜色改成蓝色，并补上测试"
	s, err := (&Provider{Binary: bin}).Start(context.Background(), provider.StartSpec{WorkDir: dir, Prompt: prompt, Title: prompt, AutoTitle: true, Env: os.Environ()})
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	got := titleEvents(t, s, 1)
	if got[0].Text != "登录页按钮改蓝" || !got[0].Generated {
		t.Fatalf("title %+v", got[0])
	}
	b, _ := os.ReadFile(filepath.Join(dir, "ask"))
	var r struct {
		Request struct {
			Subtype, Description string
			Persist              bool
		} `json:"request"`
	}
	if json.Unmarshal(b, &r) != nil || r.Request.Subtype != "generate_session_title" || r.Request.Description != prompt || !r.Request.Persist {
		t.Fatalf("asked %s", b)
	}
}

// A resumed session, or a prompt too short to title from, asks for none.
func TestClaudeAsksNoTitle(t *testing.T) {
	scripted(t)
	for name, spec := range map[string]provider.StartSpec{
		"resumed": {Prompt: "把登录页的按钮颜色改成蓝色，并补上测试", ResumeRef: "abc", AutoTitle: true},
		"short":   {Prompt: "hi", AutoTitle: true},
	} {
		t.Run(name, func(t *testing.T) {
			dir := t.TempDir()
			bin := filepath.Join(dir, "claude")
			// Everything it is sent, until its input ends.
			script := "#!/bin/sh\ncat > " + filepath.Join(dir, "in") + "\n"
			if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
				t.Fatal(err)
			}
			spec.WorkDir, spec.Env = dir, os.Environ()
			s, err := (&Provider{Binary: bin}).Start(context.Background(), spec)
			if err != nil {
				t.Fatal(err)
			}
			time.Sleep(200 * time.Millisecond)
			s.Close()
			<-s.Done()
			b, _ := os.ReadFile(filepath.Join(dir, "in"))
			lines := strings.Split(strings.TrimSpace(string(b)), "\n")
			if len(lines) != 2 || slices.ContainsFunc(lines, func(l string) bool { return strings.Contains(l, "generate_session_title") }) {
				t.Fatalf("sent %q", lines)
			}
		})
	}
}
