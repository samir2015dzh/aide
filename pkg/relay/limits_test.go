package relay

import (
	"bytes"
	"context"
	"errors"
	"io"
	"log/slog"
	"net"
	"net/http"
	"net/http/httptest"
	"runtime"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"connectrpc.com/connect"
	"github.com/coder/websocket"
	"github.com/hashicorp/yamux"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/relay/v1/relayv1connect"
	"github.com/samir2015dzh/aide/internal/reason"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/transport"
)

// 工单 #309: what a connection may make the relay hold, and what it and the
// log say past it.

// syncLog is the relay's log, read while it writes.
type syncLog struct {
	mu sync.Mutex
	b  bytes.Buffer
}

func (l *syncLog) Write(p []byte) (int, error) {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.b.Write(p)
}

func (l *syncLog) count(s string) int {
	l.mu.Lock()
	defer l.mu.Unlock()
	return strings.Count(l.b.String(), s)
}

func waitFor(t *testing.T, what string, ok func() bool) {
	t.Helper()
	for deadline := time.Now().Add(15 * time.Second); !ok(); time.Sleep(10 * time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatalf("no %s within 15 s", what)
		}
	}
}

type limitsRig struct {
	t         *testing.T
	s         *Server
	log       *syncLog
	url       string
	owner     *transport.Dialer
	machine   *transport.Dialer
	machineID string
}

func newLimitsRig(t *testing.T) *limitsRig {
	t.Helper()
	r := &limitsRig{t: t, log: &syncLog{}}
	s, err := New(Config{DataDir: t.TempDir(), Logger: slog.New(slog.NewTextHandler(r.log, nil))})
	if err != nil {
		t.Fatal(err)
	}
	hs := httptest.NewServer(s.Handler())
	t.Cleanup(func() { hs.Close(); s.Close() })
	r.s, r.url = s, hs.URL
	pub := relayv1connect.NewRelayPublicServiceClient(hs.Client(), hs.URL)
	code, _ := s.SetupCode()
	dk, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE)
	set, err := pub.SetUp(t.Context(), &relayv1.SetUpRequest{SetupCode: code, Account: "me", Password: "correct horse", Joiner: dj})
	if err != nil {
		t.Fatal(err)
	}
	mk, mj := joiner(relayv1.JoinKind_JOIN_KIND_MACHINE)
	res, err := pub.LogIn(t.Context(), &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: mj})
	if err != nil {
		t.Fatal(err)
	}
	r.machineID = identity.MachineID(mj.PublicKey)
	r.owner = &transport.Dialer{RelayURL: hs.URL, Role: relayv1.Role_ROLE_OWNER, Key: dk, Credentials: func() *identityv1.Credentials {
		return &identityv1.Credentials{RootChain: set.RootChain, Subject: &identityv1.Credentials_DeviceCert{DeviceCert: set.Credential}}
	}}
	r.machine = &transport.Dialer{RelayURL: hs.URL, Role: relayv1.Role_ROLE_MACHINE, Key: mk, Credentials: func() *identityv1.Credentials {
		return &identityv1.Credentials{RootChain: res.RootChain, Subject: &identityv1.Credentials_MachineCert{MachineCert: res.Credential}}
	}}
	return r
}

func (r *limitsRig) dial(d *transport.Dialer) *transport.RelayConn {
	r.t.Helper()
	c, err := d.Dial(r.t.Context())
	if err != nil {
		r.t.Fatal(err)
	}
	r.t.Cleanup(func() { c.Close() })
	return c
}

// connect dials both ends, the machine serving each tunnel with serve.
func (r *limitsRig) connect(serve func(net.Conn)) *transport.RelayConn {
	r.t.Helper()
	m := r.dial(r.machine)
	go func() {
		for {
			st, _, err := m.AcceptStream()
			if err != nil {
				return
			}
			go serve(st)
		}
	}()
	r.waitMachine(true)
	return r.dial(r.owner)
}

