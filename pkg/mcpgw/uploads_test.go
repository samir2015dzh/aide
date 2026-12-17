package mcpgw

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/samir2015dzh/aide/internal/cli"
)

type bearerTransport struct{ token string }

func (b bearerTransport) RoundTrip(r *http.Request) (*http.Response, error) {
	r = r.Clone(r.Context())
	r.Header.Set("Authorization", "Bearer "+b.token)
	return http.DefaultTransport.RoundTrip(r)
}

// connect connects an app and returns its MCP session.
func (f *fixture) connect() *mcp.ClientSession {
	f.t.Helper()
	redirect := "http://127.0.0.1/callback"
	client := f.register(redirect)
	code := f.browser().consentCode(client, redirect)
	st, tok := f.token(url.Values{"grant_type": {"authorization_code"}, "code": {code}, "redirect_uri": {redirect}, "client_id": {client}, "code_verifier": {verifier}})
	if st != http.StatusOK {
		f.t.Fatalf("token: %d %v", st, tok)
	}
	c := mcp.NewClient(&mcp.Implementation{Name: "uploader", Version: "1"}, nil)
	s, err := c.Connect(context.Background(), &mcp.StreamableClientTransport{Endpoint: f.srv.URL + "/mcp",
		HTTPClient: &http.Client{Transport: bearerTransport{tok["access_token"].(string)}}}, nil)
	if err != nil {
		f.t.Fatal(err)
	}
	f.t.Cleanup(func() { s.Close() })
	return s
}

type uploadDoc struct {
	OK     bool `json:"ok"`
	Upload struct {
		File, URL, Name string
	} `json:"upload"`
	Error *struct{ Kind, Message string } `json:"error"`
}

func callUpload(t *testing.T, s *mcp.ClientSession, name string) uploadDoc {
	t.Helper()
	res, err := s.CallTool(context.Background(), &mcp.CallToolParams{Name: "file_upload", Arguments: map[string]any{"name": name}})
	if err != nil {
		t.Fatal(err)
	}
	var d uploadDoc
	if err := json.Unmarshal([]byte(res.Content[0].(*mcp.TextContent).Text), &d); err != nil {
		t.Fatal(err)
	}
	return d
}

func put(t *testing.T, u string, body []byte) (int, string) {
	t.Helper()
	req, _ := http.NewRequest(http.MethodPut, u, bytes.NewReader(body))
	res, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer res.Body.Close()
	b, _ := io.ReadAll(res.Body)
	return res.StatusCode, string(b)
}

