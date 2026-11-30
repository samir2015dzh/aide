package machine

import (
	"crypto/sha256"
	"database/sql"
	"encoding/hex"
	"path/filepath"
	"testing"

	"github.com/samir2015dzh/aide/internal/sqlitedb"
)

// The 24th migration as 0.2.11–0.2.20 had it, and 0.2.20's 24th (工单 #198).
const (
	sentMessages020 = `
CREATE TABLE sent_messages (
  client_id TEXT NOT NULL,
  session_id TEXT NOT NULL,
  client_message_id TEXT NOT NULL,
  client_seq INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (client_id, session_id, client_message_id)
);
`
	account020 = `ALTER TABLE sessions ADD COLUMN account TEXT NOT NULL DEFAULT '';`
)

// 工单 #198: 0.2.20 put a migration before one 0.2.19 and before had released as the 24th, and a database those had
// brought to 24 failed to open ("migration 25: table sent_messages already exists"). Every database there may be
// opens now, with the table and the sessions' account column: one 0.2.19 left (24), one 0.2.20 made (25), one
// mended by hand (24 + the column, set to 25), one 0.2.20 stopped between its two (24: the column, no table), one
// from before both (23), and a new one.
func TestMigrationsOpenEveryDatabaseReleasesLeft(t *testing.T) {
	if len(migrations) < 25 {
		t.Fatal("fewer migrations than released")
	}
	before := migrations[:23:23]
	for _, tc := range []struct {
		name    string
		applied []string
		version int // set after, where not len(applied)
	}{
		{"0.2.19", append(before, sentMessages020), 0},
		{"0.2.20", append(before, account020, sentMessages020), 0},
		{"mended by hand", append(before, sentMessages020, account020), 25},
		{"0.2.20 stopped between", append(before, account020), 0},
		{"before both", before, 0},
		{"new", nil, 0},
	} {
		t.Run(tc.name, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "aided.db")
			if tc.applied != nil {
				db, err := sqlitedb.Open(path, tc.applied)
				if err != nil {
					t.Fatal(err)
				}
				if tc.version > 0 {
					if _, err := db.Exec("PRAGMA user_version = 25"); err != nil {
						t.Fatal(err)
					}
				}
				db.Close()
			}
			st, err := OpenStore(path)
			if err != nil {
				t.Fatalf("open: %v", err)
			}
			defer st.Close()
			var v, table, column int
			st.db.QueryRow("PRAGMA user_version").Scan(&v)
			st.db.QueryRow("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'sent_messages'").Scan(&table)
			st.db.QueryRow("SELECT count(*) FROM pragma_table_info('sessions') WHERE name = 'account'").Scan(&column)
			if v != len(migrations) || table != 1 || column != 1 {
				t.Fatalf("user_version %d of %d, sent_messages %d, sessions.account %d", v, len(migrations), table, column)
			}
			if _, err := st.db.Exec("INSERT INTO sent_messages (client_id, session_id, client_message_id, created_at) VALUES ('c', 's', 'm', 1)"); err != nil {
				t.Fatal(err)
			}
			var account sql.NullString
			if err := st.db.QueryRow("SELECT account FROM sessions LIMIT 1").Scan(&account); err != nil && err != sql.ErrNoRows {
				t.Fatal(err)
			}
		})
	}
}

// released are the machine database's migrations as released, by hash: the user_version a database stores counts
// them, so one is never changed, put before another or taken out; a new one is appended (工单 #198). The 24th is the
// table as 0.2.19 released it, made not to fail; the 25th the account column, added where missing; the 26th the
// table again, for a database 0.2.20 stopped between its two.
var released = []string{
	"70e674007dd5239f",
	"827a6ebc03c33733",
	"e0f3f7c565cfd251",
	"4ada85f68eec5d78",
	"026f62b6c0082a50",
	"58a81d1cb6d36d4d",
	"504efca3f5fbdff9",
	"f8d479253e48f137",
	"ae71b5c9c5c27cf7",
	"e55545295197da0d",
	"68f5b30abdac6833",
	"4fbb0d22bcbb823c",
	"30888c8b66db6769",
	"03cff618a4d01185",
	"35b5e3666c6fda8a",
	"d72d3c040a14f07a",
	"d95e13ea0538b43c",
	"a637c86a996a0af2",
	"71ed2a0c77300aa3",
	"63869ac8b5e83852",
	"ba22ecfb4c86ea94",
	"4c952f46a3b2f5a3",
	"633e8609ace10897",
	"fff61cff38a655b5",
	"02c89badd291a5e6",
	"fff61cff38a655b5",
}

func TestMigrationsOnlyAppended(t *testing.T) {
	checkAppended(t, migrations, released)
}

func checkAppended(t *testing.T, migrations, released []string) {
	t.Helper()
	if len(migrations) < len(released) {
		t.Fatalf("%d migrations, %d released: one was taken out", len(migrations), len(released))
	}
	for i, h := range released {
		sum := sha256.Sum256([]byte(migrations[i]))
		if hex.EncodeToString(sum[:8]) != h {
			t.Fatalf("migration %d is not the one released: migrations are only appended (a database's user_version counts them)", i+1)
		}
	}
}