func (r *limitsRig) waitMachine(online bool) {
	r.t.Helper()
	waitFor(r.t, "change of the machine's presence", func() bool {
		r.s.mu.Lock()
		defer r.s.mu.Unlock()
		return (r.s.tenants[r.s.single].machines[r.machineID] != nil) == online
	})
}

func echo(st net.Conn) {
	io.Copy(st, st)
	st.Close()
}

// echoes reports whether a tunnel to the machine carries bytes both ways.
func echoes(st net.Conn) error {
	st.SetDeadline(time.Now().Add(10 * time.Second))
	defer st.SetDeadline(time.Time{})
	if _, err := st.Write([]byte("\x16hello")); err != nil {
		return err
	}
	b := make([]byte, 6)
	if _, err := io.ReadFull(st, b); err != nil {
		return err
	}
	if string(b) != "\x16hello" {
		return errors.New("got " + string(b))
	}
	return nil
}

func heapMiB() int64 {
	runtime.GC()
	var m runtime.MemStats
	runtime.ReadMemStats(&m)
	return int64(m.HeapAlloc >> 20)
}

// A device that reads nothing of what machines send it holds its writer up,
// not the relay's memory: each of its tunnels takes a window at most, however
// long it goes on, and the rest of its connection works as before.
func TestSlowReaderHoldsUpItsWriterOnly(t *testing.T) {
	const slow = 16
	r := newLimitsRig(t)
	var written atomic.Int64
	c := r.connect(func(st net.Conn) {
		b := make([]byte, 64<<10)
		b[0] = 0x16
		if _, err := io.ReadFull(st, b[1:2]); err != nil {
			return
		}
		if b[1] != 'F' { // not one to flood: an echo
			st.Write(b[1:2])
			echo(st)
			return
		}
		for {
			n, err := st.Write(b)
			written.Add(int64(n))
			if err != nil {
				return
			}
		}
	})
	before := heapMiB()
	for range slow {
		st, err := c.OpenTunnel(r.machineID)
		if err != nil {
			t.Fatal(err)
		}
		st.Write([]byte("F"))
	}
	// Until nothing more is taken.
	var got int64
	waitFor(t, "end of what is taken", func() bool {
		was := got
		time.Sleep(500 * time.Millisecond)
		got = written.Load()
		return got > 0 && got == was
	})
	time.Sleep(2 * time.Second)
	if now := written.Load(); now != got {
		t.Fatalf("%d bytes more were taken from the machine", now-got)
	}
	// A window at the reader and one at the relay, and what is in the copy.
	if most := int64(slow * 9 << 18); got > most {
		t.Fatalf("%d MiB taken for %d tunnels nobody reads, more than %d", got>>20, slow, most>>20)
	}
	grew := heapMiB() - before
	t.Logf("%d tunnels nobody reads: %.1f MiB taken from the machine, the heap of all three ends grew %d MiB", slow, float64(got)/(1<<20), grew)
	if grew > slow*2*2+16 { // each window's buffer grows by doubling
		t.Fatalf("the heap grew %d MiB", grew)
	}
	st, err := c.OpenTunnel(r.machineID)
	if err != nil {
		t.Fatal(err)
	}
	if err := echoes(st); err != nil {
		t.Fatalf("another tunnel on the same connection: %v", err)
	}
	hc, err := c.Control()
	if err != nil {
		t.Fatal(err)
	}
	if _, err := relayv1connect.NewOwnerControlServiceClient(hc, "http://relay").GetAccount(t.Context(), &relayv1.GetAccountRequest{}); err != nil {
		t.Fatalf("a call on the same connection: %v", err)
	}
}

