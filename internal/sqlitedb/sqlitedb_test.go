package sqlitedb

import (
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"
)

// The checkpointer looks less often while nothing is written, and at its
// interval again once something is.
func TestCheckpointerBacksOffWhileIdle(t *testing.T) {
	path := filepath.Join(t.TempDir(), "db.sqlite")
	db, err := Open(path, []string{"CREATE TABLE t (v INTEGER)"})
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	type ckptEvent struct {
		end time.Time
		dur time.Duration
	}
	var mu sync.Mutex
	var events []ckptEvent
	since := func(i int) []ckptEvent {
		mu.Lock()
		defer mu.Unlock()
		return slices.Clone(events[i:])
	}
	// 25 ms: well above Windows timer resolution (~15.6 ms), which at a
	// smaller interval blurs writing and idle together.
	c, err := StartCheckpointer(path, db, 25*time.Millisecond, func(d time.Duration) {
		mu.Lock()
		events = append(events, ckptEvent{end: time.Now(), dur: d})
		mu.Unlock()
	})
	if err != nil {
		t.Fatal(err)
	}
	defer c.Close()
	// Wait for the first checkpoint so lazy sql.Open / cold disk I/O on a
	// busy runner does not masquerade as zero idle checkpoints (工单 #253).
	for deadline := time.Now().Add(10 * time.Second); len(since(0)) < 1; time.Sleep(10 * time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatal("no initial checkpoint within 10 s")
		}
	}
	idleStart := len(since(0))
	time.Sleep(time.Second)
	// At 25 ms it would be ~40; backing off (25, 50, 100, … ms) it is ~5.
	idle := len(since(idleStart))
	if idle > 10 {
		t.Fatalf("%d checkpoints in 1 s of nothing written", idle)
	}
	// Writing: the wait it had backed off to runs out, then it is back at
	// the interval (counted after that warm-up, while writes go on).
	write := func(d time.Duration) {
		for stop := time.Now().Add(d); time.Now().Before(stop); time.Sleep(2 * time.Millisecond) {
			if _, err := db.Exec("INSERT INTO t VALUES (1)"); err != nil {
				t.Fatal(err)
			}
		}
	}
	// Warm-up: until two checkpoints ran after the writes began (the first
	// ends the backed-off wait, however long the timers made it), not for
	// a fixed time: on a slow runner the wait can outlast one.
	started := len(since(0))
	for deadline := time.Now().Add(10 * time.Second); len(since(started)) < 2; {
		if time.Now().After(deadline) {
			t.Fatalf("no checkpoint in 10 s of writes after %d idle", idle)
		}
		write(50 * time.Millisecond)
	}
	before := len(since(0))
	// Collect at least 5 busy checkpoints rather than fixing 1 s of wall clock,
	// so slow disk flushes on Windows CI never starve the sample count.
	for deadline := time.Now().Add(10 * time.Second); len(since(before)) < 5; {
		if time.Now().After(deadline) {
			t.Fatalf("only %d checkpoints in 10 s of writes (%d in 1 s of nothing)", len(since(before)), idle)
		}
		write(50 * time.Millisecond)
	}
	busy := since(before)
	// Measure the timer sleep between checkpoints (start[i] - end[i-1]), not
	// end-to-end wall time, so slow PRAGMA wal_checkpoint I/O is excluded.
	var waits []time.Duration
	for i := 1; i < len(busy); i++ {
		w := busy[i].end.Add(-busy[i].dur).Sub(busy[i-1].end)
		if w < 0 {
			w = 0
		}
		waits = append(waits, w)
	}
	slices.Sort(waits)
	if len(waits) < 4 || waits[len(waits)/2] > 200*time.Millisecond {
		t.Fatalf("%d checkpoints during writes, timer waits %v (%d in 1 s of nothing)", len(busy), waits, idle)
	}
}

// 工单 #253: consecutive WAL cycles that each write the exact same number of
// frames must still reset the checkpointer wait to interval (via WAL header
// checkpoint sequence / salts), never falsely backing off.
func TestCheckpointerDoesNotBackOffOnSameFrameCountCycle(t *testing.T) {
	path := filepath.Join(t.TempDir(), "db.sqlite")
	db, err := Open(path, []string{"CREATE TABLE t (v INTEGER)"})
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	ch := make(chan time.Duration, 64)
	var mu sync.Mutex
	var ends []time.Time
	var durs []time.Duration
	c, err := StartCheckpointer(path, db, 25*time.Millisecond, func(d time.Duration) {
		mu.Lock()
		ends = append(ends, time.Now())
		durs = append(durs, d)
		mu.Unlock()
		select {
		case ch <- d:
		default:
		}
	})
	if err != nil {
		t.Fatal(err)
	}
	defer c.Close()
	// Wait for the initial checkpoint, then perform 6 single-row writes, one
	// after each checkpoint completes. Every cycle resets the WAL to frame 1
	// with the same frame count.
	select {
	case <-ch:
	case <-time.After(5 * time.Second):
		t.Fatal("timed out waiting for initial checkpoint")
	}
	for i := 0; i < 6; i++ {
		if _, err := db.Exec("INSERT INTO t VALUES (?)", i); err != nil {
			t.Fatal(err)
		}
		select {
		case <-ch:
		case <-time.After(5 * time.Second):
			t.Fatalf("timed out waiting for checkpoint after write %d", i)
		}
	}
	mu.Lock()
	defer mu.Unlock()
	// After 6 identical-frame-count cycles, wait must still be near interval
	// (25 ms), nowhere near backed-off 25*2^5 = 800 ms.
	lastWait := ends[len(ends)-1].Add(-durs[len(durs)-1]).Sub(ends[len(ends)-2])
	if lastWait > 250*time.Millisecond {
		t.Fatalf("checkpointer backed off despite writes in identical-frame cycles: last wait %v", lastWait)
	}
}

