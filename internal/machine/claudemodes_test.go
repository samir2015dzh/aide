package machine

import (
	"cmp"
	"context"
	"strings"
	"testing"

	"connectrpc.com/connect"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/claude"
)

// claudeModes is a Claude Code that offers what Claude Code does here: its
// own modes, then the presets (工单 #200).
type claudeModes struct{ recorder }

func (r *claudeModes) Discover(ctx context.Context) provider.Info {
	i := r.recorder.Discover(ctx)
	i.Name = "claude"
	i.Modes, i.Own.Mode = claude.Modes(), claude.DefaultMode
	return i
}

// 工单 #200: a Claude Code session goes to the agent in the mode chosen,
// auto too, held to its project's preset: none chosen, it starts in the
// preset; one past it is refused, saying why and what is within it,
// never started in less; a DSH preset that is none of the three holds it
// to nothing. A change of mode while it lives is held to it too.
func TestClaudeModeWithinProject(t *testing.T) {
	for _, tc := range []struct {
		preset, mode     string
		wantMode, refuse string
	}{
		{"", "auto", "auto", ""},
		{"", "", "", ""},
		{"workspace-write", "", "workspace-write", ""},
		{"workspace-write", "acceptEdits", "acceptEdits", ""},
		{"workspace-write", "auto", "", `project "demo" holds Claude Code sessions to workspace-write, and mode "auto" goes past it: choose a mode within it (default, acceptEdits, plan, dontAsk, read-only, workspace-write), or raise the project's permission`},
		{"read-only", "danger-full-access", "", `goes past it`},
		{"danger-full-access", "bypassPermissions", "bypassPermissions", ""},
		{"plan", "auto", "auto", ""}, // DSH's own preset: no ceiling
	} {
		t.Run(cmp.Or(tc.preset, "none")+"/"+cmp.Or(tc.mode, "none"), func(t *testing.T) {
			r := &claudeModes{}
			h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"claude": r})
			if _, err := h.n.st.SetProjectDSHPreset("demo", tc.preset); err != nil {
				t.Fatal(err)
			}
			s, err := h.s.Start(context.Background(), h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "claude", Mode: tc.mode, Prompt: "say ok"})
			if tc.refuse != "" {
				if connect.CodeOf(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), tc.refuse) {
					t.Fatalf("got %v, want refused: %s", err, tc.refuse)
				}
				if r.count() != 0 {
					t.Fatal("started anyway")
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			h.wait(s.SessionId, idle)
			ceiling := tc.preset
			if tc.preset == "plan" {
				ceiling = ""
			}
			if sp := r.spec(0); sp.Mode != tc.wantMode || sp.Ceiling != ceiling {
				t.Fatalf("passed mode %q ceiling %q, want %q %q", sp.Mode, sp.Ceiling, tc.wantMode, ceiling)
			}
			if g, _ := h.s.Get(h.p, s.SessionId); g.Mode != tc.wantMode {
				t.Fatalf("the session says %q", g.Mode)
			}
			if tc.preset == "workspace-write" {
				if _, err := h.s.SetMode(context.Background(), h.p, s.SessionId, "auto"); connect.CodeOf(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "goes past it") {
					t.Fatalf("changed past the project's preset: %v", err)
				}
			}
		})
	}
}