// A machine that stops reading its connection altogether is disconnected
// once a write waited writeStall, though it still sends; the log says why, and
// it can connect again.
func TestPeerThatTakesNothingIsDropped(t *testing.T) {
	defer func(d time.Duration) { writeStall = d }(writeStall)
	writeStall = 700 * time.Millisecond
	r := newLimitsRig(t)
	var stuck *frozen
	d := *r.machine
	d.HTTPClient = &http.Client{Transport: &http.Transport{DialContext: func(ctx context.Context, network, addr string) (net.Conn, error) {
		c, err := (&net.Dialer{}).DialContext(ctx, network, addr)
		if err != nil {
			return nil, err
		}
		c.(*net.TCPConn).SetReadBuffer(16 << 10)
		stuck = &frozen{Conn: c}
		return stuck, nil
	}}}
	r.dial(&d)
	r.waitMachine(true)
	c := r.dial(r.owner)
	stuck.set.Store(true)
	defer stuck.set.Store(false)
	before := heapMiB()
	var written atomic.Int64
	var ended sync.WaitGroup
	for range 64 { // past what the kernel's buffers take
		st, err := c.OpenTunnel(r.machineID)
		if err != nil {
			t.Fatal(err)
		}
		ended.Go(func() {
			go func() { io.Copy(io.Discard, st); st.Close() }() // as HTTP/2 does at the tunnel's end
			for b := make([]byte, 32<<10); ; {
				n, err := st.Write(b)
				written.Add(int64(n))
				if err != nil {
					return
				}
			}
		})
	}
	waitFor(t, "drop in the log", func() bool { return r.log.count(`dropped="took nothing for 700ms"`) == 1 })
	r.waitMachine(false)
	ended.Wait() // the device's tunnels end with it, none hangs
	t.Logf("64 tunnels to a machine that reads nothing: %.1f MiB taken, heap grew %d MiB", float64(written.Load())/(1<<20), heapMiB()-before)
	if written.Load() > 64*2<<20 {
		t.Fatalf("%d MiB taken", written.Load()>>20)
	}
	r.dial(r.machine)
	r.waitMachine(true)
}

// trickle takes what comes a little at a time, as a weak network does.
type trickle struct{ net.Conn }

func (c trickle) Read(p []byte) (int, error) {
	time.Sleep(10 * time.Millisecond)
	return c.Conn.Read(p[:min(len(p), 4<<10)])
}

// A machine that takes what comes slowly (400 KB/s at most, far behind what is
// sent to it) is slow, not stuck: a write to it waits some 3.6 s for room in a
// full send buffer, and it keeps its connection past writeStall.
func TestSlowLinkIsKept(t *testing.T) {
	defer func(d time.Duration) { writeStall = d }(writeStall)
	writeStall = 10 * time.Second
	r := newLimitsRig(t)
	d := *r.machine
	d.HTTPClient = &http.Client{Transport: &http.Transport{DialContext: func(ctx context.Context, network, addr string) (net.Conn, error) {
		c, err := (&net.Dialer{}).DialContext(ctx, network, addr)
		if err != nil {
			return nil, err
		}
		return trickle{c}, nil
	}}}
	m := r.dial(&d)
	var got atomic.Int64
	go func() {
		for {
			st, _, err := m.AcceptStream()
			if err != nil {
				return
			}
			go func() {
				for b := make([]byte, 32<<10); ; {
					n, err := st.Read(b)
					got.Add(int64(n))
					if err != nil {
						return
					}
				}
			}()
		}
	}()
	r.waitMachine(true)
	c := r.dial(r.owner)
	for range 32 {
		st, err := c.OpenTunnel(r.machineID)
		if err != nil {
			t.Fatal(err)
		}
		go func() {
			for b := make([]byte, 32<<10); ; {
				if _, err := st.Write(b); err != nil {
					return
				}
			}
		}()
	}
	time.Sleep(writeStall * 3 / 2)
	was := got.Load()
	waitFor(t, "more on the slow link", func() bool { return got.Load() > was })
	if m.IsClosed() || r.log.count("dropped=") != 0 {
		t.Fatalf("a slow machine was dropped after %d KB:\n%s", got.Load()>>10, r.log.b.String())
	}
	t.Logf("%d KB taken in %s, and still connected", got.Load()>>10, writeStall*3/2)
}

