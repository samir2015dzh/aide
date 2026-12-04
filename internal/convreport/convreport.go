// Package convreport keeps which Claude Code conversations on this computer
// the CLI agent's hooks have seen (docs/agent-messages.md §15.4): the
// SessionStart hook (`aide message hook claude`) records the conversation's
// key, under the agent's address, in the CLI's home; aided, listing the
// Claude app's sessions, gives a session whose conversation is recorded its
// address (c_…/<key>). Nothing is worked out from the Claude app's data:
// only a conversation the hooks reported takes messages.
package convreport

import (
	"encoding/json"
	"os"
	"path/filepath"
	"time"

	"github.com/samir2015dzh/aide/internal/flock"
)

// keep: how long a conversation stays recorded after its last start;
// most: how many are kept.
const (
	keep = 90 * 24 * time.Hour
	most = 5000
)

// Report is what the hooks recorded: the agent and its conversations,
// each with when it last started.
type Report struct {
	Agent         string               `json:"agent"`
	Conversations map[string]time.Time `json:"conversations"`
}

func file(home string) string { return filepath.Join(home, "conversations.json") }

// Load reads the report in the CLI home; an empty one when there is none.
func Load(home string) Report {
	var r Report
	if b, err := os.ReadFile(file(home)); err == nil {
		json.Unmarshal(b, &r)
	}
	if r.Conversations == nil {
		r.Conversations = map[string]time.Time{}
	}
	return r
}

// Record notes that conversation key started under agent at now, forgetting
// those not seen for 90 days (and the oldest beyond 5000), and those of
// another agent (the home logged in again as another).
func Record(home, agent, key string, now time.Time) error {
	// Each hook is a process of its own: the read, change and write are
	// under a lock on a file beside the report, or two hooks starting
	// at once would each write back what they read and one key would be
	// lost (工单 #239 I-03).
	lock, err := flock.Wait(file(home) + ".lock")
	if err != nil {
		return err
	}
	defer lock.Release()
	r := Load(home)
	if r.Agent != agent {
		r = Report{Agent: agent, Conversations: map[string]time.Time{}}
	}
	r.Conversations[key] = now.UTC()
	for k, at := range r.Conversations {
		if now.Sub(at) > keep {
			delete(r.Conversations, k)
		}
	}
	for len(r.Conversations) > most {
		var oldest string
		var at time.Time
		first := true
		for k, t := range r.Conversations {
			if first || t.Before(at) {
				oldest, at, first = k, t, false
			}
		}
		if first {
			break
		}
		delete(r.Conversations, oldest)
	}
	b, err := json.Marshal(r)
	if err != nil {
		return err
	}
	tmp := file(home) + ".tmp"
	if err := writeSynced(tmp, b, 0o600); err != nil {
		return err
	}
	return os.Rename(tmp, file(home))
}

// Address is the address of conversation key under the agent that reported
// it; "" when it was not reported.
func (r Report) Address(key string) string {
	if r.Agent == "" || key == "" {
		return ""
	}
	if _, ok := r.Conversations[key]; !ok {
		return ""
	}
	return r.Agent + "/" + key
}

// syncFile is (*os.File).Sync (a variable for tests).
var syncFile = (*os.File).Sync

// writeSynced is os.WriteFile, the data on disk when it returns: renamed
// into place, the report is whole after a power loss too, not empty
// (工单 #239, found with I-05).
func writeSynced(path string, b []byte, perm os.FileMode) error {
	f, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_TRUNC, perm)
	if err != nil {
		return err
	}
	_, err = f.Write(b)
	if err == nil {
		err = syncFile(f)
	}
	if err1 := f.Close(); err == nil {
		err = err1
	}
	return err
}
