package e2e

import (
	"bytes"
	"encoding/json"
	"image/color"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/modelcontextprotocol/go-sdk/mcp"
)

// checkMCPAttach sends files through the gateway as an agent in a container
// does (工单 #240): file_upload, its shell PUTting each file, then
// session_start and message_send naming them in attach. The agent gets the
// picture as an image and the other files saved on the machine, byte for
// byte; the session's events list each with its name, type and size.
func checkMCPAttach(t *testing.T, session *mcp.ClientSession, dir string) {
	t.Helper()
	upload := func(name string, data []byte) string {
		t.Helper()
		doc := callTool(t, session, "file_upload", map[string]any{"name": name})
		var up struct {
			Upload struct{ File, URL string } `json:"upload"`
		}
		if !doc.OK || json.Unmarshal(doc.raw, &up) != nil || up.Upload.URL == "" {
			t.Fatalf("file_upload %s: %s", name, doc.raw)
		}
		req, _ := http.NewRequest(http.MethodPut, up.Upload.URL, bytes.NewReader(data))
		res, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		b, _ := io.ReadAll(res.Body)
		res.Body.Close()
		if res.StatusCode != http.StatusOK {
			t.Fatalf("PUT %s: %d %s", name, res.StatusCode, b)
		}
		return up.Upload.File
	}
	shot := filepath.Join(dir, "shot.png")
	writePNG(t, shot, color.RGBA{0, 0x80, 0, 0xff})
	png, _ := os.ReadFile(shot)
	notes := []byte("The secret number is 4217.\n")

	doc := callTool(t, session, "session_start", map[string]any{"project": "demo", "prompt": "images", "wait": true, "timeout": "45s",
		"attach": []any{upload("shot.png", png), upload("notes.txt", notes)}})
	var started struct {
		Session struct {
			SessionID string `json:"session_id"`
			Result    string `json:"result"`
		} `json:"session"`
	}
	if !doc.OK || json.Unmarshal(doc.raw, &started) != nil || !strings.Contains(started.Session.Result, "images: shot.png") {
		t.Fatalf("session_start with files: %s", doc.raw)
	}
	id := started.Session.SessionID
	more := []byte("build failed at step 3\n")
	if doc = callTool(t, session, "message_send", map[string]any{"to": id, "message": "files", "wait": true, "timeout": "45s",
		"attach": []any{upload("build.log", more)}}); !doc.OK || !strings.Contains(string(doc.raw), "files: build.log") {
		t.Fatalf("message_send with a file: %s", doc.raw)
	}
	// A file goes once: named again, it is refused, saying why.
	if again := callTool(t, session, "message_send", map[string]any{"to": id, "message": "files", "attach": []any{"up_gone"}}); again.OK || again.Error.Kind != "usage" ||
		!strings.Contains(again.Error.Message, "file_upload") {
		t.Fatalf("attach of no upload: %s", again.raw)
	}

	doc = callTool(t, session, "session_events", map[string]any{"session_id": id, "limit": 100})
	var page struct {
		Events []struct {
			Type        string `json:"type"`
			Attachments []struct {
				Name      string `json:"name"`
				MediaType string `json:"media_type"`
				Size      int    `json:"size"`
				Path      string `json:"path"`
				Image     bool   `json:"image"`
			} `json:"attachments"`
		} `json:"events"`
	}
	if !doc.OK || json.Unmarshal(doc.raw, &page) != nil {
		t.Fatalf("session_events: %s", doc.raw)
	}
	want := map[string][]byte{"shot.png": png, "notes.txt": notes, "build.log": more}
	for _, e := range page.Events {
		for _, a := range e.Attachments {
			data, ok := want[a.Name]
			if !ok || a.Size != len(data) || a.Image != (a.Name == "shot.png") || (a.Name == "notes.txt" && a.MediaType != "text/plain") {
				t.Fatalf("listed: %+v", a)
			}
			if b, err := os.ReadFile(a.Path); err != nil || !bytes.Equal(b, data) {
				t.Fatalf("%s as the machine saved it: %q %v", a.Name, b, err)
			}
			delete(want, a.Name)
		}
	}
	if len(want) != 0 {
		t.Fatalf("not listed: %v in %s", want, doc.raw)
	}
}