// The stream past MaxStreams is refused, with words for the device and one
// line in the log however often it tries; those open go on, and one closed
// makes room. A client from before the refusal sees the tunnel closed, as
// before.
func TestTooManyStreams(t *testing.T) {
	r := newLimitsRig(t)
	c := r.connect(echo)
	var open []net.Conn
	for range transport.MaxStreams {
		st, err := c.OpenTunnel(r.machineID)
		if err != nil {
			t.Fatal(err)
		}
		if err := echoes(st); err != nil {
			t.Fatalf("tunnel %d: %v", len(open), err)
		}
		open = append(open, st)
	}
	for range 5 {
		st, err := c.OpenTunnel(r.machineID)
		if err != nil {
			t.Fatal(err)
		}
		err = echoes(st)
		if ce, key := reason.With(err); key != transport.ReasonBusy || !strings.Contains(ce.Message(), "128 connections open") {
			t.Fatalf("one too many: %v", err)
		}
		st.Close()
	}
	if n := r.log.count("as many open as it may"); n != 1 {
		t.Fatalf("logged %d times", n)
	}
	if err := echoes(open[0]); err != nil {
		t.Fatalf("one opened before: %v", err)
	}
	open[1].Close()
	waitFor(t, "room for another", func() bool {
		st, err := c.OpenTunnel(r.machineID)
		return err == nil && echoes(st) == nil
	})

	// As a client from before takes_refusal opens one.
	sess := r.rawSession(nil)
	for n := 0; ; n++ {
		st, err := sess.OpenStream()
		if err != nil {
			t.Fatal(err)
		}
		transport.WriteFrame(st, &relayv1.StreamHeader{Kind: relayv1.StreamKind_STREAM_KIND_TUNNEL, MachineId: r.machineID})
		if err := echoes(st); err != nil {
			if err != io.EOF || n != transport.MaxStreams {
				t.Fatalf("an older client's tunnel %d: %v", n, err)
			}
			break
		}
	}
}

// rawSession is a device's connection as its yamux session, admitted by hand;
// ws, if not nil, gets its WebSocket.
func (r *limitsRig) rawSession(ws **websocket.Conn) *yamux.Session {
	r.t.Helper()
	wsURL, _ := transport.WebSocketURL(r.url, "/v1/connect")
	w, _, err := websocket.Dial(r.t.Context(), wsURL, &websocket.DialOptions{Subprotocols: []string{"aide.v1"}})
	if err != nil {
		r.t.Fatal(err)
	}
	if ws != nil {
		*ws = w
	}
	conn := transport.NetConnFromWS(w)
	r.t.Cleanup(func() { w.CloseNow() })
	var ch relayv1.Challenge
	if err := transport.ReadFrame(conn, &ch); err != nil {
		r.t.Fatal(err)
	}
	proof, err := r.owner.Key.SignMessage(transport.AdmitMessage(ch.RelayId, ch.Nonce, r.owner.Role))
	if err != nil {
		r.t.Fatal(err)
	}
	if err := transport.WriteFrame(conn, &relayv1.Hello{Role: r.owner.Role, Credentials: r.owner.Credentials(), Proof: proof, ProtocolVersion: transport.ProtocolVersion}); err != nil {
		r.t.Fatal(err)
	}
	var res relayv1.HelloResult
	if err := transport.ReadFrame(conn, &res); err != nil || !res.Ok {
		r.t.Fatalf("admission: %v %v", &res, err)
	}
	sess, err := yamux.Client(conn, transport.YamuxConfig())
	if err != nil {
		r.t.Fatal(err)
	}
	r.t.Cleanup(func() { sess.Close() })
	return sess
}

// A peer that keeps opening streams and closes none of those refused is
// disconnected, and the log says why.
func TestHoarderIsDropped(t *testing.T) {
	r := newLimitsRig(t)
	sess := r.rawSession(nil)
	go func() {
		for {
			st, err := sess.OpenStream()
			if err != nil {
				return
			}
			transport.WriteFrame(st, &relayv1.StreamHeader{Kind: relayv1.StreamKind_STREAM_KIND_TUNNEL, MachineId: "m_none"})
		}
	}()
	waitFor(t, "end of the connection", sess.IsClosed)
	waitFor(t, "reason in the log", func() bool { return r.log.count("streams open") == 1 })
}