// 工单 #198: AddColumn adds a column a table lacks, and leaves one it has (no "duplicate column"); a migration that
// fails says which, and where the database stood.
func TestAddColumnAndFailureWords(t *testing.T) {
	dir := t.TempDir()
	db, err := Open(filepath.Join(dir, "a.db"), []string{"CREATE TABLE t (a INTEGER)", AddColumn("t", "b", "TEXT NOT NULL DEFAULT ''")})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := db.Exec("INSERT INTO t (a, b) VALUES (1, 'x')"); err != nil {
		t.Fatal(err)
	}
	db.Close()
	// Already there (a database that has the column another way): passed over.
	db, err = Open(filepath.Join(dir, "b.db"), []string{"CREATE TABLE t (a INTEGER, b TEXT)", AddColumn("t", "b", "TEXT NOT NULL DEFAULT ''")})
	if err != nil {
		t.Fatal(err)
	}
	var v int
	db.QueryRow("PRAGMA user_version").Scan(&v)
	db.Close()
	if v != 2 {
		t.Fatalf("user_version %d", v)
	}
	_, err = Open(filepath.Join(dir, "c.db"), []string{"CREATE TABLE t (a INTEGER)", "\n  CREATE TABLE t (a INTEGER);"})
	if err == nil || !strings.Contains(err.Error(), "migration 2 (database at 0 of 2; CREATE TABLE t (a INTEGER);)") {
		t.Fatalf("failure: %v", err)
	}
}

func TestFileURISpecialCharsPreservesPragmas(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "dir#1%20")
	path := filepath.Join(dir, "a#b%20.db")
	db, err := Open(path, []string{"CREATE TABLE t (v INTEGER)"})
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	var mode string
	if err := db.QueryRow("PRAGMA journal_mode").Scan(&mode); err != nil || !strings.EqualFold(mode, "wal") {
		t.Fatalf("journal_mode = %q, err = %v", mode, err)
	}
	var fk int
	if err := db.QueryRow("PRAGMA foreign_keys").Scan(&fk); err != nil || fk != 1 {
		t.Fatalf("foreign_keys = %d, err = %v", fk, err)
	}
	rd, err := OpenReader(path)
	if err != nil {
		t.Fatal(err)
	}
	defer rd.Close()
	var qo int
	if err := rd.QueryRow("PRAGMA query_only").Scan(&qo); err != nil || qo != 1 {
		t.Fatalf("query_only = %d, err = %v", qo, err)
	}
}

// A RESTART checkpoint holds the writer's lock while it waits for readers:
// with a reader on an older snapshot, a write in the meantime waited as
// long as the writer waits (busy_timeout) and failed with SQLITE_BUSY, or
// barely made it. The checkpointer waits for readers briefly instead
// (工单 #239 I-L09).
func TestIL09RestartCheckpointLetsTheWriterIn(t *testing.T) {
	path := filepath.Join(t.TempDir(), "db.sqlite")
	db, err := Open(path, []string{"CREATE TABLE t (b BLOB)"})
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	db.Exec("PRAGMA wal_autocheckpoint=0")
	blob := make([]byte, 1<<20)
	for range walLimit>>20 + 2 {
		if _, err := db.Exec("INSERT INTO t VALUES (?)", blob); err != nil {
			t.Fatal(err)
		}
	}
	rdb, err := OpenReader(path)
	if err != nil {
		t.Fatal(err)
	}
	defer rdb.Close()
	tx, err := rdb.Begin()
	if err != nil {
		t.Fatal(err)
	}
	defer tx.Rollback()
	var n int
	tx.QueryRow("SELECT count(*) FROM t").Scan(&n) // a snapshot, held
	db.Exec("INSERT INTO t VALUES (x'00')")        // newer than it
	checkpoints := make(chan struct{}, 1)
	ck, err := StartCheckpointer(path, db, 200*time.Millisecond, func(time.Duration) {
		select {
		case checkpoints <- struct{}{}:
		default:
		}
	})
	if err != nil {
		t.Fatal(err)
	}
	defer ck.Close()
	<-checkpoints // the first, PASSIVE or not, is done: the next, RESTART, waits for the reader
	time.Sleep(300 * time.Millisecond)
	// The reader holds its snapshot until this write is done (or 8 s).
	time.AfterFunc(8*time.Second, func() { tx.Rollback() })
	start := time.Now()
	_, err = db.Exec("INSERT INTO t VALUES (x'01')")
	waited := time.Since(start)
	tx.Rollback()
	// Up to the writer's 5 s, it fails or barely makes it.
	if err != nil || waited > 3*time.Second {
		t.Fatalf("write during the checkpoint: %v after %v", err, waited)
	}
}
