// Command golimits is the Go end of aide-relay's limits tests
// (rust/crates/aide-relay/tests/limits.rs): pkg/relay/limits_test.go's
// devices and machines, with pkg/transport, hashicorp/yamux and
// coder/websocket as the apps use them, against the Rust relay the test runs.
//
//	golimits -url URL -code SETUP_CODE [-stall D] SCENARIO
//
// It sets the relay up and logs a machine in as the Go tests' rig does, then
// runs SCENARIO. What the Go tests peek at inside the Go relay it asks the
// Rust test instead, a line "? QUESTION" on stdout answered by one on stdin:
// "? log TEXT" is how often the relay's log says TEXT, "? rss" the relay's
// resident memory in MiB. Whether the machine is online it asks the relay
// itself, as the owner's apps do (ListMachines). Other lines on stdout are
// what it tells; it exits 0 when all went as it should.
package main

import (
	"bufio"
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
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

var (
	ctx   = context.Background()
	stdin = bufio.NewReader(os.Stdin)
	stall time.Duration // the relay's write stall, as the test set it
)

func fatalf(format string, args ...any) {
	fmt.Fprintf(os.Stderr, format+"\n", args...)
	os.Exit(1)
}

func logf(format string, args ...any) { fmt.Printf(format+"\n", args...) }

// ask asks the Rust test.
func ask(q string) string {
	fmt.Printf("? %s\n", q)
	a, err := stdin.ReadString('\n')
	if err != nil {
		fatalf("no answer to %q: %v", q, err)
	}
	return strings.TrimSuffix(a, "\n")
}

func askInt(q string) int64 {
	n, err := strconv.ParseInt(ask(q), 10, 64)
	if err != nil {
		fatalf("answer to %q: %v", q, err)
	}
	return n
}

// logCount is how often the relay's log says s.
func logCount(s string) int64 { return askInt("log " + s) }

func waitFor(what string, ok func() bool) {
	for deadline := time.Now().Add(15 * time.Second); !ok(); time.Sleep(10 * time.Millisecond) {
		if time.Now().After(deadline) {
			fatalf("no %s within 15 s", what)
		}
	}
}

func joiner(kind relayv1.JoinKind) (*identity.SoftwareKey, *relayv1.Joiner) {
	k, _ := identity.GenerateKey()
	return k, &relayv1.Joiner{Kind: kind, PublicKey: identity.MarshalPublicKey(k.Public()), Label: "x"}
}

type rig struct {
	url       string
	owner     *transport.Dialer
	machine   *transport.Dialer
	machineID string
	presence  relayv1connect.OwnerControlServiceClient
}

func newRig(url, code string) *rig {
	r := &rig{url: url}
	pub := relayv1connect.NewRelayPublicServiceClient(http.DefaultClient, url)
	dk, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE)
	set, err := pub.SetUp(ctx, &relayv1.SetUpRequest{SetupCode: code, Account: "me", Password: "correct horse", Joiner: dj})
	if err != nil {
		fatalf("set up: %v", err)
	}
	mk, mj := joiner(relayv1.JoinKind_JOIN_KIND_MACHINE)
	res, err := pub.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: mj})
	if err != nil {
		fatalf("log in: %v", err)
	}
	r.machineID = identity.MachineID(mj.PublicKey)
	r.owner = &transport.Dialer{RelayURL: url, Role: relayv1.Role_ROLE_OWNER, Key: dk, Credentials: func() *identityv1.Credentials {
		return &identityv1.Credentials{RootChain: set.RootChain, Subject: &identityv1.Credentials_DeviceCert{DeviceCert: set.Credential}}
	}}
	r.machine = &transport.Dialer{RelayURL: url, Role: relayv1.Role_ROLE_MACHINE, Key: mk, Credentials: func() *identityv1.Credentials {
		return &identityv1.Credentials{RootChain: res.RootChain, Subject: &identityv1.Credentials_MachineCert{MachineCert: res.Credential}}
	}}
	return r
}

func (r *rig) dial(d *transport.Dialer) *transport.RelayConn {
	c, err := d.Dial(ctx)
	if err != nil {
		fatalf("dial: %v", err)
	}
	return c
}

