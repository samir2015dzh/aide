//go:build unix

package e2e

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"os"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

// TestRelayLimits: what a phone asks of the relay itself is refused when it
// is too large, with a reason the apps have words for, once in the relay's
// log however often it is asked, and everything goes on after it (工单 #309);
// what it says to a machine is not the relay's to measure: a message with as
// many bytes of attachments as a machine takes goes through whole, and comes
// back so.
func TestRelayLimits(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	ctx := context.Background()
	st, err := w.app.client.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	phone := joinMobile(t, w, st.RelayUrl, t.TempDir()).client
	persona := &identityv1.Persona{Name: "Reviewer", Icon: "star", Color: "#336699", MachineId: st.LocalMachineId, ProjectId: "demo", Agent: "claude"}
	persona.RolePrompt = strings.Repeat("Read it all. ", 5<<20/13)
	for range 3 {
		_, err := phone.SavePersona(ctx, &localv1.SavePersonaRequest{Persona: persona})
		if ce, key := reason.With(err); key != "relay_too_big" || ce.Code() != connect.CodeResourceExhausted {
			t.Fatalf("5 MiB of instructions: %v", err)
		}
	}
	if n := strings.Count(w.relay.output(), "its request is too large"); n != 1 {
		t.Fatalf("the relay logged it %d times", n)
	}
	persona.RolePrompt = strings.Repeat("Read it all. ", 100<<10/13)
	if _, err := phone.SavePersona(ctx, &localv1.SavePersonaRequest{Persona: persona}); err != nil {
		t.Fatalf("100 KB of instructions: %v", err)
	}

	data := make([]byte, 31<<20)
	rand.Read(data)
	sum := sha256.Sum256(data)
	began := time.Now()
	started, err := phone.StartSession(ctx, &localv1.StartSessionRequest{MachineId: st.LocalMachineId, Session: &sessionv1.StartSessionRequest{
		ProjectId: "demo", Agent: "claude", Prompt: "say got it", Attachments: []*sessionv1.Attachment{{Name: "recording.bin", Data: data}}}})
	if err != nil {
		t.Fatalf("31 MiB of attachments: %v", err)
	}
	t.Logf("31 MiB of attachments through the relay in %v", time.Since(began).Round(time.Millisecond))
	var saved *sessionv1.AttachmentInfo
	eventually(t, time.Minute, "the message with its file", func() bool {
		res, err := phone.ListSessionEvents(ctx, &localv1.ListSessionEventsRequest{SessionId: started.Session.SessionId, Limit: 50})
		if err != nil {
			return false
		}
		for _, e := range res.Events {
			if as := e.GetUserMessage().GetAttachments(); len(as) == 1 {
				saved = as[0]
			}
		}
		return saved != nil
	})
	if saved.Sha256 != hex.EncodeToString(sum[:]) {
		t.Fatalf("the file came as %s", saved.Sha256)
	}
	if b, err := os.ReadFile(saved.Path); err != nil || !bytes.Equal(b, data) {
		t.Fatalf("the file kept: %d bytes, %v", len(b), err)
	}
	// And back whole, in one answer.
	if res, err := phone.ReadAttachment(ctx, &sessionv1.ReadAttachmentRequest{SessionId: started.Session.SessionId, Sha256: saved.Sha256}); err != nil || !bytes.Equal(res.Data, data) {
		t.Fatalf("the file read back: %d bytes, %v", len(res.GetData()), err)
	}
	if out := w.relay.output(); strings.Contains(out, "dropped=") {
		t.Fatal("the relay dropped a connection")
	}
}
