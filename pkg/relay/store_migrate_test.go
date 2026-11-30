package relay

import (
	"crypto/sha256"
	"encoding/hex"
	"testing"
)

// The database's migrations as released, by hash: the user_version a database stores counts them, so one is never
// changed, put before another or taken out; a new one is appended (工单 #198: the machine's database failed to open
// where one was put before another).
var releasedMigrations = []string{"c583fc7eef3b2403", "18b321f75d44a0a2", "0e4b4c2c04a1dfb4", "c8112b2cc5361fdd", "a5459e0be435a48d", "acec1db32eefb399", "f4b173304f1437f8", "2cbb8bb353c44c8d", "cbbe0d6b0de4e074", "f3b7c4310bfee910", "55d1cfc08d4f4c26", "849bdd037d3c037b"}

func TestMigrationsOnlyAppended(t *testing.T) {
	if len(migrations) < len(releasedMigrations) {
		t.Fatalf("%d migrations, %d released: one was taken out", len(migrations), len(releasedMigrations))
	}
	for i, h := range releasedMigrations {
		sum := sha256.Sum256([]byte(migrations[i]))
		if hex.EncodeToString(sum[:8]) != h {
			t.Fatalf("migration %d is not the one released: migrations are only appended (a database's user_version counts them)", i+1)
		}
	}
}
