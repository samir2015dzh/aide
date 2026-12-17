package cli

import (
	"bytes"
	"os"
	"sync"
	"testing"
)

// 工单 #297 条目 12: CLIs that use the inbox for the first time at once make
// one key, not each its own over the others'; a key file of the wrong
// length is an error, never replaced (what was sealed to it would be lost).
func TestInboxKeyOnceAndNeverOverwritten(t *testing.T) {
	home := t.TempDir()
	keys := make([][]byte, 8)
	var wg sync.WaitGroup
	for i := range keys {
		wg.Add(1)
		go func() {
			defer wg.Done()
			k, err := (&app{home: home}).inboxKey()
			if err != nil {
				t.Error(err)
			}
			keys[i] = k
		}()
	}
	wg.Wait()
	on, _ := os.ReadFile((&app{home: home}).inboxKeyPath())
	for i, k := range keys {
		if len(k) != 32 || !bytes.Equal(k, on) {
			t.Fatalf("CLI %d's key is not the one kept", i)
		}
	}

	damaged := []byte("short")
	a := &app{home: t.TempDir()}
	os.WriteFile(a.inboxKeyPath(), damaged, 0o600)
	if _, err := a.inboxKey(); err == nil {
		t.Fatal("a damaged key read as a key")
	}
	if b, _ := os.ReadFile(a.inboxKeyPath()); !bytes.Equal(b, damaged) {
		t.Fatalf("the damaged key replaced: %q", b)
	}
}
