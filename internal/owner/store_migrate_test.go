package owner

import (
	"crypto/sha256"
	"encoding/hex"
	"testing"
)

// The database's migrations as released, by hash: the user_version a database stores counts them, so one is never
// changed, put before another or taken out; a new one is appended (工单 #198: the machine's database failed to open
// where one was put before another).
var releasedMigrations = []string{"690b1aeaf24608a7", "538d0d125c980b74", "878bb1c9ea0793cb", "156aa20af7786f7e", "73eb0532082fdb6a"}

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
