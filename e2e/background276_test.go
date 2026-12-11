package e2e

import (
	"encoding/json"
	"slices"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// 工单 #276: a local coding session whose agent leaves work running in the
// background when its turn ends shows that work, and goes on by itself in
// a turn of its own when the work ends: running, then idle, its result the
// session's, and the turn said to be woken by what ended.
func TestBackgroundWorkWakesTheSession(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	type session struct {
		Status          string   `json:"status"`
		Result          string   `json:"result"`
		Turns           int      `json:"turns"`
		BackgroundTasks []string `json:"background_tasks"`
	}
	get := func(id string) session {
		t.Helper()
		var s session
		if err := unmarshalSession(w.cli(30*time.Second, "session", "get", id, "-o", "json").stdout, &s); err != nil {
			t.Fatal(err)
		}
		return s
	}

	s, r := w.startSession(time.Minute, "--wait", "--prompt", "say set the check up\nbackground 4s verify at 21:00")
	if r.code != 0 {
		t.Fatalf("start: %+v", r)
	}
	id := s.SessionID
	if got := get(id); got.Status != "idle" || !slices.Equal(got.BackgroundTasks, []string{"verify at 21:00"}) {
		t.Fatalf("after its turn, with work in the background: %+v", got)
	}

	eventually(t, 30*time.Second, "the turn it began by itself", func() bool {
		g := get(id)
		return g.Status == "idle" && g.Turns == 2
	})
	if got := get(id); got.Result != "woke: verify at 21:00" || len(got.BackgroundTasks) != 0 {
		t.Fatalf("after the woken turn: %+v", got)
	}

	var doc struct {
		Events []struct {
			Type    string `json:"type"`
			Turn    int    `json:"turn"`
			Status  string `json:"status"`
			Woken   bool   `json:"woken"`
			WokenBy string `json:"woken_by"`
			Asker   string `json:"asker"`
		} `json:"events"`
	}
	if err := json.Unmarshal([]byte(w.cli(30*time.Second, "session", "events", id, "-o", "json", "--limit", "1000").stdout), &doc); err != nil {
		t.Fatal(err)
	}
	var woken, ranAgain bool
	for _, e := range doc.Events {
		if e.Type == "turn_started" && e.Turn == 2 {
			woken = e.Woken && e.WokenBy == "verify at 21:00 completed" && e.Asker == ""
		}
		if e.Type == "status" && e.Turn == 2 && e.Status == "running" {
			ranAgain = true
		}
	}
	if !woken || !ranAgain {
		t.Fatalf("turn 2 woken by the work's end (%v), and running (%v): %+v", woken, ranAgain, doc.Events)
	}
}