// 工单 #240: an agent attaches files through the gateway. file_upload gives
// an address its shell PUTs a file to; attach of session_start and
// message_send names the file, which goes on as the CLI's --file, and only
// for the connection that uploaded it; what is too large is refused at once
// with the limits.
func TestUploadsAttachFiles240(t *testing.T) {
	f := newFixture(t, nil)
	s := f.connect()
	tools, err := s.ListTools(context.Background(), nil)
	if err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"session_start", "message_send"} {
		i := slices.IndexFunc(tools.Tools, func(tl *mcp.Tool) bool { return tl.Name == name })
		b, _ := json.Marshal(tools.Tools[i].InputSchema)
		if !strings.Contains(string(b), `"attach"`) || !strings.Contains(tools.Tools[i].Description, "file_upload") {
			t.Fatalf("%s does not offer attach: %s", name, b)
		}
	}

	d := callUpload(t, s, `C:\shots\screen shot.png`)
	if !d.OK || d.Upload.Name != "screen shot.png" || !strings.HasPrefix(d.Upload.URL, f.srv.URL+"/mcp/upload/up_") || !strings.HasPrefix(d.Upload.File, "up_") {
		t.Fatalf("file_upload: %+v", d)
	}
	if bad := callUpload(t, s, ""); bad.OK || bad.Error.Kind != "usage" {
		t.Fatalf("file_upload without a name: %+v", bad)
	}
	var conn string
	f.g.files.mu.Lock()
	conn = f.g.files.m[d.Upload.File].conn
	f.g.files.mu.Unlock()
	start := f.g.tools[slices.IndexFunc(f.g.tools, func(t cli.Tool) bool { return t.Name == "session_start" })]

	// Named before its bytes came: refused, saying so.
	if _, _, err := f.g.attachArgs(conn, start, map[string]any{"attach": []any{d.Upload.File}}); err == nil || !strings.Contains(err.Error(), "has not been uploaded") {
		t.Fatalf("attach before the upload: %v", err)
	}
	png := []byte("\x89PNG\r\n\x1a\nfake")
	if st, body := put(t, d.Upload.URL, png); st != http.StatusOK || !strings.Contains(body, `"size":12`) {
		t.Fatalf("put: %d %s", st, body)
	}
	if st, body := put(t, d.Upload.URL, png); st != http.StatusConflict {
		t.Fatalf("a second put: %d %s", st, body)
	}
	if _, _, err := f.g.attachArgs("another-connection", start, map[string]any{"attach": []any{d.Upload.File}}); err == nil {
		t.Fatal("another connection attached the file")
	}
	values := map[string]any{"prompt": "look", "attach": []any{d.Upload.File, d.Upload.File}}
	ids, args, err := f.g.attachArgs(conn, start, values)
	if err != nil || len(ids) != 1 || len(args) != 1 || !strings.HasPrefix(args[0], "--file=") || filepath.Base(args[0]) != "screen shot.png" {
		t.Fatalf("attach: %v %v %v", ids, args, err)
	}
	if _, ok := values["attach"]; ok {
		t.Fatal("attach stays among the CLI's values")
	}
	if b, err := os.ReadFile(strings.TrimPrefix(args[0], "--file=")); err != nil || !bytes.Equal(b, png) {
		t.Fatalf("the saved file: %q %v", b, err)
	}
	// A call that did not reach the session keeps it; one that did forgets it.
	f.g.sent(ids, 2)
	if _, _, err := f.g.attachArgs(conn, start, map[string]any{"attach": []any{d.Upload.File}}); err != nil {
		t.Fatalf("kept after a usage error: %v", err)
	}
	f.g.sent(ids, 0)
	if _, _, err := f.g.attachArgs(conn, start, map[string]any{"attach": []any{d.Upload.File}}); err == nil {
		t.Fatal("the file stayed after the message carried it")
	}
	if _, err := os.Stat(strings.TrimPrefix(args[0], "--file=")); !os.IsNotExist(err) {
		t.Fatalf("its file stayed: %v", err)
	}

	// Too large: refused at once, naming the limits, and the address can be used again.
	big := callUpload(t, s, "big.zip")
	if st, body := put(t, big.Upload.URL, make([]byte, maxUploadBytes+1)); st != http.StatusRequestEntityTooLarge || !strings.Contains(body, "32 MiB") || !strings.Contains(body, "20 files") {
		t.Fatalf("too large: %d %s", st, body)
	}
	if st, body := put(t, big.Upload.URL, []byte("small")); st != http.StatusOK {
		t.Fatalf("again after too large: %d %s", st, body)
	}
	// What waits counts: 32 MiB in all.
	rest := callUpload(t, s, "rest.bin")
	if st, body := put(t, rest.Upload.URL, make([]byte, maxUploadBytes)); st != http.StatusRequestEntityTooLarge || !strings.Contains(body, "room for") {
		t.Fatalf("over what waits: %d %s", st, body)
	}
	// At most 20 wait.
	for i := 0; i < maxUploads-2; i++ { // big.zip and rest.bin wait too
		if d := callUpload(t, s, "n.txt"); !d.OK {
			t.Fatalf("upload %d: %+v", i, d)
		}
	}
	if d := callUpload(t, s, "one-too-many.txt"); d.OK || !strings.Contains(d.Error.Message, "20 files") {
		t.Fatalf("21st upload: %+v", d)
	}
	// They expire.
	f.clock.add(uploadTTL + time.Minute)
	if st, _ := put(t, rest.Upload.URL, []byte("late")); st != http.StatusNotFound {
		t.Fatalf("an expired address: %d", st)
	}
	if d := callUpload(t, s, "fresh.txt"); !d.OK {
		t.Fatalf("after they expired: %+v", d)
	}
}

// An upload's name is one file in a directory of its own: one that names a
// drive ("C:", which Windows reads as its root, \) or a device is refused,
// and forgetting an upload never takes another's with it (工单 #297 条目 30).
func TestUploadNameStaysInItsDirectory(t *testing.T) {
	f := newFixture(t, nil)
	one, two := f.connect(), f.connect()
	keep := callUpload(t, two, "keep.txt")
	if st, body := put(t, keep.Upload.URL, []byte("keep")); st != http.StatusOK {
		t.Fatalf("keep.txt: %d %s", st, body)
	}
	for _, name := range []string{"C:", `C:\`, "/", "..", "NUL"} {
		d := callUpload(t, one, name)
		if !d.OK {
			continue // refused: what Windows does with "C:", `C:\` and NUL
		}
		if st, _ := put(t, d.Upload.URL, []byte("x")); st != http.StatusOK {
			continue
		}
		f.g.files.mu.Lock()
		f.g.files.forget(d.Upload.File)
		f.g.files.mu.Unlock()
	}
	f.g.files.mu.Lock()
	up := f.g.files.m[keep.Upload.File]
	f.g.files.mu.Unlock()
	if up == nil {
		t.Fatal("keep.txt forgotten")
	}
	if _, err := os.Stat(up.path); err != nil {
		t.Fatalf("another connection's upload went with it: %v", err)
	}
}
