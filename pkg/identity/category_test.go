package identity

import (
	"testing"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
)

// The kinds as the apps tell them (@aide/core clientCategory), where a
// machine can tell them alike (工单 #284).
func TestPersonalAgent(t *testing.T) {
	for _, c := range []struct {
		label, category string
		want            bool
	}{
		{"Muse", "", true},
		{"Grok Bot (cursor.com)", "", true},
		{"Claude (claude.ai)", "", true},
		{"Jarvis", "", true},
		{"千问办公", "", true},
		{"DSH on work-pc", "", false},
		{"Codex", "", false},
		{"Claude Code", "", false},
		{"bot@work-pc", "", false},
		{"client@work-pc", "", false},
		{"client@work-pc", "personal", false},
		{"Jarvis on laptop", "personal", true},
		{"Muse", "local", false},
		{"", "", false},
	} {
		if got := PersonalAgent(&identityv1.Grant{ClientLabel: c.label, ClientCategory: c.category}); got != c.want {
			t.Errorf("%q (%q): %v, want %v", c.label, c.category, got, c.want)
		}
	}
	if PersonalAgent(nil) {
		t.Error("no grant is a personal agent")
	}
}
