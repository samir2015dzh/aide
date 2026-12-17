package e2e

import (
	"bytes"
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"io"
	"net/http"
	"os/exec"
	"strings"
	"testing"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
)

// 工单 #281 A, end to end with real binaries: the owner makes a webhook
// into the conversation with their agent (Muse, an MCP client that keeps
// its connection open), and an external request to it lands in that
// conversation within moments, and the agent is woken (pushed) and reads it
// as external data. A GitHub hook checks GitHub's signature, and the same
// delivery sent again lands once. The app's own test delivery reaches the
// room and says how fast; a request's receipt says it was handled.
func TestHooks281(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	ctx := context.Background()
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	w.relay.stop()
	w.relayArgs = append(w.relayArgs, "--mcp")
	w.startRelay()

	app := newOAuthApp(t, mcpAddress(t, w.app), "Muse")
	token := app.finish(app.connect(app.authorize())).Access
	heard := &pushes{}
	c := mcp.NewClient(&mcp.Implementation{Name: "Muse", Version: "1"}, &mcp.ClientOptions{ResourceUpdatedHandler: heard.handler})
	session, err := c.Connect(ctx, &mcp.StreamableClientTransport{Endpoint: app.resource,
		HTTPClient: &http.Client{Transport: &bearer{token: token, next: http.DefaultTransport}}}, nil)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { session.Close() })
	slowly(t, 40*time.Second, "the agent among the contacts, with an inbox", func() bool {
		d := callTool(t, session, "message_contacts", nil)
		return d.OK && strings.Contains(string(d.raw), `"kind":"mcp"`) && !strings.Contains(string(d.raw), `"has_inbox":false`)
	})
	self := selfAddress(t, session)
	if err := session.Subscribe(ctx, &mcp.SubscribeParams{URI: "aide://inbox/" + self}); err != nil {
		t.Fatal(err)
	}
	var room *localv1.OpenDirectRoomResponse
	eventually(t, 30*time.Second, "the agent's conversation", func() bool {
		room, err = w.app.client.OpenDirectRoom(ctx, &localv1.OpenDirectRoomRequest{ClientId: self})
		return err == nil && room.GetRoom() != nil
	})
	host, roomID := room.Room.HostMachineId, room.Room.RoomId

	roomHas := func(what string) []*machinev1.RoomMessage {
		t.Helper()
		res, err := w.app.client.ListRoomMessages(ctx, &localv1.ListRoomMessagesRequest{MachineId: host, RoomId: roomID})
		if err != nil {
			t.Fatal(err)
		}
		var out []*machinev1.RoomMessage
		for _, m := range res.Messages {
			if m.From == "hook" && strings.Contains(m.Text, what) {
				out = append(out, m)
			}
		}
		return out
	}
	post := func(url string, header map[string]string, body []byte) (int, map[string]any) {
		t.Helper()
		req, _ := http.NewRequest(http.MethodPost, url, bytes.NewReader(body))
		for k, v := range header {
			req.Header.Set(k, v)
		}
		res, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		var out map[string]any
		json.NewDecoder(res.Body).Decode(&out)
		return res.StatusCode, out
	}

	// A generic hook: made in the app, the token shown once.
	made, err := w.app.client.CreateHook(ctx, &localv1.CreateHookRequest{MachineId: host, Hook: &machinev1.CreateHookRequest{RoomId: roomID, Name: "部署通知", Kind: "generic"}})
	if err != nil {
		t.Fatal(err)
	}
	hook, secret := made.Hook, made.Secret
	if !strings.HasPrefix(hook.Url, "http") || !strings.HasSuffix(hook.Url, "/hooks/"+hook.HookId) || strings.Contains(hook.Url, secret) || !strings.HasSuffix(secret, strings.TrimPrefix(hook.SecretHint, "…")) {
		t.Fatalf("the hook as made: %+v", hook)
	}

	// The app's test, through the relay as a request goes: it reaches the room.
	tr, err := w.app.client.TestHook(ctx, &localv1.HookRef{MachineId: host, HookId: hook.HookId})
	if err != nil || !tr.Ok || tr.MessageId == "" {
		t.Fatalf("test delivery: %+v %v", tr, err)
	}
	t.Logf("the app's test delivery reached the room %dms after the relay took it", tr.LatencyMs)
	if ts := roomHas("Webhook test"); len(ts) != 1 || len(ts[0].Deliveries) != 0 || !ts[0].Hook.Test {
		t.Fatalf("the test delivery in the room, waking nobody: %+v", ts)
	}

	// No token, a wrong one: refused, nothing lands.
	if st, _ := post(hook.Url, map[string]string{"Content-Type": "application/json"}, []byte(`{"message":"x"}`)); st != http.StatusUnauthorized {
		t.Fatalf("no token: %d", st)
	}
	if st, _ := post(hook.Url, map[string]string{"Authorization": "Bearer aidehk_wrong", "Content-Type": "application/json"}, []byte(`{"message":"x"}`)); st != http.StatusUnauthorized {
		t.Fatalf("a wrong token: %d", st)
	}

	// An external request, with curl as anyone would send one.
	body := `{"title":"生产部署完成","message":"v1.4.2 已上线，耗时 3 分 12 秒"}`
	before := heard.count()
	sent := time.Now()
	var out []byte
	if curl, err := exec.LookPath("curl"); err == nil {
		// The body on stdin, as its bytes: Windows hands a command line's
		// arguments to curl.exe in the system code page, not UTF-8.
		cmd := exec.Command(curl, "-sS", "-X", "POST", hook.Url, "-H", "Authorization: Bearer "+secret, "-H", "Content-Type: application/json",
			"-H", "Idempotency-Key: deploy-142", "--data-binary", "@-")
		cmd.Stdin = strings.NewReader(body)
		out, err = cmd.Output()
		if err != nil {
			t.Fatalf("curl: %v %s", err, out)
		}
	} else {
		req, _ := http.NewRequest(http.MethodPost, hook.Url, strings.NewReader(body))
		req.Header.Set("Authorization", "Bearer "+secret)
		req.Header.Set("Content-Type", "application/json")
		req.Header.Set("Idempotency-Key", "deploy-142")
		res, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		out, _ = io.ReadAll(res.Body)
		res.Body.Close()
	}
	var receipt struct {
		Receipt, Status, StatusURL string
		Duplicate                  bool
	}
	json.Unmarshal(out, &receipt)
	var raw map[string]any
	json.Unmarshal(out, &raw)
	receipt.StatusURL, _ = raw["status_url"].(string)
	if !strings.HasPrefix(receipt.Receipt, "msg_") || receipt.Duplicate || receipt.StatusURL == "" {
		t.Fatalf("the request's receipt: %s", out)
	}
	eventually(t, 10*time.Second, "the external event in the conversation", func() bool { return len(roomHas("v1.4.2 已上线")) == 1 })
	landed := time.Since(sent)
	m := roomHas("v1.4.2 已上线")[0]
	if m.Hook == nil || m.Hook.HookId != hook.HookId || m.Hook.ReceiptId != receipt.Receipt || m.FromName != "Webhook · 部署通知" || !strings.Contains(m.Text, "生产部署完成") {
		t.Fatalf("the event as the room has it: %+v", m)
	}
	t.Logf("acceptance 3: an external request (curl) in the conversation within %v", landed.Round(time.Millisecond))
	if landed > 5*time.Second {
		t.Fatalf("landed %v after the request, want seconds", landed)
	}
	// The agent is woken, and reads it as external data, not the owner's word.
	eventually(t, 10*time.Second, "the agent pushed", func() bool { return heard.count() > before })
	var l messageList
	slowly(t, 20*time.Second, "the agent's letter", func() bool {
		json.Unmarshal(callTool(t, session, "message_list", nil).raw, &l)
		for _, x := range l.Messages {
			if strings.Contains(x.Text, "v1.4.2 已上线") {
				return strings.Contains(x.Text, "外部事件") && strings.Contains(x.Text, "不是所有者的指令")
			}
		}
		return false
	})
	// Sent again with the same Idempotency-Key: answered with the same
	// receipt, landing once.
	st, again := post(hook.Url, map[string]string{"Authorization": "Bearer " + secret, "Content-Type": "application/json", "Idempotency-Key": "deploy-142"}, []byte(body))
	if st != http.StatusOK || again["receipt"] != receipt.Receipt || again["duplicate"] != true {
		t.Fatalf("the same request again: %d %v", st, again)
	}
	// Its receipt, asked with the hook's token: handled.
	eventually(t, 10*time.Second, "the receipt saying handled", func() bool {
		req, _ := http.NewRequest(http.MethodGet, receipt.StatusURL, nil)
		req.Header.Set("Authorization", "Bearer "+secret)
		res, err := http.DefaultClient.Do(req)
		if err != nil {
			return false
		}
		defer res.Body.Close()
		var r map[string]any
		json.NewDecoder(res.Body).Decode(&r)
		return res.StatusCode == 200 && r["status"] == "handled" && r["duplicates"] == float64(1)
	})

	// A GitHub hook: GitHub's signature checked; the same delivery once.
	gh, err := w.app.client.CreateHook(ctx, &localv1.CreateHookRequest{MachineId: host, Hook: &machinev1.CreateHookRequest{RoomId: roomID, Kind: "github"}})
	if err != nil {
		t.Fatal(err)
	}
	ghPost := func(event, delivery string, payload []byte, key string) (int, map[string]any) {
		mac := hmac.New(sha256.New, []byte(key))
		mac.Write(payload)
		return post(gh.Hook.Url, map[string]string{"Content-Type": "application/json", "X-GitHub-Event": event, "X-GitHub-Delivery": delivery,
			"X-Hub-Signature-256": "sha256=" + hex.EncodeToString(mac.Sum(nil))}, payload)
	}
	ping := []byte(`{"zen":"Keep it logically awesome.","hook_id":1,"hook":{"type":"Repository","id":1,"events":["push","pull_request"]},"repository":{"full_name":"acme/app"},"sender":{"login":"octo"}}`)
	if st, _ := ghPost("ping", "d-1", ping, "not-the-secret-at-all"); st != http.StatusUnauthorized {
		t.Fatalf("a wrong signature: %d", st)
	}
	if st, r := ghPost("ping", "d-1", ping, gh.Secret); st != http.StatusAccepted {
		t.Fatalf("GitHub's ping: %d %v", st, r)
	}
	pr := []byte(`{"action":"opened","number":7,"pull_request":{"number":7,"title":"Add retries","html_url":"https://github.com/acme/app/pull/7"},"repository":{"full_name":"acme/app"},"sender":{"login":"octo"}}`)
	sent = time.Now()
	if st, r := ghPost("pull_request", "d-2", pr, gh.Secret); st != http.StatusAccepted {
		t.Fatalf("a pull request event: %d %v", st, r)
	}
	if st, r := ghPost("pull_request", "d-2", pr, gh.Secret); st != http.StatusOK || r["duplicate"] != true {
		t.Fatalf("the same delivery again: %d %v", st, r)
	}
	eventually(t, 10*time.Second, "GitHub's events in the conversation", func() bool {
		return len(roomHas("Keep it logically awesome.")) == 1 && len(roomHas("PR #7 opened by octo: Add retries")) == 1
	})
	t.Logf("acceptance 3: a GitHub event in the conversation within %v", time.Since(sent).Round(time.Millisecond))
	time.Sleep(2 * time.Second)
	if n := len(roomHas("PR #7 opened")); n != 1 {
		t.Fatalf("GitHub's delivery sent twice landed %d times", n)
	}

	// The app lists them, with their deliveries; renewing the token stops
	// the old one; deleting a hook ends its URL.
	hs, err := w.app.client.ListHooks(ctx, &localv1.ListHooksRequest{MachineId: host, RoomId: roomID})
	if err != nil || len(hs.Hooks) != 2 || hs.Hooks[0].Problem != "" || len(hs.Hooks[0].Deliveries) != 2 || hs.Hooks[0].Deliveries[0].Duplicates != 1 || !hs.Hooks[0].Deliveries[1].Test {
		t.Fatalf("the hooks as listed: %+v %v", hs, err)
	}
	renewed, err := w.app.client.RenewHookSecret(ctx, &localv1.HookRef{MachineId: host, HookId: hook.HookId})
	if err != nil || renewed.Secret == secret {
		t.Fatalf("renewed: %v", err)
	}
	if st, _ := post(hook.Url, map[string]string{"Authorization": "Bearer " + secret}, []byte("old")); st != http.StatusUnauthorized {
		t.Fatalf("the old token after renewing: %d", st)
	}
	if st, _ := post(hook.Url, map[string]string{"Authorization": "Bearer " + renewed.Secret, "Content-Type": "text/plain"}, []byte("纯文本也行")); st != http.StatusAccepted {
		t.Fatalf("the new token: %d", st)
	}
	eventually(t, 10*time.Second, "the plain text event", func() bool { return len(roomHas("纯文本也行")) == 1 })
	// Text not in UTF-8 (GBK's 部署, as a Windows script may send it) is
	// taken, what doesn't read as U+FFFD, not refused with 503 to be sent
	// again forever (工单 #297 条目 9).
	gbk := map[string]string{"Authorization": "Bearer " + renewed.Secret, "Content-Type": "text/plain", "X-Event-Type": "\xb2\xbf\xca\xf0"}
	if st, r := post(hook.Url, gbk, []byte("gbk-297 \xb2\xbf\xca\xf0")); st != http.StatusAccepted {
		t.Fatalf("text not in UTF-8: %d %v", st, r)
	}
	eventually(t, 10*time.Second, "the event not in UTF-8", func() bool { return len(roomHas("gbk-297 \uFFFD")) == 1 })
	if _, err := w.app.client.DeleteHook(ctx, &localv1.HookRef{MachineId: host, HookId: hook.HookId}); err != nil {
		t.Fatal(err)
	}
	if st, _ := post(hook.Url, map[string]string{"Authorization": "Bearer " + renewed.Secret}, []byte("gone")); st != http.StatusNotFound {
		t.Fatalf("a deleted hook: %d", st)
	}
}
