package agyapp

import (
	"database/sql"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/agyapp/agyfixture"
)

const (
	idA = "0f3c2a1e-6b7d-4c8e-9a10-111111111111"
	idB = "1f3c2a1e-6b7d-4c8e-9a10-222222222222"
	idC = "2f3c2a1e-6b7d-4c8e-9a10-333333333333"
	idD = "3f3c2a1e-6b7d-4c8e-9a10-444444444444"
)

var step = agyfixture.Step

func makeDB(t *testing.T, path, workspace string, steps [][2]any) *sql.DB {
	id := strings.TrimSuffix(filepath.Base(path), ".db")
	return agyfixture.DB(t, filepath.Dir(filepath.Dir(path)), id, workspace, steps)
}

func write(t *testing.T, path, s string) {
	t.Helper()
	os.MkdirAll(filepath.Dir(path), 0o755)
	if err := os.WriteFile(path, []byte(s), 0o644); err != nil {
		t.Fatal(err)
	}
}

func text(e *sessionv1.SessionEvent) (string, bool) {
	if u := e.GetUserMessage(); u != nil {
		return u.Text, true
	}
	return e.GetAgentMessage().GetText(), false
}

func TestListAndRead(t *testing.T) {
	home := t.TempDir()
	dir := Folder(home)
	t0 := time.Date(2026, 11, 29, 9, 0, 0, 500_000_000, time.UTC)

	// A: the database, its title in annotations (escaped, Chinese).
	makeDB(t, filepath.Join(dir, "conversations", idA+".db"), "file:///home/o/proj%20x", [][2]any{
		{14, step(19, 2, "帮我看看这个 bug", t0)},
		{7, []byte{0xff, 0x01}}, // a step of another type, not read
		{15, step(20, 1, "  好的，问题在 main.go  ", t0.Add(time.Minute))},
		{14, step(19, 1, "second ask (text in field 1)", t0.Add(2*time.Minute))},
		{15, step(20, 8, "reply in field 8", t0.Add(3*time.Minute))},
	})
	write(t, filepath.Join(dir, "annotations", idA+".pbtxt"), "title: \"\\344\\277\\256 bug \\\"x\\\"\"\nother: 1\n")

	// B: a database it can't read (no table of steps), and a plain log.
	bdb, _ := sql.Open("sqlite", "file:"+filepath.Join(dir, "conversations", idB+".db"))
	os.MkdirAll(filepath.Join(dir, "conversations"), 0o755)
	if _, err := bdb.Exec(`CREATE TABLE other (x)`); err != nil {
		t.Fatal(err)
	}
	bdb.Close()
	write(t, filepath.Join(dir, "brain", idB, ".system_generated", "logs", "transcript_full.jsonl"),
		`{"type":"SYSTEM_MESSAGE","content":"ignored","workspaces":[{"uri":"file:///home/o/other"}]}`+"\n"+
			`{"type":"USER_INPUT","source":"USER_EXPLICIT","content":"<ctx>x</ctx><USER_REQUEST>log ask</USER_REQUEST>","created_at":"2026-11-28T10:00:00Z"}`+"\n"+
			`{"type":"USER_INPUT","source":"SYSTEM","content":"not the owner's"}`+"\n"+
			`{"type":"PLANNER_RESPONSE","response":{"text":"log reply"},"createdAt":{"seconds":1795860060}}`+"\n\n")

	// C: an older version's encrypted file only.
	write(t, filepath.Join(dir, "conversations", idC+".pb"), "\x8a\x11garbage")

	// D: a plain log that isn't JSON.
	write(t, filepath.Join(dir, "brain", idD, ".system_generated", "logs", "transcript.jsonl"), "not json\n")

	// Not conversations: names that aren't ids.
	write(t, filepath.Join(dir, "conversations", "notes.db"), "")
	write(t, filepath.Join(dir, "brain", "tempmediaStorage", "x.png"), "")

	ss := List(dir)
	if len(ss) != 4 {
		t.Fatalf("listed %d, want 4: %v", len(ss), ss)
	}
	by := map[string]int{}
	for i, s := range ss {
		by[s.SessionId] = i
	}
	a := ss[by[idA]]
	if a.Title != `修 bug "x"` || a.Source != "db" || a.Error != "" || a.Turns != 4 || a.Cwd != "/home/o/proj x" {
		t.Fatalf("A: %+v", a)
	}
	if !a.CreatedAt.AsTime().Equal(t0) {
		t.Fatalf("A created %v, want %v", a.CreatedAt.AsTime(), t0)
	}
	b := ss[by[idB]]
	if b.Source != "transcript" || b.Title != "log ask" || b.Turns != 2 || b.Cwd != "/home/o/other" || b.Error != "" {
		t.Fatalf("B: %+v", b)
	}
	c := ss[by[idC]]
	if c.Source != "" || !strings.Contains(c.Error, "encrypted") || c.Title != "" {
		t.Fatalf("C: %+v", c)
	}
	d := ss[by[idD]]
	if d.Source != "" || !strings.Contains(d.Error, "can't be read yet") {
		t.Fatalf("D: %+v", d)
	}

	_, evs, err := Read(dir, idA)
	if err != nil {
		t.Fatal(err)
	}
	want := []struct {
		text string
		user bool
	}{{"帮我看看这个 bug", true}, {"好的，问题在 main.go", false}, {"second ask (text in field 1)", true}, {"reply in field 8", false}}
	if len(evs) != len(want) {
		t.Fatalf("A read %d events, want %d", len(evs), len(want))
	}
	for i, w := range want {
		got, user := text(evs[i])
		if got != w.text || user != w.user || evs[i].Seq != uint64(i+1) {
			t.Fatalf("event %d: %q user=%v seq=%d, want %q user=%v", i, got, user, evs[i].Seq, w.text, w.user)
		}
	}
	if !evs[1].Ts.AsTime().Equal(t0.Add(time.Minute)) {
		t.Fatalf("event time %v", evs[1].Ts.AsTime())
	}

	_, evs, err = Read(dir, idB)
	if err != nil || len(evs) != 2 {
		t.Fatalf("B read: %v %d", err, len(evs))
	}
	if got, _ := text(evs[1]); got != "log reply" || evs[1].Ts.AsTime().Unix() != 1795860060 {
		t.Fatalf("B reply %q at %v", got, evs[1].Ts.AsTime())
	}

	if _, _, err := Read(dir, "../../etc/passwd"); err != ErrNoSession {
		t.Fatalf("a path for an id: %v", err)
	}
	if _, _, err := Read(dir, "9f3c2a1e-6b7d-4c8e-9a10-999999999999"); err != ErrNoSession {
		t.Fatalf("no such id: %v", err)
	}
	if got := List(filepath.Join(home, "nothing")); len(got) != 0 {
		t.Fatalf("no folder: %v", got)
	}
}

