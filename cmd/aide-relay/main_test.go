package main

import (
	"bytes"
	"context"
	"log/slog"
	"net"
	"strings"
	"testing"
)

// The certificate checks' port taken: said, not passed over in silence;
// ended with the relay: nothing said (工单 #297 条目 29).
func TestServeHTTP01SaysWhatStopsIt(t *testing.T) {
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()
	var logs bytes.Buffer
	serveHTTP01(context.Background(), slog.New(slog.NewTextHandler(&logs, nil)), ln.Addr().String(), nil)
	if !strings.Contains(logs.String(), "level=ERROR") || !strings.Contains(logs.String(), ln.Addr().String()) {
		t.Fatalf("a taken port, logged: %q", logs.String())
	}

	logs.Reset()
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	serveHTTP01(ctx, slog.New(slog.NewTextHandler(&logs, nil)), "127.0.0.1:0", nil)
	if logs.Len() != 0 {
		t.Fatalf("ended with the relay, logged: %q", logs.String())
	}
}
