package claude

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"google.golang.org/protobuf/proto"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// transcriptLines are n turns of a long session: the owner's prompt, a
// reply with a tool call, and its result (result bytes long).
func transcriptLines(from, n, result int) []byte {
	var b strings.Builder
	line := func(v map[string]any) {
		j, _ := json.Marshal(v)
		b.Write(j)
		b.WriteByte('\n')
	}
	for i := from; i < from+n; i++ {
		ts := time.Date(2026, 12, 1, 0, 0, 0, 0, time.UTC).Add(time.Duration(i) * time.Second).Format(time.RFC3339Nano)
		id := fmt.Sprintf("t%d", i)
		line(map[string]any{"type": "user", "timestamp": ts, "message": map[string]any{"role": "user", "content": fmt.Sprintf("step %d", i)}})
		line(map[string]any{"type": "assistant", "timestamp": ts, "message": map[string]any{"role": "assistant", "content": []any{
			map[string]any{"type": "text", "text": fmt.Sprintf("running step %d", i)},
			map[string]any{"type": "tool_use", "id": id, "name": "Bash", "input": map[string]any{"command": "go test ./..."}}}}})
		line(map[string]any{"type": "user", "timestamp": ts, "message": map[string]any{"role": "user", "content": []any{
			map[string]any{"type": "tool_result", "tool_use_id": id, "content": strings.Repeat("o", result)}}}})
	}
	return []byte(b.String())
}

// fresh reads path with nothing kept: as every read did before 工单 #246.
func fresh(t testing.TB, path string) []*sessionv1.SessionEvent {
	t.Helper()
	transcripts.Lock()
	delete(transcripts.m, path)
	transcripts.Unlock()
	evs, err := readTranscript(path)
	if err != nil {
		t.Fatal(err)
	}
	return evs
}

func sameEvents(t *testing.T, what string, got, want []*sessionv1.SessionEvent) {
	t.Helper()
	if len(got) != len(want) {
		t.Fatalf("%s: %d events, want %d", what, len(got), len(want))
	}
	for i := range got {
		if !proto.Equal(got[i], want[i]) {
			t.Fatalf("%s: event %d: %v, want %v", what, i, got[i], want[i])
		}
	}
}

// TestTranscriptReadKept (工单 #246): a transcript read again unchanged, or
// grown, reads as a fresh read of it does — a line still being written
// shown once whole — and one replaced or cut is read whole again; what a
// caller does with the events it got never changes what is kept.
func TestTranscriptReadKept(t *testing.T) {
	path := filepath.Join(t.TempDir(), "s.jsonl")
	os.WriteFile(path, transcriptLines(0, 3, 10), 0o600)
	read := func() []*sessionv1.SessionEvent {
		t.Helper()
		evs, err := readTranscript(path)
		if err != nil {
			t.Fatal(err)
		}
		return evs
	}
	first := read()
	sameEvents(t, "first", first, fresh(t, path))
	first = read()
	first[0] = nil // the caller's own slice
	sameEvents(t, "unchanged", read(), fresh(t, path))

	f, _ := os.OpenFile(path, os.O_APPEND|os.O_WRONLY, 0)
	more := transcriptLines(3, 1, 10)
	cut := len(more) - 7
	f.Write(more[:cut]) // its last line half written
	sameEvents(t, "half a line", read(), fresh(t, path))
	f.Write(more[cut:])
	f.Close()
	grown := read()
	sameEvents(t, "grown", grown, fresh(t, path))
	if len(grown) != 4*4 {
		t.Fatalf("grown: %d events", len(grown))
	}

	// Rewritten, the same size: from the start (its end differs).
	b, _ := os.ReadFile(path)
	os.WriteFile(path, []byte(strings.Replace(string(b), "step 0", "step 9", 1)), 0o600)
	os.Chtimes(path, time.Now().Add(time.Second), time.Now().Add(time.Second))
	b, _ = os.ReadFile(path)
	b = append(b[:len(b)-30], []byte(strings.Repeat("x", 29)+"\n")...)
	os.WriteFile(path, b, 0o600)
	os.Chtimes(path, time.Now().Add(2*time.Second), time.Now().Add(2*time.Second))
	sameEvents(t, "rewritten", read(), fresh(t, path))
	// Cut short, then replaced by another file.
	os.WriteFile(path, transcriptLines(0, 1, 10), 0o600)
	sameEvents(t, "cut", read(), fresh(t, path))
	other := path + ".new"
	os.WriteFile(other, transcriptLines(5, 2, 10), 0o600)
	os.Rename(other, path)
	sameEvents(t, "replaced", read(), fresh(t, path))
}

// TestTranscriptReadCost measures following a long session (工单 #246: its
// cost against the read before it): each read's time, a fresh read of the
// whole transcript as before against the kept one, and the bytes of what a
// client is sent, the last page again as before against what came after the
// last event it has.
func TestTranscriptReadCost(t *testing.T) {
	if testing.Short() {
		t.Skip("measurement")
	}
	const turns, result, page = 3000, 4096, 200
	path := filepath.Join(t.TempDir(), "long.jsonl")
	os.WriteFile(path, transcriptLines(0, turns, result), 0o600)
	fi, _ := os.Stat(path)
	timed := func(f func() []*sessionv1.SessionEvent) (time.Duration, []*sessionv1.SessionEvent) {
		const n = 5
		var evs []*sessionv1.SessionEvent
		start := time.Now()
		for range n {
			evs = f()
		}
		return time.Since(start) / n, evs
	}
	size := func(evs []*sessionv1.SessionEvent) (n int) {
		for _, e := range evs {
			n += proto.Size(e)
		}
		return n
	}
	before, all := timed(func() []*sessionv1.SessionEvent { return fresh(t, path) })
	readTranscript(path)
	quiet, _ := timed(func() []*sessionv1.SessionEvent { evs, _ := readTranscript(path); return evs })
	f, _ := os.OpenFile(path, os.O_APPEND|os.O_WRONLY, 0)
	f.Write(transcriptLines(turns, 1, result))
	f.Close()
	start := time.Now()
	grown, _ := readTranscript(path)
	appended := time.Since(start)
	freshGrown, _ := timed(func() []*sessionv1.SessionEvent { return fresh(t, path) })
	newOnes := grown[len(all):]
	t.Logf("long session: %d turns, %.1f MB transcript, %d events", turns, float64(fi.Size())/(1<<20), len(all))
	t.Logf("read unchanged: before %v, now %v", before.Round(time.Microsecond), quiet.Round(time.Microsecond))
	t.Logf("read after one turn appended: before %v, now %v", freshGrown.Round(time.Microsecond), appended.Round(time.Microsecond))
	t.Logf("sent per follow: before the last %d events again, %d bytes; after the last event, %d bytes (%d events)",
		page, size(grown[len(grown)-page:]), size(newOnes), len(newOnes))
	sameEvents(t, "measured", grown, fresh(t, path))
}
