package transport

import (
	"bytes"
	"errors"
	"fmt"
	"io"
	"net"

	"connectrpc.com/connect"
	"github.com/coder/websocket"

	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

// What one connection to the relay may make it hold (工单 #309). What a
// session says (events, attachments, outputs, however large) is bytes inside
// a tunnel, which the relay passes on as the reader takes them, a window at a
// time: none of these limits bounds it.
const (
	// maxFrame bounds a framed message (Hello, StreamHeader): some KB of
	// credentials.
	maxFrame = 1 << 20
	// maxWebSocketMessage bounds one WebSocket message. yamux writes a
	// frame's header and its body as one each, the body at most the stream's
	// window (1 MiB, YamuxConfig).
	maxWebSocketMessage = 4 << 20
	// MaxStreams is how many streams a peer may hold open on its connection.
	// A device or an agent opens one to each machine and one to the relay,
	// however many calls it makes at a time. Each can hold up to a window (1
	// MiB) of what its reader has not taken.
	MaxStreams = 128
	// MaxControlCall bounds one call to the relay by an admitted peer. The
	// largest is a sealed message (256 KiB); the rest are cards, certs and
	// lists of some KB.
	MaxControlCall = 4 << 20
	// MaxPublicCall bounds one by anybody (logging in, setting up).
	MaxPublicCall = 1 << 20
	// MaxControlCalls is how many calls to the relay one control stream
	// carries at a time; more wait for one to end. A machine or a device
	// follows a few streams and makes a few calls besides.
	MaxControlCalls = 256
)

// ErrFrameTooLarge is a framed message past maxFrame, written or read.
var ErrFrameTooLarge = errors.New("frame too large")

// The reasons the relay gives (StreamRefusal.reason, ErrorReason.reason): the
// apps have words for them.
const (
	ReasonBusy   = "relay_busy"
	ReasonTooBig = "relay_too_big"
)

// refusal is the error of a stream the relay did not take, or a connection it
// ended, with the reason for the apps.
func refusal(key, message string) error { return reason.New(connect.CodeUnavailable, key, message) }

// tooBig is what a connection ended for a WebSocket message past
// maxWebSocketMessage is ended with, at either end; nil for any other err.
func tooBig(err error) error {
	if websocket.CloseStatus(err) == websocket.StatusMessageTooBig || errors.Is(err, websocket.ErrMessageTooBig) {
		return refusal(ReasonTooBig, fmt.Sprintf("a message on the connection to the server was larger than %d MiB", maxWebSocketMessage>>20))
	}
	return nil
}

// Refuse closes a stream the relay does not take, saying why to an opener
// that reads it.
func Refuse(st net.Conn, h *relayv1.StreamHeader, key, message string) {
	if h.GetTakesRefusal() {
		WriteFrame(st, &relayv1.StreamRefusal{Reason: key, Message: message})
	}
	st.Close()
}

// tunnelConn is a tunnel as its opener has it: the relay's refusal, in place
// of the machine's first bytes, is its error.
type tunnelConn struct {
	net.Conn
	begun bool
}

func (c *tunnelConn) Read(p []byte) (int, error) {
	if c.begun || len(p) == 0 {
		return c.Conn.Read(p)
	}
	n, err := c.Conn.Read(p[:1])
	if n == 0 {
		return 0, err
	}
	c.begun = true
	if p[0] != 0 {
		return n, err
	}
	var r relayv1.StreamRefusal
	if err := ReadFrame(io.MultiReader(bytes.NewReader(p[:1]), c.Conn), &r); err != nil {
		return 0, fmt.Errorf("read the relay's refusal: %w", err)
	}
	return 0, refusal(r.Reason, r.Message)
}
