package flock

import (
	"path/filepath"
	"testing"
	"time"
)

// One data directory, one daemon: a second lock fails until the first is
// released.
func TestAcquire(t *testing.T) {
	dir := t.TempDir()
	l, err := Acquire(dir)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := Acquire(dir); err == nil {
		t.Fatal("locked twice")
	}
	l.Release()
	l, err = Acquire(dir)
	if err != nil {
		t.Fatal(err)
	}
	l.Release()
}

// Wait waits for the lock's holder (工单 #239 I-03).
func TestWait(t *testing.T) {
	path := filepath.Join(t.TempDir(), "sub", "x.lock")
	l, err := Wait(path)
	if err != nil {
		t.Fatal(err)
	}
	got := make(chan *Lock)
	go func() {
		l, err := Wait(path)
		if err != nil {
			t.Error(err)
		}
		got <- l
	}()
	select {
	case <-got:
		t.Fatal("locked twice")
	case <-time.After(100 * time.Millisecond):
	}
	l.Release()
	(<-got).Release()
}
