// Package mobile runs the owner role inside the iPhone app, in the app's own
// process: aided's owner without a local machine (an iPhone approves,
// it never runs agents). It serves LocalService on a loopback port; only a
// caller with the token minted at each start may use it, since every app on
// the phone shares the loopback interface.
package mobile

import (
	"context"
	"crypto/rand"
	"crypto/subtle"
	"encoding/hex"
	"errors"
	"fmt"
	"log/slog"
	"net"
	"net/http"
	"path/filepath"
	"sync"

	"github.com/samir2015dzh/aide/internal/owner"
)

// Core is the running owner role.
type Core struct {
	o     *owner.Device
	port  int
	srv   *http.Server
	token string
	log   *slog.Logger

	lifeMu sync.Mutex // serialises Resume, Pause and Close end-to-end
	mu     sync.Mutex
	closed bool
	ln     net.Listener // while in front (listen)
	cancel context.CancelFunc
	done   chan struct{}
}

// Start opens the owner's data under dataDir, serves LocalService and keeps
// the relay connection up (Resume).
func Start(dataDir string, log *slog.Logger) (*Core, error) {
	o, err := owner.Open(owner.Config{DataDir: filepath.Join(dataDir, "owner"), Logger: log, NoLocalMachine: true})
	if err != nil {
		return nil, err
	}
	b := make([]byte, 32)
	rand.Read(b)
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		o.Close()
		return nil, err
	}
	c := &Core{o: o, port: ln.Addr().(*net.TCPAddr).Port, token: hex.EncodeToString(b), log: log}
	var protocols http.Protocols
	protocols.SetHTTP1(true)
	protocols.SetUnencryptedHTTP2(true)
	mux := http.NewServeMux()
	mux.Handle("/", o.LocalHandler())
	c.srv = &http.Server{Handler: c.authorize(mux), Protocols: &protocols}
	c.mu.Lock()
	c.serveLocked(ln)
	c.mu.Unlock()
	c.Resume()
	return c, nil
}

// Port is the loopback port LocalService is served on.
func (c *Core) Port() int {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.port
}

// listenLocked serves LocalService on its port again, unless it is. If the
// previous ephemeral port was claimed while suspended, bind a fresh one and
// update c.port so callers can reconnect cleanly via Port().
func (c *Core) listenLocked() {
	if c.ln != nil {
		return
	}
	ln, err := net.Listen("tcp", fmt.Sprintf("127.0.0.1:%d", c.port))
	if err != nil {
		c.log.Warn("previous local API port unavailable; binding a fresh port", "port", c.port, "err", err)
		ln, err = net.Listen("tcp", "127.0.0.1:0")
		if err != nil {
			c.log.Error("local API not served", "err", err)
			return
		}
		c.port = ln.Addr().(*net.TCPAddr).Port
	}
	c.serveLocked(ln)
}

func (c *Core) serveLocked(ln net.Listener) {
	c.ln = ln
	go func() {
		if err := c.srv.Serve(ln); err != nil && !errors.Is(err, net.ErrClosed) {
			c.log.Error("local API stopped", "err", err)
		}
	}()
}

// Token is what callers send as "Authorization: Bearer <token>".
func (c *Core) Token() string { return c.token }

// Resume serves LocalService again and keeps the owner's relay connection
// up (the app is in front).
func (c *Core) Resume() {
	c.lifeMu.Lock()
	defer c.lifeMu.Unlock()
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.closed {
		return
	}
	c.listenLocked()
	if c.cancel != nil {
		return
	}
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan struct{})
	c.cancel, c.done = cancel, done
	go func() {
		defer close(done)
		c.o.Run(ctx)
	}()
}

// Pause stops listening and following the machines, and keeps the relay
// connection to try again first (the app went to the background). iOS may
// take a suspended app's listening socket back without a word, to listen
// no more after it resumed (Apple's TN2277), so it is closed here and
// opened again by Resume; calls under way go on.
func (c *Core) Pause() {
	c.lifeMu.Lock()
	defer c.lifeMu.Unlock()
	c.pauseLocked()
}

func (c *Core) pauseLocked() {
	c.mu.Lock()
	cancel, done := c.cancel, c.done
	c.cancel, c.done = nil, nil
	if c.ln != nil {
		c.ln.Close()
		c.ln = nil
	}
	c.mu.Unlock()
	c.o.Pause()
	if cancel != nil {
		cancel()
		<-done
	}
}

// Close stops the server and owner role and releases all database and lock
// handles held under dataDir.
func (c *Core) Close() {
	c.lifeMu.Lock()
	defer c.lifeMu.Unlock()
	c.mu.Lock()
	if c.closed {
		c.mu.Unlock()
		return
	}
	c.closed = true
	c.mu.Unlock()
	c.pauseLocked()
	_ = c.srv.Close()
	c.o.Close()
}

// Reconnect connects to the relay and the machines again: the network
// changed (Wi-Fi to cellular, say).
func (c *Core) Reconnect() { c.o.Reconnect() }

// PathChanged is Reconnect when the device's addresses changed: the system
// reports a change of the network that left its interfaces as they were.
func (c *Core) PathChanged() { c.o.PathChanged() }

func (c *Core) authorize(next http.Handler) http.Handler {
	want := []byte("Bearer " + c.token)
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if subtle.ConstantTimeCompare([]byte(r.Header.Get("Authorization")), want) != 1 {
			w.Header().Set("Content-Type", "application/json")
			w.WriteHeader(http.StatusUnauthorized)
			w.Write([]byte(`{"code":"unauthenticated","message":"missing or wrong token"}`))
			return
		}
		next.ServeHTTP(w, r)
	})
}
