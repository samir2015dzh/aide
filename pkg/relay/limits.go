package relay

import (
	"fmt"
	"io"
	"net/http"

	"connectrpc.com/connect"

	"github.com/samir2015dzh/aide/internal/reason"
	"github.com/samir2015dzh/aide/pkg/metrics"
	"github.com/samir2015dzh/aide/pkg/transport"
)

// What a connection may make the relay hold, and what happens past it (工单
// #309; the sizes are in pkg/transport/limits.go):
//
//   - A tunnel is spliced, never queued: 32 KiB each way in the copy, and at
//     most a yamux window (1 MiB, its buffer up to twice that) not taken yet
//     by a slow reader. Past that the writer waits, at its own end; no byte
//     is dropped.
//   - A stream past MaxStreams is refused, the others go on. A peer that
//     leaves hoardedStreams not closed is disconnected.
//   - A peer that takes nothing for writeStall is disconnected.
//   - What waits for a stream of updates is its newest state only
//     (updates.go, ownerwatch.go), what waits for an inbox has its quota
//     (messages.go), and a push past pushSem is dropped.
//   - A call or a frame too large is refused, before it is read.
var (
	// writeStall: how long one write (32 KiB at most) to a peer may wait
	// before its connection is closed; it connects again if it is still
	// there. Long, as a slow link looks the same for a while: Linux lets a
	// waiting writer on once a third of the send buffer (up to 4 MiB) is
	// free, 3.6 s at 400 KB/s, so this keeps links down to 5 KB/s. What waits
	// meanwhile is bounded by the windows. No shorter than ownerQuiet: an
	// iPhone in the background takes nothing, and keeps its connection.
	writeStall = ownerQuiet
	// hoardedStreams: streams refused or over that the peer has not closed
	// count too, for the 5 minutes yamux keeps them.
	hoardedStreams = 4 * transport.MaxStreams
)

var (
	mRefused = map[string]*metrics.Counter{
		"too_big":          metrics.Default.Counter(`aide_relay_refused_total{why="too_big"}`),
		"too_many_streams": metrics.Default.Counter(`aide_relay_refused_total{why="too_many_streams"}`),
		"push":             metrics.Default.Counter(`aide_relay_refused_total{why="push"}`),
	}
	mDropped = metrics.Default.Counter("aide_relay_peers_dropped_total")
)

// refused counts a refusal and logs it, once a minute for one why and who: a
// peer that goes on does not fill the log.
func (s *Server) refused(why, who, msg string, args ...any) {
	mRefused[why].Inc()
	if s.refusals.Allow(why + " " + who) {
		s.log.Warn(msg, append(args, "who", who, "more", "not logged for a minute")...)
	}
}

// limitCalls refuses a call whose request is larger than most, as it is read.
func (s *Server) limitCalls(most int64, h http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		who := "anybody"
		if p := peerFrom(r.Context()); p != nil {
			who = p.subject.ID
		}
		r.Body = &limitedBody{ReadCloser: r.Body, left: most, refuse: func() error {
			s.refused("too_big", who, "call refused: its request is too large", "call", r.URL.Path, "most", most)
			return reason.New(connect.CodeResourceExhausted, transport.ReasonTooBig, fmt.Sprintf("too large for the server: at most %d MiB", most>>20))
		}}
		h.ServeHTTP(w, r)
	})
}

type limitedBody struct {
	io.ReadCloser
	left   int64
	refuse func() error
}

func (b *limitedBody) Read(p []byte) (int, error) {
	n, err := b.ReadCloser.Read(p)
	if b.left -= int64(n); b.left < 0 {
		return 0, b.refuse()
	}
	return n, err
}
