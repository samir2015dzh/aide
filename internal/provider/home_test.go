package provider

import (
	"slices"
	"testing"
)

// TestHomeAddsItsFolderLast (工单 #191): an account's folder is added to
// what an agent runs with, after anything already naming one, and nothing
// is added without one.
func TestHomeAddsItsFolderLast(t *testing.T) {
	var h Home
	env := []string{"PATH=/bin", "CODEX_HOME=/elsewhere"}
	if got := h.WithHome(env, "CODEX_HOME"); !slices.Equal(got, env) {
		t.Fatalf("none set: %q", got)
	}
	h.SetHome("/data/accounts/codex/0123456789abcdef")
	if got := h.WithHome(env, "CODEX_HOME"); got[len(got)-1] != "CODEX_HOME=/data/accounts/codex/0123456789abcdef" || len(env) != 2 {
		t.Fatalf("one set: %q (given %q)", got, env)
	}
	h.SetHome("")
	if h.HomeDir() != "" || len(h.WithHome(env, "CODEX_HOME")) != 2 {
		t.Fatal("set back to none")
	}
}
