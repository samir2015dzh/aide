package mcpgw

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/samir2015dzh/aide/internal/cli"
)

// Files an agent attaches through the gateway (工单 #240). A tool call's
// arguments are what the model writes, no way to carry a picture's bytes:
// file_upload gives an address instead, which the agent's shell PUTs the
// file to (curl -T), and session_start and message_send name the file in
// attach, which the gateway passes on as the CLI's --file. An upload is
// its connection's alone, waits uploadTTL, and is gone once a message
// carried it.

const (
	uploadTTL = 30 * time.Minute
	// What a message carries at most, as the machine takes it
	// (internal/machine/attach.go): 20 files, 32 MiB in all. A
	// connection's waiting uploads stay within the same.
	maxUploads     = 20
	maxUploadBytes = 32 << 20
)

const uploadLimits = "a message carries at most 20 files, 32 MiB in all"

// attachTools are the tools that take attach.
var attachTools = map[string]bool{"session_start": true, "message_send": true}

const attachDescription = `To attach images or other files (documents, logs, archives), upload each first: call file_upload with its name, PUT the file's bytes to the url it returns (curl -T <file> '<url>'), then pass the returned file ids in attach. ` +
	`At most 20 files, 32 MiB in all, per message. The agent gets each file saved on its machine (images as images when it takes them); session_events lists them.`

type upload struct {
	conn, name string
	path       string // the file, once it came
	size       int64
	receiving  bool
	expires    time.Time
}

type uploads struct {
	mu  sync.Mutex
	dir string // made on first use
	m   map[string]*upload
}

// sweep forgets what expired. With u.mu held.
func (u *uploads) sweep(now time.Time) {
	for id, up := range u.m {
		if now.After(up.expires) && !up.receiving {
			u.forget(id)
		}
	}
}

// forget removes an upload and its file. With u.mu held.
func (u *uploads) forget(id string) {
	if up := u.m[id]; up != nil && up.path != "" {
		os.RemoveAll(filepath.Dir(up.path))
	}
	delete(u.m, id)
}

func (u *uploads) close() {
	u.mu.Lock()
	defer u.mu.Unlock()
	if u.dir != "" {
		os.RemoveAll(u.dir)
	}
	u.m = nil
}