// connect dials both ends, the machine serving each tunnel with serve.
func (r *rig) connect(serve func(net.Conn)) *transport.RelayConn {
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

// waitMachine waits for the machine to be online or not. The Go test reads
// the relay's map of machines; this asks the relay on a connection of the
// owner's device of its own, as the apps do.
func (r *rig) waitMachine(online bool) {
	if r.presence == nil {
		hc, err := r.dial(r.owner).Control()
		if err != nil {
			fatalf("control: %v", err)
		}
		r.presence = relayv1connect.NewOwnerControlServiceClient(hc, "http://relay")
	}
	waitFor("change of the machine's presence", func() bool {
		res, err := r.presence.ListMachines(ctx, &relayv1.ListMachinesRequest{OnlineOnly: true})
		return err == nil && (len(res.Machines) == 1) == online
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

// heapMiB is this program's heap: the devices' and machines' ends.
func heapMiB() int64 {
	runtime.GC()
	var m runtime.MemStats
	runtime.ReadMemStats(&m)
	return int64(m.HeapAlloc >> 20)
}

// TestSlowReaderHoldsUpItsWriterOnly: a device that reads nothing of what
// machines send it holds its writer up, not the relay's memory: each of its
// tunnels takes a window at most, however long it goes on, and the rest of
// its connection works as before.
func slowReader(r *rig) {
	const slow = 16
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
	before, relayBefore := heapMiB(), askInt("rss")
	for range slow {
		st, err := c.OpenTunnel(r.machineID)
		if err != nil {
			fatalf("open: %v", err)
		}
		st.Write([]byte("F"))
	}
	// Until nothing more is taken.
	var got int64
	waitFor("end of what is taken", func() bool {
		was := got
		time.Sleep(500 * time.Millisecond)
		got = written.Load()
		return got > 0 && got == was
	})
	time.Sleep(2 * time.Second)
	if now := written.Load(); now != got {
		fatalf("%d bytes more were taken from the machine", now-got)
	}
	// A window at the reader and one at the relay, and what is in the copy.
	if most := int64(slow * 9 << 18); got > most {
		fatalf("%d MiB taken for %d tunnels nobody reads, more than %d", got>>20, slow, most>>20)
	}
	// The Go test weighs the heap of all three ends in one process; here the
	// relay's part is its process's resident memory, as the Rust test reads it.
	grew, relayGrew := heapMiB()-before, askInt("rss")-relayBefore
	logf("%d tunnels nobody reads: %.1f MiB taken from the machine, the heap of the Go ends grew %d MiB, the relay's memory %d MiB", slow, float64(got)/(1<<20), grew, relayGrew)
	if grew+relayGrew > slow*2*2+16 { // each window's buffer grows by doubling
		fatalf("the heap grew %d MiB, the relay's memory %d MiB", grew, relayGrew)
	}
	st, err := c.OpenTunnel(r.machineID)
	if err != nil {
		fatalf("open: %v", err)
	}
	if err := echoes(st); err != nil {
		fatalf("another tunnel on the same connection: %v", err)
	}
	hc, err := c.Control()
	if err != nil {
		fatalf("control: %v", err)
	}
	if _, err := relayv1connect.NewOwnerControlServiceClient(hc, "http://relay").GetAccount(ctx, &relayv1.GetAccountRequest{}); err != nil {
		fatalf("a call on the same connection: %v", err)
	}
}

// frozen holds back what it read while set, as a suspended process reads
// nothing (its kernel still takes the bytes in).
type frozen struct {
	net.Conn
	set atomic.Bool
}

func (f *frozen) Read(p []byte) (int, error) {
	n, err := f.Conn.Read(p)
	for f.set.Load() {
		time.Sleep(5 * time.Millisecond)
	}
	return n, err
}

// TestPeerThatTakesNothingIsDropped: a machine that stops reading its
// connection altogether is disconnected once a write waited the write stall,
// though it still sends; the log says why, and it can connect again.
func takesNothing(r *rig) {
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
			fatalf("open: %v", err)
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
	drop := fmt.Sprintf(`dropped="took nothing for %s"`, stall)
	waitFor("drop in the log", func() bool { return logCount(drop) == 1 })
	r.waitMachine(false)
	ended.Wait() // the device's tunnels end with it, none hangs
	logf("64 tunnels to a machine that reads nothing: %.1f MiB taken, heap grew %d MiB", float64(written.Load())/(1<<20), heapMiB()-before)
	if written.Load() > 64*2<<20 {
		fatalf("%d MiB taken", written.Load()>>20)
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

// TestSlowLinkIsKept: a machine that takes what comes slowly (400 KB/s at
// most, far behind what is sent to it) is slow, not stuck: a write to it
// waits some 3.6 s for room in a full send buffer, and it keeps its
// connection past the write stall.
func slowLink(r *rig) {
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
			fatalf("open: %v", err)
		}
		go func() {
			for b := make([]byte, 32<<10); ; {
				if _, err := st.Write(b); err != nil {
					return
				}
			}
		}()
	}
	time.Sleep(stall * 3 / 2)
	was := got.Load()
	waitFor("more on the slow link", func() bool { return got.Load() > was })
	if m.IsClosed() || logCount("dropped=") != 0 {
		fatalf("a slow machine was dropped after %d KB", got.Load()>>10)
	}
	logf("%d KB taken in %s, and still connected", got.Load()>>10, stall*3/2)
}

// TestTooManyStreams: the stream past MaxStreams is refused, with words for
// the device and one line in the log however often it tries; those open go
// on, and one closed makes room. A client from before the refusal sees the
// tunnel closed, as before.
func tooManyStreams(r *rig) {
	c := r.connect(echo)
	var open []net.Conn
	for range transport.MaxStreams {
		st, err := c.OpenTunnel(r.machineID)
		if err != nil {
			fatalf("open: %v", err)
		}
		if err := echoes(st); err != nil {
			fatalf("tunnel %d: %v", len(open), err)
		}
		open = append(open, st)
	}
	for range 5 {
		st, err := c.OpenTunnel(r.machineID)
		if err != nil {
			fatalf("open: %v", err)
		}
		err = echoes(st)
		if ce, key := reason.With(err); key != transport.ReasonBusy || !strings.Contains(ce.Message(), "128 connections open") {
			fatalf("one too many: %v", err)
		}
		st.Close()
	}
	if n := logCount("as many open as it may"); n != 1 {
		fatalf("logged %d times", n)
	}
	if err := echoes(open[0]); err != nil {
		fatalf("one opened before: %v", err)
	}
	open[1].Close()
	waitFor("room for another", func() bool {
		st, err := c.OpenTunnel(r.machineID)
		return err == nil && echoes(st) == nil
	})

	// As a client from before takes_refusal opens one.
	sess := r.rawSession(nil)
	for n := 0; ; n++ {
		st, err := sess.OpenStream()
		if err != nil {
			fatalf("open: %v", err)
		}
		transport.WriteFrame(st, &relayv1.StreamHeader{Kind: relayv1.StreamKind_STREAM_KIND_TUNNEL, MachineId: r.machineID})
		if err := echoes(st); err != nil {
			if err != io.EOF || n != transport.MaxStreams {
				fatalf("an older client's tunnel %d: %v", n, err)
			}
			break
		}
	}
}

// rawSession is a device's connection as its yamux session, admitted by hand;
// ws, if not nil, gets its WebSocket.
func (r *rig) rawSession(ws **websocket.Conn) *yamux.Session {
	wsURL, _ := transport.WebSocketURL(r.url, "/v1/connect")
	w, _, err := websocket.Dial(ctx, wsURL, &websocket.DialOptions{Subprotocols: []string{"aide.v1"}})
	if err != nil {
		fatalf("websocket: %v", err)
	}
	if ws != nil {
		*ws = w
	}
	conn := transport.NetConnFromWS(w)
	var ch relayv1.Challenge
	if err := transport.ReadFrame(conn, &ch); err != nil {
		fatalf("challenge: %v", err)
	}
	proof, err := r.owner.Key.SignMessage(transport.AdmitMessage(ch.RelayId, ch.Nonce, r.owner.Role))
	if err != nil {
		fatalf("proof: %v", err)
	}
	if err := transport.WriteFrame(conn, &relayv1.Hello{Role: r.owner.Role, Credentials: r.owner.Credentials(), Proof: proof, ProtocolVersion: transport.ProtocolVersion}); err != nil {
		fatalf("hello: %v", err)
	}
	var res relayv1.HelloResult
	if err := transport.ReadFrame(conn, &res); err != nil || !res.Ok {
		fatalf("admission: %v %v", &res, err)
	}
	sess, err := yamux.Client(conn, transport.YamuxConfig())
	if err != nil {
		fatalf("yamux: %v", err)
	}
	return sess
}

// TestHoarderIsDropped: a peer that keeps opening streams and closes none of
// those refused is disconnected, and the log says why.
func hoarder(r *rig) {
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
	waitFor("end of the connection", sess.IsClosed)
	waitFor("reason in the log", func() bool { return logCount("streams open") == 1 })
}

// TestTooLargeCall: a call too large for the relay is refused with words for
// the apps, logged once however often it is made, and the connection goes
// on; so is one by anybody before logging in.
func tooLargeCall(r *rig) {
	c := r.dial(r.owner)
	hc, err := c.Control()
	if err != nil {
		fatalf("control: %v", err)
	}
	owner := relayv1connect.NewOwnerControlServiceClient(hc, "http://relay", transport.ClientNoCompression)
	for range 3 {
		_, err := owner.SavePersona(ctx, &relayv1.SavePersonaRequest{Persona: &identityv1.Persona{Name: strings.Repeat("x", transport.MaxControlCall)}})
		if ce, key := reason.With(err); key != transport.ReasonTooBig || ce.Code() != connect.CodeResourceExhausted || ce.Message() != "too large for the server: at most 4 MiB" {
			fatalf("a call too large: %v", err)
		}
	}
	if n := logCount("its request is too large"); n != 1 {
		fatalf("logged %d times", n)
	}
	if _, err := owner.GetAccount(ctx, &relayv1.GetAccountRequest{}); err != nil {
		fatalf("the next call: %v", err)
	}
	pub := relayv1connect.NewRelayPublicServiceClient(http.DefaultClient, r.url)
	_, err = pub.LogIn(ctx, &relayv1.LogInRequest{Account: strings.Repeat("x", transport.MaxPublicCall)})
	if reason.Of(err) != transport.ReasonTooBig {
		fatalf("a public call too large: %v", err)
	}
}

// TestTooLargeFrames: frames too large, as only a broken or hostile peer
// sends them: a first message is answered, a stream's header refused alone,
// a WebSocket message ends the connection with its close code; each in the
// log.
func tooLargeFrames(r *rig) {
	wsURL, _ := transport.WebSocketURL(r.url, "/v1/connect")
	w, _, err := websocket.Dial(ctx, wsURL, nil)
	if err != nil {
		fatalf("websocket: %v", err)
	}
	defer w.CloseNow()
	conn := transport.NetConnFromWS(w)
	var ch relayv1.Challenge
	if err := transport.ReadFrame(conn, &ch); err != nil {
		fatalf("challenge: %v", err)
	}
	conn.Write([]byte{0x7f, 0xff, 0xff, 0xff})
	var res relayv1.HelloResult
	if err := transport.ReadFrame(conn, &res); err != nil || res.Ok || res.Error != "the first message is too large" {
		fatalf("answered %v, %v", &res, err)
	}
	if logCount("its first message is too large") != 1 {
		fatalf("not in the log")
	}

	r.connect(echo)
	var ws *websocket.Conn
	sess := r.rawSession(&ws)
	st, err := sess.OpenStream()
	if err != nil {
		fatalf("open: %v", err)
	}
	st.Write([]byte{0x7f, 0xff, 0xff, 0xff})
	st.SetReadDeadline(time.Now().Add(10 * time.Second))
	if _, err := st.Read(make([]byte, 1)); err != io.EOF {
		fatalf("a header too large: %v", err)
	}
	if logCount("its header is too large") != 1 {
		fatalf("not in the log")
	}
	if st, err = sess.OpenStream(); err != nil {
		fatalf("open: %v", err)
	}
	transport.WriteFrame(st, &relayv1.StreamHeader{Kind: relayv1.StreamKind_STREAM_KIND_TUNNEL, MachineId: r.machineID})
	if err := echoes(st); err != nil {
		fatalf("the next stream: %v", err)
	}

	ws.Write(ctx, websocket.MessageBinary, make([]byte, 5<<20))
	waitFor("end of the connection", sess.IsClosed)
	waitFor("reason in the log", func() bool { return logCount(`dropped="sent a message too large"`) == 1 })
}

var scenarios = map[string]func(*rig){
	"slow-reader":      slowReader,
	"takes-nothing":    takesNothing,
	"slow-link":        slowLink,
	"too-many-streams": tooManyStreams,
	"hoarder":          hoarder,
	"too-large-call":   tooLargeCall,
	"too-large-frames": tooLargeFrames,
}

func main() {
	url := flag.String("url", "", "the relay")
	code := flag.String("code", "", "its setup code")
	flag.DurationVar(&stall, "stall", 0, "how long a write to a peer may wait, as the relay was told")
	flag.Parse()
	run, ok := scenarios[flag.Arg(0)]
	if flag.NArg() != 1 || !ok {
		fatalf("usage: golimits -url URL -code CODE [-stall D] SCENARIO")
	}
	run(newRig(*url, *code))
}
