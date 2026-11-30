package e2e

import (
	"context"
	"fmt"
	"log/slog"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"google.golang.org/protobuf/encoding/protojson"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/local/v1/localv1connect"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/mobile"
)

// TestAndroidAntigravityEffort (工单 #203 A): the phone chooses an Antigravity conversation's reasoning effort as its
// composer does, on the core the Android app runs. Once a session here has told its models, the phone's machine list
// carries the catalog with each model's efforts (#197), as the app reads it (protojson: modelCatalogs, its times as
// strings); a conversation the phone starts with an effort and the default model runs at that effort — the agent
// itself says so — and the phone reads the effort back from the session.
func TestAndroidAntigravityEffort(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	home := t.TempDir()
	os.Mkdir(filepath.Join(home, "antigravity-acp"), 0o700)
	os.WriteFile(filepath.Join(home, "antigravity-acp", "settings.json"), []byte(`{"auth":{"type":"oauth-personal"}}`), 0o600)
	w := newOwnerMac(t, []string{"GEMINI_HOME=" + home, "FAKE_ACP_STATE=" + t.TempDir(), "AIDE_ANTIGRAVITY_BIN=" + filepath.Join(binaries(t), "fakeacp"+exe),
		"FAKE_ACP_CONFIG=1", "FAKE_ACP_MODELS=gemini-4-carbon,gemini-3.5-flash", "FAKE_ACP_EFFORTS=gemini-4-carbon=low|medium|high;gemini-3.5-flash=low|high"},
		&localv1.GrantSpec{Agents: []string{"antigravity"}})
	ctx := context.Background()
	st, err := w.app.client.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	// Its models are told in a session: one first, on its default model.
	if s, r := w.startSession(time.Minute, "--agent", "antigravity", "--wait", "--prompt", "say first"); r.code != 0 || s.Status != "idle" {
		t.Fatalf("the first session: %+v", r)
	}

	// The phone: its data outside t.TempDir, as TestPersonas' (the core has no Close).
	phoneDir, err := os.MkdirTemp("", "aide-phone-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { os.RemoveAll(phoneDir) })
	core, err := mobile.Start(phoneDir, slog.Default())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(core.Pause)
	phone := localv1connect.NewLocalServiceClient(&http.Client{Transport: &bearer{token: core.Token(), next: http.DefaultTransport}}, fmt.Sprintf("http://127.0.0.1:%d", core.Port()))
	if _, err := phone.LogIn(ctx, &localv1.LogInRequest{RelayUrl: st.RelayUrl, Account: testAccount, Password: testPassword, Label: "Xiaomi 15 Pro", Platform: "android"}); err != nil {
		t.Fatalf("phone log in: %v", err)
	}

	// The efforts its composer offers: the default model's, from the catalog its session left.
	var doc string
	eventually(t, time.Minute, "Antigravity's model catalog on the phone", func() bool {
		res, err := phone.ListMachines(ctx, &localv1.ListMachinesRequest{})
		if err != nil {
			return false
		}
		for _, m := range res.Machines {
			for _, a := range m.GetStatus().GetAgents() {
				if a.Name != "antigravity" {
					continue
				}
				for _, c := range a.ModelCatalogs {
					if c.State != "known" || c.DefaultModel != "gemini-4-carbon" {
						continue
					}
					for _, x := range c.Models {
						if x.Id == "gemini-4-carbon" && strings.Join(x.Efforts, ",") == "low,medium,high" {
							b, _ := protojson.Marshal(a)
							doc = string(b)
							return true
						}
					}
				}
			}
		}
		return false
	})
	// As the app's AgentStatus reads it (api/Models.kt AgentModelCatalog).
	for _, want := range []string{`"modelCatalogs":[`, `"defaultModel":"gemini-4-carbon"`, `"efforts":["low","medium","high"]`, `"observedAtUnixMs":"`} {
		if !strings.Contains(strings.ReplaceAll(doc, " ", ""), want) {
			t.Fatalf("the app reads %s in: %s", want, doc)
		}
	}

	// A new conversation from the phone, its effort chosen and its model left at the default, as the composer sends it.
	res, err := phone.StartSession(ctx, &localv1.StartSessionRequest{MachineId: st.LocalMachineId,
		Session: &sessionv1.StartSessionRequest{IdempotencyKey: "t203-effort", ProjectId: "demo", Agent: "antigravity", Prompt: "config", Effort: "high"}})
	if err != nil {
		t.Fatalf("start from the phone: %v", err)
	}
	id := res.GetSession().GetSessionId()
	var s *sessionv1.Session
	eventually(t, time.Minute, "the phone's conversation done", func() bool {
		list, err := phone.ListSessions(ctx, &localv1.ListSessionsRequest{})
		if err != nil {
			return false
		}
		i := slices.IndexFunc(list.Sessions, func(x *sessionv1.Session) bool { return x.SessionId == id })
		if i < 0 || list.Sessions[i].Status != sessionv1.SessionStatus_SESSION_STATUS_IDLE {
			return false
		}
		s = list.Sessions[i]
		return true
	})
	// The agent ran it at the effort chosen, on its default model; the phone reads the effort back.
	if got := s.GetResult() + " " + eventsOf(w, id); !strings.Contains(got, "config: gemini-4-carbon high") {
		t.Fatalf("the agent ran with: %s", got)
	}
	if s.Effort != "high" {
		t.Fatalf("the effort read back on the phone: %q", s.Effort)
	}
}
