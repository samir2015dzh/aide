// Package sqlitedb opens SQLite databases with sane defaults and applies
// embedded, ordered migrations.
package sqlitedb

import (
	"database/sql"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"time"

	_ "modernc.org/sqlite"
)

// addColumnPrefix marks a migration AddColumn wrote.
const addColumnPrefix = "-- aide:add-column\n"

// AddColumn is a migration that adds a column to a table unless the table
// has it already. SQLite's ALTER TABLE ADD COLUMN has no IF NOT EXISTS; a
// database a migration's order left with the column (工单 #198) must not
// fail on it.
func AddColumn(table, column, decl string) string {
	return addColumnPrefix + table + "\n" + column + "\n" + decl
}

// apply runs one migration in tx.
func apply(tx *sql.Tx, m string) error {
	rest, ok := strings.CutPrefix(m, addColumnPrefix)
	if !ok {
		_, err := tx.Exec(m)
		return err
	}
	parts := strings.SplitN(rest, "\n", 3)
	if len(parts) != 3 {
		return fmt.Errorf("malformed AddColumn migration")
	}
	table, column, decl := parts[0], parts[1], parts[2]
	var n int
	if err := tx.QueryRow("SELECT count(*) FROM pragma_table_info(?) WHERE name = ?", table, column).Scan(&n); err != nil {
		return err
	}
	if n > 0 {
		return nil
	}
	_, err := tx.Exec(fmt.Sprintf("ALTER TABLE %s ADD COLUMN %s %s", table, column, decl))
	return err
}

// firstLine is a migration's first line of SQL, to name it in an error.
func firstLine(m string) string {
	if rest, ok := strings.CutPrefix(m, addColumnPrefix); ok {
		return "add column " + strings.Join(strings.SplitN(rest, "\n", 3)[:2], ".")
	}
	for _, l := range strings.Split(m, "\n") {
		if l = strings.TrimSpace(l); l != "" {
			return l
		}
	}
	return ""
}

// fileURI builds a SQLite file: URI for path with query parameters, escaping
// %, ?, and # so special characters in the filesystem path cannot split or
// truncate the URI query string.
func fileURI(path, query string) string {
	p := strings.NewReplacer("%", "%25", "?", "%3F", "#", "%23").Replace(filepath.ToSlash(path))
	if query == "" {
		return "file:" + p
	}
	return "file:" + p + "?" + query
}

// Open opens (creating if needed) the database at path and applies
// migrations whose index is above the stored user_version.
//
// The stored user_version counts the migrations applied, so migrations are
// only ever appended: one inserted before others released shifts them, and a
// database already past it runs a migration it has applied (工单 #198).
func Open(path string, migrations []string) (*sql.DB, error) {
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return nil, err
	}
	dsn := fileURI(path, "_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)&_pragma=foreign_keys(1)&_pragma=synchronous(NORMAL)")
	db, err := sql.Open("sqlite", dsn)
	if err != nil {
		return nil, err
	}
	db.SetMaxOpenConns(1)
	var v int
	if err := db.QueryRow("PRAGMA user_version").Scan(&v); err != nil {
		db.Close()
		return nil, err
	}
	for i := v; i < len(migrations); i++ {
		tx, err := db.Begin()
		if err != nil {
			db.Close()
			return nil, err
		}
		if err := apply(tx, migrations[i]); err != nil {
			tx.Rollback()
			db.Close()
			return nil, fmt.Errorf("migration %d (database at %d of %d; %s): %w", i+1, v, len(migrations), firstLine(migrations[i]), err)
		}
		if _, err := tx.Exec(fmt.Sprintf("PRAGMA user_version = %d", i+1)); err != nil {
			tx.Rollback()
			db.Close()
			return nil, err
		}
		if err := tx.Commit(); err != nil {
			db.Close()
			return nil, err
		}
	}
	return db, nil
}

// OpenReader opens a pool of read-only connections to a database that Open
// already created. In WAL mode they read concurrently with the single
// writer connection instead of queueing behind its transactions.
func OpenReader(path string) (*sql.DB, error) {
	dsn := fileURI(path, "_pragma=busy_timeout(5000)&_pragma=query_only(1)&_pragma=foreign_keys(1)")
	db, err := sql.Open("sqlite", dsn)
	if err != nil {
		return nil, err
	}
	db.SetMaxOpenConns(runtime.NumCPU())
	db.SetMaxIdleConns(runtime.NumCPU())
	if err := db.Ping(); err != nil {
		db.Close()
		return nil, err
	}
	return db, nil
}