// uploadTool is file_upload: an address to PUT one file to.
func (g *Gateway) uploadTool(ctx context.Context, req *mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	c, err := g.connectionOf(ctx, req)
	if err != nil {
		return docResult(failure(1, "internal", err.Error(), "", true)), nil
	}
	if c.State != StateActive {
		return docResult(failure(3, "revoked", g.status(c).Next, "", false)), nil
	}
	if why := g.limit(c.ID, false); why != "" {
		return docResult(failure(7, "rate_limit", why, "wait a little, then try again", true)), nil
	}
	var args struct {
		Name string `json:"name"`
	}
	if len(req.Params.Arguments) > 0 {
		json.Unmarshal(req.Params.Arguments, &args)
	}
	name := filepath.Base(strings.ReplaceAll(strings.TrimSpace(args.Name), `\`, "/"))
	// Not local: Windows reads "C:" as its root (\, its directory then
	// the one all uploads share) and NUL as a device (工单 #297).
	if name == "." || !filepath.IsLocal(name) || len(name) > 255 || strings.ContainsRune(name, 0) {
		return docResult(failure(2, "usage", "name is required: the file's name, such as screenshot.png", "", false)), nil
	}
	now := g.cfg.Now()
	f := &g.files
	f.mu.Lock()
	f.sweep(now)
	n := 0
	for _, up := range f.m {
		if up.conn == c.ID {
			n++
		}
	}
	if n >= maxUploads {
		f.mu.Unlock()
		return docResult(failure(2, "usage", fmt.Sprintf("%d uploads wait already: %s", n, uploadLimits),
			"attach them to a message first, or wait until they expire, 30 minutes after file_upload", false)), nil
	}
	if f.m == nil {
		f.m = map[string]*upload{}
	}
	id := "up_" + randomToken(24)
	f.m[id] = &upload{conn: c.ID, name: name, expires: now.Add(uploadTTL)}
	f.mu.Unlock()
	u := *g.resource
	u.Path, u.RawQuery, u.Fragment = "/mcp/upload/"+id, "", ""
	b, _ := json.MarshalIndent(map[string]any{"ok": true, "exit_code": 0, "error": nil,
		"upload": map[string]any{"file": id, "name": name, "url": u.String(), "method": "PUT", "max_bytes": maxUploadBytes, "expires_at": now.Add(uploadTTL).UTC().Format(time.RFC3339)},
		"hint":   "PUT the file's bytes to upload.url (curl -T <file> '" + u.String() + "'), then pass upload.file in attach of session_start or message_send; " + uploadLimits}, "", "  ")
	return docResult(b), nil
}

// handleUpload takes the bytes of a file file_upload named. The address is
// the capability: it names one file of one connection, once.
func (g *Gateway) handleUpload(w http.ResponseWriter, r *http.Request) {
	id := r.PathValue("id")
	now := g.cfg.Now()
	f := &g.files
	f.mu.Lock()
	f.sweep(now)
	up := f.m[id]
	switch {
	case up == nil:
		f.mu.Unlock()
		writeJSON(w, http.StatusNotFound, map[string]any{"error": "no such upload address, or it expired: call file_upload again"})
		return
	case up.path != "" || up.receiving:
		f.mu.Unlock()
		writeJSON(w, http.StatusConflict, map[string]any{"error": "this address took its file already: call file_upload for another file"})
		return
	}
	room := int64(maxUploadBytes)
	for _, o := range f.m {
		if o.conn == up.conn {
			room -= o.size
		}
	}
	if f.dir == "" {
		dir, err := os.MkdirTemp("", "aide-mcp-uploads-")
		if err != nil {
			f.mu.Unlock()
			writeJSON(w, http.StatusInternalServerError, map[string]any{"error": err.Error()})
			return
		}
		f.dir = dir
	}
	// Its room is held while it comes, from the connection's other uploads.
	up.receiving, up.size = true, room
	dir := filepath.Join(f.dir, id)
	f.mu.Unlock()

	path := filepath.Join(dir, up.name)
	size, err := saveUpload(path, http.MaxBytesReader(w, r.Body, room))
	f.mu.Lock()
	defer f.mu.Unlock()
	up.receiving, up.size = false, 0
	if err != nil {
		os.RemoveAll(dir)
		var tooBig *http.MaxBytesError
		if errors.As(err, &tooBig) {
			writeJSON(w, http.StatusRequestEntityTooLarge, map[string]any{"error": fmt.Sprintf("too large: %s, and this connection's waiting uploads leave room for %s", uploadLimits, sizeWords(room))})
			return
		}
		writeJSON(w, http.StatusBadRequest, map[string]any{"error": "the upload broke off: " + err.Error()})
		return
	}
	if f.m[id] != up { // closed meanwhile
		os.RemoveAll(dir)
		writeJSON(w, http.StatusNotFound, map[string]any{"error": "no such upload address, or it expired: call file_upload again"})
		return
	}
	up.path, up.size = path, size
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "file": id, "name": up.name, "size": size})
}

func saveUpload(path string, body io.Reader) (int64, error) {
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return 0, err
	}
	out, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if err != nil {
		return 0, err
	}
	n, err := io.Copy(out, body)
	if cerr := out.Close(); err == nil {
		err = cerr
	}
	return n, err
}

func sizeWords(n int64) string {
	if n >= 1<<20 {
		return fmt.Sprintf("%.1f MiB", float64(n)/(1<<20))
	}
	return fmt.Sprintf("%d KiB", n>>10)
}

// attachArgs takes the attach parameter out of a call's values: the
// connection's uploaded files, as --file arguments.
func (g *Gateway) attachArgs(conn string, t cli.Tool, values map[string]any) ([]string, []string, error) {
	v, ok := values["attach"]
	if !ok || !attachTools[t.Name] {
		return nil, nil, nil
	}
	delete(values, "attach")
	list, ok := v.([]any)
	if !ok {
		return nil, nil, errors.New("attach: a list of file ids from file_upload")
	}
	f := &g.files
	f.mu.Lock()
	defer f.mu.Unlock()
	f.sweep(g.cfg.Now())
	var ids, args []string
	for _, x := range list {
		id, _ := x.(string)
		up := f.m[id]
		switch {
		case up == nil || up.conn != conn:
			return nil, nil, fmt.Errorf("attach: no file %q: an id file_upload returned to this connection, within 30 minutes and not yet sent", id)
		case up.path == "":
			return nil, nil, fmt.Errorf("attach: %s (%s) has not been uploaded: PUT its bytes to the url file_upload returned first", id, up.name)
		case slices.Contains(ids, id):
			continue
		}
		ids = append(ids, id)
		args = append(args, "--file="+up.path)
	}
	return ids, args, nil
}

// sent forgets the files a message carried, once the command ran to the
// session (its exit code: done, the turn failed or timed out waiting, or it
// asked); on any other the files stay, for the call made again.
func (g *Gateway) sent(ids []string, code int) {
	if code != 0 && code != 5 && code != 6 && code != 8 {
		return
	}
	f := &g.files
	f.mu.Lock()
	defer f.mu.Unlock()
	for _, id := range ids {
		f.forget(id)
	}
}

// withAttach adds attach to the input schema of the tools that take it.
func withAttach(t cli.Tool, schema map[string]any) map[string]any {
	if attachTools[t.Name] {
		schema["properties"].(map[string]any)["attach"] = map[string]any{"type": "array", "items": map[string]any{"type": "string"},
			"description": "Files to attach: ids file_upload returned, once their bytes were PUT to its url (" + uploadLimits + ")"}
	}
	return schema
}