// The app keeps writing while Aide reads: what it writes next is read next
// time, and reading changes none of its files.
func TestReadsWhileTheAppWrites(t *testing.T) {
	dir := Folder(t.TempDir())
	path := filepath.Join(dir, "conversations", idA+".db")
	t0 := time.Now().Add(-time.Hour).Truncate(time.Second)
	db := makeDB(t, path, "file:///C:/Users/o/repo", [][2]any{{14, step(19, 2, "first", t0)}})
	ss := List(dir)
	if len(ss) != 1 || ss[0].Turns != 1 || ss[0].Cwd != `C:\Users\o\repo` {
		t.Fatalf("first read: %v", ss)
	}
	before, _ := os.ReadFile(path)
	if _, err := db.Exec(`INSERT INTO steps VALUES (5, 15, ?)`, step(20, 1, "answer", t0.Add(time.Minute))); err != nil {
		t.Fatal(err)
	}
	time.Sleep(10 * time.Millisecond) // a new modification time
	_, evs, err := Read(dir, idA)
	if err != nil || len(evs) != 2 {
		t.Fatalf("after the app wrote: %v, %d events", err, len(evs))
	}
	if got, _ := text(evs[1]); got != "answer" {
		t.Fatalf("got %q", got)
	}
	after, _ := os.ReadFile(path)
	if string(before) != string(after) {
		t.Fatal("reading changed the database file")
	}
	// The app closed: its WAL checkpointed and gone. Still read, read-only.
	db.Close()
	if _, err := os.Stat(path + "-wal"); !os.IsNotExist(err) {
		t.Fatalf("the WAL is still there: %v", err)
	}
	_, evs, err = Read(dir, idA)
	if err != nil || len(evs) != 2 {
		t.Fatalf("with the app closed: %v, %d events", err, len(evs))
	}
	if ss := List(dir); ss[0].Source != "db" || ss[0].Error != "" {
		t.Fatalf("with the app closed: %+v", ss[0])
	}
	if _, err := os.Stat(path + "-wal"); !os.IsNotExist(err) {
		t.Fatalf("reading left a WAL: %v", err)
	}
}

