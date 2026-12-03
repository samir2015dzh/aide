package machine

import (
	"testing"
	"time"

	"github.com/samir2015dzh/aide/pkg/transport"
)

// 工单 #239 R-L01: the notices that waited for the relay go one call at a
// time; a question answered while an earlier one is on its way is not news
// any more, and its notice does not go.
func TestRL01AnsweredWhileOthersGoIsNotSent(t *testing.T) {
	n := &Machine{}
	base := time.Now().Add(-time.Minute) // both kept while the relay was away
	n.keepNotice("s_1", waitingNotice{at: base, kind: "turn_done"})
	n.keepNotice("s_2", waitingNotice{at: base.Add(time.Second), kind: "question"})
	var handed []string
	n.notices.hand = func(_ *transport.RelayConn, w waitingNotice) error {
		handed = append(handed, w.kind)
		if w.kind == "turn_done" {
			n.dropWaitingNotice("s_2", "question") // answered while s_1's call was under way
		}
		return nil
	}
	n.sendWaitingNotices(nil)
	if len(handed) != 1 || handed[0] != "turn_done" {
		t.Fatalf("handed: %v", handed)
	}
}
