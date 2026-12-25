package transport

import (
	"context"
	"net"
	"net/http"
	"time"

	"golang.org/x/net/http2"
)

// ServeH2 serves HTTP/2 (prior knowledge) on an established connection
// until it closes. ctx becomes the base context of every request.
func ServeH2(ctx context.Context, c net.Conn, h http.Handler) {
	// One tunnel carries every concurrent call of an agent (event streams
	// stay open for a whole turn), so allow far more than the default 250.
	serveH2(ctx, c, h, 4096)
}

// ServeControl is ServeH2 for the calls to the relay itself, at most
// MaxControlCalls at a time.
func ServeControl(ctx context.Context, c net.Conn, h http.Handler) {
	serveH2(ctx, c, h, MaxControlCalls)
}

func serveH2(ctx context.Context, c net.Conn, h http.Handler, calls uint32) {
	srv := &http2.Server{MaxConcurrentStreams: calls}
	srv.ServeConn(c, &http2.ServeConnOpts{Context: ctx, Handler: h})
}

// H2Client is an http.Client bound to a single established connection.
type H2Client struct {
	*http.Client
	cc   *http2.ClientConn
	conn net.Conn
}

// NewH2Client starts an HTTP/2 client on c. Requests must use a base URL
// like "http://peer" or "https://peer"; the host is ignored.
func NewH2Client(c net.Conn) (*H2Client, error) {
	return newH2Client(c, &http2.Transport{AllowHTTP: true})
}

// A tunnel's far end can stop answering while its connection to the relay
// still stands (a machine frozen or asleep, for the time the relay takes to
// notice): after tunnelIdle with nothing read the client pings, and closes
// the tunnel when no answer comes within tunnelPing. Only the client checks:
// a machine keeps the tunnels of an iPhone suspended in the background, as
// the relay keeps its connection (ownerQuiet in pkg/relay).
var (
	tunnelIdle = 15 * time.Second
	tunnelPing = 5 * time.Second
)

// NewTunnelClient is NewH2Client for an end-to-end tunnel to a machine: it
// also notices a machine that stopped answering.
func NewTunnelClient(c net.Conn) (*H2Client, error) {
	return newH2Client(c, &http2.Transport{AllowHTTP: true, ReadIdleTimeout: tunnelIdle, PingTimeout: tunnelPing})
}

func newH2Client(c net.Conn, t *http2.Transport) (*H2Client, error) {
	cc, err := t.NewClientConn(c)
	if err != nil {
		return nil, err
	}
	return &H2Client{Client: &http.Client{Transport: cc}, cc: cc, conn: c}, nil
}

func (c *H2Client) Close() error {
	c.cc.Close()
	return c.conn.Close()
}

// Alive reports whether the connection can take new requests.
func (c *H2Client) Alive() bool { return c.cc.CanTakeNewRequest() }