func TestFilePath(t *testing.T) {
	for in, want := range map[string]string{
		"file:///home/o/a%20b":      "/home/o/a b",
		"file:///c%3A/Users/o/repo": `c:\Users\o\repo`,
		"file://server/share/x":     `\\server\share\x`,
		"https://example.com/x":     "",
		"":                          "",
	} {
		if got := filePath(in); got != want {
			t.Errorf("filePath(%q) = %q, want %q", in, got, want)
		}
	}
}

// Listing many conversations neither keeps every one read whole nor reads
// again those whose files are as they were: the owner's page lists them
// every 15 s (工单 #239 I-04).
func TestI04ListCacheBounded(t *testing.T) {
	reply := strings.Repeat("x", 100<<10)
	body := func(i int, ask string) string {
		return fmt.Sprintf(`{"type":"USER_INPUT","source":"USER_EXPLICIT","content":"<USER_REQUEST>%s %04d</USER_REQUEST>","created_at":"2026-11-28T10:00:00Z"}`+"\n"+
			`{"type":"PLANNER_RESPONSE","response":{"text":%q},"createdAt":{"seconds":1795860060}}`+"\n", ask, i, reply)
	}
	archive := func(n int) (string, []string) {
		dir := Folder(t.TempDir())
		logs := make([]string, n)
		for i := range n {
			id := fmt.Sprintf("0f3c2a1e-6b7d-4c8e-9a10-%012d", i)
			logs[i] = filepath.Join(dir, "brain", id, ".system_generated", "logs", "transcript.jsonl")
			write(t, logs[i], body(i, "ask"))
		}
		return dir, logs
	}

	// 400 conversations of 100 KiB: what is kept of them is bounded.
	dir, _ := archive(400)
	var before, after runtime.MemStats
	runtime.GC()
	runtime.ReadMemStats(&before)
	if ss := List(dir); len(ss) != 400 {
		t.Fatalf("listed %d", len(ss))
	}
	runtime.GC()
	runtime.ReadMemStats(&after)
	if kept := int64(after.HeapAlloc) - int64(before.HeapAlloc); kept > 24<<20 {
		t.Errorf("listing 400 conversations kept %d MiB", kept>>20)
	}

	// 600: listed again unchanged, none is read again. Each file is
	// rewritten with its size and time: read again, it would say ASK.
	dir, logs := archive(600)
	if ss := List(dir); len(ss) != 600 {
		t.Fatalf("listed %d", len(ss))
	}
	for i, p := range logs {
		st, err := os.Stat(p)
		if err != nil {
			t.Fatal(err)
		}
		write(t, p, body(i, "ASK"))
		os.Chtimes(p, st.ModTime(), st.ModTime())
	}
	again := 0
	for _, s := range List(dir) {
		if strings.HasPrefix(s.Title, "ASK") {
			again++
		}
	}
	if again > 0 {
		t.Errorf("%d of 600 unchanged conversations read again", again)
	}
}
