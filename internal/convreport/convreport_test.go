package convreport

import (
	"encoding/json"
	"fmt"
	"os"
	"sync"
	"testing"
	"time"
)

// A conversation the hooks reported has its address under the agent that
// reported it; one not reported, none. Logged in again as another agent,
// the home forgets the old one's; a conversation not started for 90 days is
// forgotten.
func TestRecord(t *testing.T) {
	home := t.TempDir()
	now := time.Date(2026, 11, 22, 10, 0, 0, 0, time.UTC)
	if a := Load(home).Address("conv-1"); a != "" {
		t.Fatalf("nothing reported: %q", a)
	}
	if err := Record(home, "c_desk", "conv-1", now.Add(-100*24*time.Hour)); err != nil {
		t.Fatal(err)
	}
	if err := Record(home, "c_desk", "conv-2", now); err != nil {
		t.Fatal(err)
	}
	r := Load(home)
	if a := r.Address("conv-2"); a != "c_desk/conv-2" {
		t.Fatalf("reported: %q", a)
	}
	if a := r.Address("conv-1"); a != "" {
		t.Fatalf("not started for 100 days: %q", a)
	}
	if a := r.Address("conv-3"); a != "" {
		t.Fatalf("never reported: %q", a)
	}
	if err := Record(home, "c_other", "conv-3", now); err != nil {
		t.Fatal(err)
	}
	if r := Load(home); r.Address("conv-2") != "" || r.Address("conv-3") != "c_other/conv-3" {
		t.Fatalf("logged in as another: %+v", r)
	}
	full := Report{Agent: "c_other", Conversations: map[string]time.Time{}}
	for i := range most + 2 {
		full.Conversations[fmt.Sprintf("k%d", i)] = now.Add(time.Duration(i) * time.Second)
	}
	b, _ := json.Marshal(full)
	os.WriteFile(file(home), b, 0o600)
	Record(home, "c_other", fmt.Sprintf("k%d", most+2), now.Add(time.Hour))
	if r := Load(home); len(r.Conversations) != most || r.Address("k0") != "" || r.Address(fmt.Sprintf("k%d", most+2)) == "" {
		t.Fatalf("kept %d, the oldest %q", len(r.Conversations), r.Address("k0"))
	}
}

func TestRecordFutureTimestampsNoInfiniteLoop(t *testing.T) {
	home := t.TempDir()
	now := time.Date(2026, 11, 22, 10, 0, 0, 0, time.UTC)
	full := Report{Agent: "c_clock", Conversations: map[string]time.Time{}}
	for i := range most + 5 {
		full.Conversations[fmt.Sprintf("f%d", i)] = now.Add(time.Duration(i+1) * time.Minute)
	}
	b, _ := json.Marshal(full)
	if err := os.WriteFile(file(home), b, 0o600); err != nil {
		t.Fatal(err)
	}
	if err := Record(home, "c_clock", "current", now); err != nil {
		t.Fatal(err)
	}
	if r := Load(home); len(r.Conversations) != most {
		t.Fatalf("kept %d conversations, want %d", len(r.Conversations), most)
	}
}

// Hooks of conversations starting at once each keep theirs: Record's read,
// change and write do not interleave with another's (工单 #239 I-03).
func TestI03RecordConcurrent(t *testing.T) {
	home := t.TempDir()
	now := time.Date(2026, 11, 22, 10, 0, 0, 0, time.UTC)
	const hooks, rounds = 8, 50
	var wg sync.WaitGroup
	errs := make(chan error, hooks*rounds)
	for h := range hooks {
		wg.Go(func() {
			for i := range rounds {
				if err := Record(home, "c_desk", fmt.Sprintf("h%d-%d", h, i), now); err != nil {
					errs <- err
				}
			}
		})
	}
	wg.Wait()
	close(errs)
	for err := range errs {
		t.Error(err)
	}
	if n := len(Load(home).Conversations); n != hooks*rounds {
		t.Fatalf("%d of %d conversations kept", n, hooks*rounds)
	}
}

// The report is on disk, whole, before it is renamed into place: after a
// power loss the rename may be there and the data not, and an empty
// report gives no conversation its address (工单 #239, found with I-05).
func TestRecordSyncedBeforeRename(t *testing.T) {
	home := t.TempDir()
	synced := map[string]int64{}
	old := syncFile
	syncFile = func(f *os.File) error {
		if st, err := f.Stat(); err == nil {
			synced[f.Name()] = st.Size()
		}
		return old(f)
	}
	t.Cleanup(func() { syncFile = old })
	if err := Record(home, "c_desk", "conv-1", time.Now()); err != nil {
		t.Fatal(err)
	}
	b, _ := os.ReadFile(file(home))
	if n, ok := synced[file(home)+".tmp"]; !ok || n != int64(len(b)) {
		t.Errorf("conversations.json synced %v with %d bytes", ok, n)
	}
}
