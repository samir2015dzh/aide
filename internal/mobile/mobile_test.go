package mobile

import (
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"testing"
)

func TestResumeFallsBackWhenPreviousPortOccupied(t *testing.T) {
	c, err := Start(t.TempDir(), slog.New(slog.NewTextHandler(io.Discard, nil)))
	if err != nil {
		t.Fatal(err)
	}
	defer c.Close()

	origPort := c.Port()
	c.Pause()

	// Occupy the previous ephemeral port while paused.
	blocker, err := net.Listen("tcp", fmt.Sprintf("127.0.0.1:%d", origPort))
	if err != nil {
		t.Skipf("could not occupy port %d: %v", origPort, err)
	}
	defer blocker.Close()

	c.Resume()
	newPort := c.Port()
	if newPort == 0 || newPort == origPort {
		t.Fatalf("Resume did not switch to a fresh port: orig=%d new=%d", origPort, newPort)
	}
	req, _ := http.NewRequest("GET", fmt.Sprintf("http://127.0.0.1:%d/", newPort), nil)
	req.Header.Set("Authorization", "Bearer "+c.Token())
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatalf("new loopback port %d unreachable: %v", newPort, err)
	}
	resp.Body.Close()
}

func TestConcurrentPauseResumeAndClose(t *testing.T) {
	c, err := Start(t.TempDir(), slog.New(slog.NewTextHandler(io.Discard, nil)))
	if err != nil {
		t.Fatal(err)
	}
	done := make(chan struct{})
	go func() {
		defer close(done)
		for range 5 {
			c.Pause()
			c.Resume()
		}
	}()
	for range 5 {
		c.Pause()
		c.Resume()
	}
	<-done
	if c.Port() == 0 {
		t.Fatal("expected active loopback port after Pause/Resume cycles")
	}
	c.Close()
	c.Close() // idempotent
}