// A call too large for the relay is refused with words for the apps, logged
// once however often it is made, and the connection goes on; so is one by
// anybody before logging in.
func TestTooLargeCall(t *testing.T) {
	r := newLimitsRig(t)
	c := r.dial(r.owner)
	hc, err := c.Control()
	if err != nil {
		t.Fatal(err)
	}
	owner := relayv1connect.NewOwnerControlServiceClient(hc, "http://relay", transport.ClientNoCompression)
	for range 3 {
		_, err := owner.SavePersona(t.Context(), &relayv1.SavePersonaRequest{Persona: &identityv1.Persona{Name: strings.Repeat("x", transport.MaxControlCall)}})
		if ce, key := reason.With(err); key != transport.ReasonTooBig || ce.Code() != connect.CodeResourceExhausted || ce.Message() != "too large for the server: at most 4 MiB" {
			t.Fatalf("a call too large: %v", err)
		}
	}
	if n := r.log.count("its request is too large"); n != 1 {
		t.Fatalf("logged %d times", n)
	}
	if _, err := owner.GetAccount(t.Context(), &relayv1.GetAccountRequest{}); err != nil {
		t.Fatalf("the next call: %v", err)
	}
	pub := relayv1connect.NewRelayPublicServiceClient(http.DefaultClient, r.url)
	_, err = pub.LogIn(t.Context(), &relayv1.LogInRequest{Account: strings.Repeat("x", transport.MaxPublicCall)})
	if reason.Of(err) != transport.ReasonTooBig {
		t.Fatalf("a public call too large: %v", err)
	}
}

// Frames too large, as only a broken or hostile peer sends them: a first
// message is answered, a stream's header refused alone, a WebSocket message
// ends the connection with its close code; each in the log.
func TestTooLargeFrames(t *testing.T) {
	r := newLimitsRig(t)
	wsURL, _ := transport.WebSocketURL(r.url, "/v1/connect")
	w, _, err := websocket.Dial(t.Context(), wsURL, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer w.CloseNow()
	conn := transport.NetConnFromWS(w)
	var ch relayv1.Challenge
	if err := transport.ReadFrame(conn, &ch); err != nil {
		t.Fatal(err)
	}
	conn.Write([]byte{0x7f, 0xff, 0xff, 0xff})
	var res relayv1.HelloResult
	if err := transport.ReadFrame(conn, &res); err != nil || res.Ok || res.Error != "the first message is too large" {
		t.Fatalf("answered %v, %v", &res, err)
	}
	if r.log.count("its first message is too large") != 1 {
		t.Fatal("not in the log")
	}

	r.connect(echo)
	var ws *websocket.Conn
	sess := r.rawSession(&ws)
	st, err := sess.OpenStream()
	if err != nil {
		t.Fatal(err)
	}
	st.Write([]byte{0x7f, 0xff, 0xff, 0xff})
	st.SetReadDeadline(time.Now().Add(10 * time.Second))
	if _, err := st.Read(make([]byte, 1)); err != io.EOF {
		t.Fatalf("a header too large: %v", err)
	}
	if r.log.count("its header is too large") != 1 {
		t.Fatal("not in the log")
	}
	if st, err = sess.OpenStream(); err != nil {
		t.Fatal(err)
	}
	transport.WriteFrame(st, &relayv1.StreamHeader{Kind: relayv1.StreamKind_STREAM_KIND_TUNNEL, MachineId: r.machineID})
	if err := echoes(st); err != nil {
		t.Fatalf("the next stream: %v", err)
	}

	ws.Write(t.Context(), websocket.MessageBinary, make([]byte, 5<<20))
	waitFor(t, "end of the connection", sess.IsClosed)
	waitFor(t, "reason in the log", func() bool { return r.log.count(`dropped="sent a message too large"`) == 1 })
}
