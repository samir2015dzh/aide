package machine

import (
	"context"
	"os"
	"path/filepath"
	"testing"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// Deleting an archived conversation (工单 #199: the desktop's archived list deletes it) is for good: in the
// machine's database nothing of it is left — its record, events, turns, idempotency keys, tool outputs and sent
// messages — and its attachments go; what a restart reads back is the database, so it does not come back. The
// conversation left unarchived beside it keeps everything.
func TestDeleteArchivedSessionLeavesNothing(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	sess, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "say one", IdempotencyKey: "k-199",
		Attachments: []*sessionv1.Attachment{{Name: "notes.txt", Data: []byte("a test conversation")}}})
	if err != nil {
		t.Fatal(err)
	}
	gone := sess.SessionId
	h.wait(gone, idle)
	h.send(gone, "say two")
	h.wait(gone, idle)
	kept := h.start("say kept")
	h.wait(kept, idle)
	if _, err := h.s.Archive(ctx, owner, gone); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(h.s.attachmentsDir(gone)); err != nil {
		t.Fatalf("the attachments aren't saved: %v", err)
	}
	rowsOf := func(id string) map[string]int {
		out := map[string]int{}
		for _, table := range []string{"sessions", "session_events", "turns", "idempotency", "tool_outputs", "sent_messages"} {
			var n int
			if err := h.s.st.rdb.QueryRow(`SELECT count(*) FROM `+table+` WHERE session_id=?`, id).Scan(&n); err != nil {
				t.Fatal(err)
			}
			out[table] = n
		}
		return out
	}
	before := rowsOf(gone)
	if before["sessions"] != 1 || before["session_events"] == 0 || before["turns"] < 2 || before["idempotency"] != 1 {
		t.Fatalf("stored before the delete: %v", before)
	}
	keptBefore := rowsOf(kept)

	if err := h.s.Delete(ctx, owner, gone); err != nil {
		t.Fatal(err)
	}
	for table, n := range rowsOf(gone) {
		if n != 0 {
			t.Fatalf("%d rows of %s left in %s", n, gone, table)
		}
	}
	if _, err := os.Stat(filepath.Dir(h.s.attachmentsDir(gone))); !os.IsNotExist(err) {
		t.Fatalf("its attachments stay: %v", err)
	}
	list, _, _ := h.s.List(owner, &sessionv1.ListSessionsRequest{})
	if len(list) != 1 || list[0].SessionId != kept {
		t.Fatalf("listed after the delete: %v", sessionIDs(list))
	}
	if after := rowsOf(kept); after["sessions"] != 1 || after["session_events"] != keptBefore["session_events"] || after["turns"] != keptBefore["turns"] {
		t.Fatalf("the unarchived one changed: %v, was %v", after, keptBefore)
	}
	if got, err := h.s.Get(owner, kept); err != nil || got.Status != idle {
		t.Fatalf("the unarchived one: %v %v", got, err)
	}
}