// Checkpointer moves WAL content into the database file from its own
// connection, so that the writer never does it inside a commit (SQLite's
// automatic checkpoint runs in the committing connection).
//
// PASSIVE checkpoints never block anyone, but while readers keep coming
// they never let the WAL wrap around, so under a steady event stream it
// grew to 3.7 GB and I/O on it stalled the writer for over a minute. Past
// walLimit the checkpointer therefore runs RESTART, which waits briefly
// for readers and makes the next commit start the WAL from the
// beginning; journal_size_limit then trims the file.
type Checkpointer struct {
	db   *sql.DB
	stop chan struct{}
	done chan struct{}
}

const walLimit = 64 << 20

// StartCheckpointer turns off automatic checkpoints on writer and
// checkpoints path every interval; observe, if set, gets each duration.
func StartCheckpointer(path string, writer *sql.DB, interval time.Duration, observe func(time.Duration)) (*Checkpointer, error) {
	if _, err := writer.Exec("PRAGMA wal_autocheckpoint=0"); err != nil {
		return nil, err
	}
	if _, err := writer.Exec(fmt.Sprintf("PRAGMA journal_size_limit=%d", walLimit)); err != nil {
		return nil, err
	}
	// RESTART holds the writer's lock while it waits for readers, for as
	// long as its busy_timeout, twice: well within the writer's own 5 s,
	// or a write meanwhile fails with SQLITE_BUSY (工单 #239 I-L09).
	db, err := sql.Open("sqlite", fileURI(path, "_pragma=busy_timeout(1000)"))
	if err != nil {
		return nil, err
	}
	db.SetMaxOpenConns(1)
	c := &Checkpointer{db: db, stop: make(chan struct{}), done: make(chan struct{})}
	go func() {
		defer close(c.done)
		// Idle (no frame written since the last look), it looks less and
		// less often, up to idleCheckpoint: a daemon that waits wakes for it
		// a few times a minute, not five times a second (docs/resident.md §4).
		wait := interval
		t := time.NewTimer(wait)
		defer t.Stop()
		var last [2]int64
		var lastStamp [12]byte
		for {
			select {
			case <-c.stop:
				db.Exec("PRAGMA wal_checkpoint(TRUNCATE)")
				return
			case <-t.C:
			}
			mode := "PASSIVE"
			if st, err := os.Stat(path + "-wal"); err == nil && st.Size() > walLimit {
				mode = "RESTART"
			}
			start := time.Now()
			var busy int
			var frames [2]int64 // in the WAL, and checkpointed
			err := db.QueryRow("PRAGMA wal_checkpoint("+mode+")").Scan(&busy, &frames[0], &frames[1])
			stamp := walStamp(path + "-wal")
			if observe != nil {
				observe(time.Since(start))
			}
			if err == nil && busy == 0 && frames == last && stamp == lastStamp && frames[0] == frames[1] {
				wait = min(2*wait, max(interval, idleCheckpoint))
			} else {
				wait = interval
			}
			last = frames
			lastStamp = stamp
			t.Reset(wait)
		}
	}()
	return c, nil
}

// walStamp returns bytes 12..24 of the SQLite WAL header (checkpoint sequence
// number plus salt-1 and salt-2). SQLite changes these whenever a new write
// restarts the WAL from frame 1 after a full checkpoint, so two consecutive
// cycles with identical frame counts are never mistaken for idle (工单 #253).
func walStamp(walPath string) [12]byte {
	var b [12]byte
	f, err := os.Open(walPath)
	if err != nil {
		return b
	}
	defer f.Close()
	_, _ = f.ReadAt(b[:], 12)
	return b
}

// idleCheckpoint: the longest wait between checkpoints of a database that
// nothing writes; the first write after it waits at most that long for its
// checkpoint, the WAL keeping it meanwhile.
const idleCheckpoint = 10 * time.Second

// Close runs a final checkpoint (call it before closing the writer).
func (c *Checkpointer) Close() error {
	close(c.stop)
	<-c.done
	return c.db.Close()
}
