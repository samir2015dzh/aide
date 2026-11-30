// Package agyfixture writes conversations as the Antigravity app keeps
// them (internal/agyapp), for tests.
package agyfixture

import (
	"database/sql"
	"os"
	"path/filepath"
	"testing"
	"time"

	"google.golang.org/protobuf/encoding/protowire"

	_ "modernc.org/sqlite"
)

// Turn is one message: the owner's, or a reply.
type Turn struct {
	User bool
	Text string
	At   time.Time
}

// Step is a step's payload as the app writes it: the message in field
// nested (its text in field text), the time in field 5's field 1.
func Step(nested, text protowire.Number, msg string, at time.Time) []byte {
	var inner []byte
	inner = protowire.AppendTag(inner, 3, protowire.VarintType) // a field not read
	inner = protowire.AppendVarint(inner, 7)
	inner = protowire.AppendTag(inner, text, protowire.BytesType)
	inner = protowire.AppendString(inner, msg)
	var ts []byte
	ts = protowire.AppendTag(ts, 1, protowire.VarintType)
	ts = protowire.AppendVarint(ts, uint64(at.Unix()))
	ts = protowire.AppendTag(ts, 2, protowire.VarintType)
	ts = protowire.AppendVarint(ts, uint64(at.Nanosecond()))
	var meta []byte
	meta = protowire.AppendTag(meta, 1, protowire.BytesType)
	meta = protowire.AppendBytes(meta, ts)
	var p []byte
	p = protowire.AppendTag(p, 1, protowire.VarintType)
	p = protowire.AppendVarint(p, 1)
	p = protowire.AppendTag(p, 5, protowire.BytesType)
	p = protowire.AppendBytes(p, meta)
	p = protowire.AppendTag(p, nested, protowire.BytesType)
	p = protowire.AppendBytes(p, inner)
	return p
}

// DB writes a conversation database in folder (the app's), WAL, its steps
// in idx order (raw: [step type, payload]), the folder it works in as a
// file:// URI in its metadata; and left open, as with the app running,
// until the test ends.
func DB(t testing.TB, folder, id, workspace string, steps [][2]any) *sql.DB {
	t.Helper()
	path := filepath.Join(folder, "conversations", id+".db")
	os.MkdirAll(filepath.Dir(path), 0o755)
	db, err := sql.Open("sqlite", "file:"+path+"?_pragma=journal_mode(WAL)")
	if err != nil {
		t.Fatal(err)
	}
	db.SetMaxOpenConns(1)
	t.Cleanup(func() { db.Close() })
	for _, q := range []string{
		`CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, step_payload BLOB)`,
		`CREATE TABLE trajectory_meta (trajectory_id TEXT, cascade_id TEXT)`,
		`CREATE TABLE trajectory_metadata_blob (id TEXT PRIMARY KEY, data BLOB)`,
	} {
		if _, err := db.Exec(q); err != nil {
			t.Fatal(err)
		}
	}
	var blob []byte
	blob = protowire.AppendTag(blob, 7, protowire.BytesType)
	blob = protowire.AppendString(blob, workspace)
	if _, err := db.Exec(`INSERT INTO trajectory_metadata_blob VALUES ('main', ?)`, blob); err != nil {
		t.Fatal(err)
	}
	// Inserted out of order: idx is the order.
	for i := len(steps) - 1; i >= 0; i-- {
		if _, err := db.Exec(`INSERT INTO steps VALUES (?, ?, ?)`, i, steps[i][0], steps[i][1]); err != nil {
			t.Fatal(err)
		}
	}
	return db
}

// Conversation writes one with turns in the database, its title in
// annotations.
func Conversation(t testing.TB, folder, id, title, workspace string, turns []Turn) *sql.DB {
	t.Helper()
	var steps [][2]any
	for _, tu := range turns {
		if tu.User {
			steps = append(steps, [2]any{14, Step(19, 2, tu.Text, tu.At)})
		} else {
			steps = append(steps, [2]any{15, Step(20, 1, tu.Text, tu.At)})
		}
	}
	db := DB(t, folder, id, workspace, steps)
	if title != "" {
		p := filepath.Join(folder, "annotations", id+".pbtxt")
		os.MkdirAll(filepath.Dir(p), 0o755)
		if err := os.WriteFile(p, []byte("title: \""+title+"\"\n"), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	return db
}
