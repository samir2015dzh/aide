package dshnative

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"net"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/samir2015dzh/aide/internal/legacy"
	"github.com/samir2015dzh/aide/internal/localipc"
)

// The Aide bridge plugin in DSH Desktop (apps/dsh-bridge,
// docs/dsh-takeover.md): it hands the owner's messages to the DSH Host that
// owns a session, in-process, so Aide never writes a DSH session itself.
// It publishes where it listens, and a token, in BridgeDir(home)/bridge.json.

// BridgeProtocol is the protocol version this client speaks.
const BridgeProtocol = 1

// BridgeDir is where the bridge of the DSH home meets aided.
func BridgeDir(home string) string { return filepath.Join(home, "aide-bridge") }

// rendezvousFile is the bridge's bridge.json: the plugin's, or while only
// that one exists, the one of the plugin installed before the rename
// (internal/legacy), which runs until DSH Desktop has the new one.
func rendezvousFile(home string) string {
	f := filepath.Join(BridgeDir(home), "bridge.json")
	if _, err := os.Stat(f); err != nil {
		if old := filepath.Join(home, legacy.DSHBridgeDir, "bridge.json"); fileExists(old) {
			return old
		}
	}
	return f
}

func fileExists(path string) bool { _, err := os.Stat(path); return err == nil }

var (
	// ErrBridgeNotInstalled: no bridge has ever run in this DSH home.
	ErrBridgeNotInstalled = errors.New("the Aide plugin has not run in DSH Desktop here: install it, then restart DSH Desktop")
	// ErrBridgeNotRunning: one ran, and does not answer now.
	ErrBridgeNotRunning = errors.New("the Aide plugin in DSH Desktop does not answer: open DSH Desktop (and check the plugin is on in its Plugins page)")
	// ErrBridgeTooOld: the plugin in DSH Desktop predates choosing a
	// session's model and permissions from Aide.
	ErrBridgeTooOld = errors.New("the Aide plugin in DSH Desktop is older than this Aide and can't set a session's model or permissions: install the new one (准备安装…), then restart DSH Desktop")
	// ErrBridgeNoImages: the plugin in DSH Desktop predates pictures in a
	// message (工单 #315).
	ErrBridgeNoImages = errors.New("the Aide plugin in DSH Desktop is too old to take files with a message: install the new one (准备安装…), then restart DSH Desktop")
	// ErrBridgeNoNative: the plugin in DSH Desktop can't run Aide's sessions
	// there: it predates it, or that DSH lacks what it takes.
	ErrBridgeNoNative = errors.New("the Aide plugin in DSH Desktop can't run Aide's sessions there: install the one this Aide brings (Connect page, or `aided dsh-bridge prepare`), then restart DSH Desktop; if it is that one already, update DSH Desktop")
)

// BridgeError is a refusal the bridge (or DSH behind it) answered with:
// Code is "timeout", "busy", "held", "used", "not-found", "unavailable",
// "bad-request" or "failed".
type BridgeError struct{ Code, Message string }

func (e *BridgeError) Error() string { return e.Message }

// IncompatibleError: the bridge answers in a way this client can't use.
type IncompatibleError struct{ Reason string }

func (e *IncompatibleError) Error() string { return e.Reason }

// Hello is the bridge's answer to hello.
type Hello struct {
	Protocol int    `json:"protocol"`
	Version  string `json:"version"`
	PID      int    `json:"pid"`
	Services struct {
		SessionController bool `json:"sessionController"`
		Agents            bool `json:"agents"`
	} `json:"services"`
	// Features beyond the first version: "options" (Options), "selections"
	// (a prompt's model and permission), "from" (a prompt names the agent
	// it is from: PromptFrom), "outbox" (the sessions' sends through Aide:
	// Outbox, OutboxDone), "images" (a prompt's pictures), "attach", "archive" and "discard" (a
	// session's place in the sidebar, and deleting one never used), "native"
	// (it runs Aide's sessions in the Host: ACP). An older plugin has none.
	Features []string `json:"features"`
}

// Has: the bridge has feature f.
func (h Hello) Has(f string) bool { return slices.Contains(h.Features, f) }

// Model is a model as DSH names it (effort "": the model's default).
type Model struct {
	Provider string `json:"provider"`
	Model    string `json:"model"`
	Effort   string `json:"effort,omitempty"`
}

// Selections are what a prompt sets on the session first: unset, as it is.
type Selections struct {
	Model      *Model `json:"model,omitempty"`
	Permission string `json:"permission,omitempty"`
}

// Options are the models and permission presets DSH offers a session, and
// its own now.
type Options struct {
	Models []struct {
		Provider     string   `json:"provider"`
		ProviderName string   `json:"providerName"`
		Model        string   `json:"model"`
		ModelName    string   `json:"modelName"`
		Efforts      []string `json:"efforts"`
	} `json:"models"`
	Permissions []struct {
		ID          string `json:"id"`
		Name        string `json:"name"`
		Description string `json:"description"`
	} `json:"permissions"`
	Current struct {
		Model      *Model `json:"model"`
		Permission string `json:"permission"`
	} `json:"current"`
}

// Bridge is one connection to the bridge. Not for concurrent use.
type Bridge struct {
	conn   net.Conn
	token  string
	r      *bufio.Reader
	mu     sync.Mutex
	n      int
	broken bool
	Hello  Hello
}

type rendezvous struct {
	Protocol int    `json:"protocol"`
	Endpoint string `json:"endpoint"`
	Token    string `json:"token"`
	Version  string `json:"version"`
}

// DialBridge connects to the bridge of the DSH home and greets it, within
// ctx (give it a deadline: a bridge that does not answer is reported as not
// running). The bridge must have a session controller to be of use.
func DialBridge(ctx context.Context, home string) (*Bridge, error) {
	b, err := os.ReadFile(rendezvousFile(home))
	if errors.Is(err, fs.ErrNotExist) {
		return nil, ErrBridgeNotInstalled
	}
	if err != nil {
		return nil, err
	}
	var rv rendezvous
	if err := json.Unmarshal(b, &rv); err != nil || rv.Endpoint == "" || rv.Token == "" {
		return nil, &IncompatibleError{Reason: "the Aide plugin's bridge.json can't be read; reinstall the plugin"}
	}
	if rv.Protocol != BridgeProtocol {
		return nil, &IncompatibleError{Reason: fmt.Sprintf("the Aide plugin in DSH Desktop speaks protocol %d, this Aide %d: update the plugin", rv.Protocol, BridgeProtocol)}
	}
	conn, err := localipc.Dial(ctx, rv.Endpoint)
	if err != nil {
		return nil, fmt.Errorf("%w (%v)", ErrBridgeNotRunning, err)
	}
	c := &Bridge{conn: conn, token: rv.Token, r: bufio.NewReaderSize(conn, 64<<10)}
	if err := c.call(ctx, "hello", nil, &c.Hello); err != nil {
		conn.Close()
		var be *BridgeError
		if errors.As(err, &be) && be.Code != "timeout" { // silent is not a refusal (工单 #307)
			return nil, &IncompatibleError{Reason: "the Aide plugin refused: " + be.Message}
		}
		return nil, fmt.Errorf("%w (%v)", ErrBridgeNotRunning, err)
	}
	if c.Hello.Protocol != BridgeProtocol {
		conn.Close()
		return nil, &IncompatibleError{Reason: fmt.Sprintf("the Aide plugin speaks protocol %d, this Aide %d: update the plugin", c.Hello.Protocol, BridgeProtocol)}
	}
	if !c.Hello.Services.SessionController {
		conn.Close()
		return nil, &IncompatibleError{Reason: "the Aide plugin runs in a DSH profile without a session controller: install it in DSH Desktop's profile"}
	}
	return c, nil
}

func (c *Bridge) Close() error { return c.conn.Close() }

// State is the DSH Host's own view of the session: live, its Agent runs
// there (DSH Desktop has it open), with status its word for it ("running",
// "idle").
func (c *Bridge) State(ctx context.Context, sessionID string) (live bool, status string, err error) {
	var r struct {
		Live   bool   `json:"live"`
		Status string `json:"status"`
	}
	err = c.call(ctx, "state", map[string]string{"sessionId": sessionID}, &r)
	return r.Live, r.Status, err
}

// Image is a picture that goes with a prompt: a file on this computer,
// which the bridge reads and shows the session's model.
type Image struct {
	Path      string `json:"path"`
	MediaType string `json:"mediaType"`
}

// Prompt queues text, with images, as the next message in the session,
// named by requestID (DSH drops a second one with the same id), after
// setting the model and permission preset sel names. A bridge without
// "selections" is not sent any: ErrBridgeTooOld; nor one without "images"
// a message with some: ErrBridgeNoImages.
func (c *Bridge) Prompt(ctx context.Context, sessionID, requestID, text string, sel Selections, images ...Image) error {
	return c.PromptWithFrom(ctx, sessionID, requestID, text, sel, From{}, "", images...)
}

// From is the agent a prompt is from, as the session's model reads it.
type From struct {
	Address string `json:"address"`
	Name    string `json:"name,omitempty"`
}

// PromptFrom is Prompt of a message from an agent: the session's model
// reads who wrote it, its id, and how to answer, before the text. A bridge
// without "from" gets the text alone.
func (c *Bridge) PromptFrom(ctx context.Context, sessionID, requestID, text string, from From, messageID string) error {
	return c.PromptWithFrom(ctx, sessionID, requestID, text, Selections{}, from, messageID)
}

// PromptWithFrom sends a prompt with optional selections and agent attribution.
func (c *Bridge) PromptWithFrom(ctx context.Context, sessionID, requestID, text string, sel Selections, from From, messageID string, images ...Image) error {
	p := map[string]any{"sessionId": sessionID, "requestId": requestID, "text": text}
	if sel.Model != nil || sel.Permission != "" {
		if !c.Hello.Has("selections") {
			return ErrBridgeTooOld
		}
		if sel.Model != nil {
			p["model"] = sel.Model
		}
		if sel.Permission != "" {
			p["permission"] = sel.Permission
		}
	}
	if len(images) > 0 {
		if !c.Hello.Has("images") {
			return ErrBridgeNoImages
		}
		p["images"] = images
	}
	if from.Address != "" && c.Hello.Has("from") {
		p["from"] = from
		if messageID != "" {
			p["messageId"] = messageID
		}
	}
	return c.call(ctx, "prompt", p, nil)
}

// Send is one send a session asked for through Aide (its model called
// aide_message_send).
type Send struct {
	ID        string `json:"id"`
	SessionID string `json:"sessionId"`
	Text      string `json:"text"`
	To        string `json:"to,omitempty"`
	ReplyTo   string `json:"replyTo,omitempty"`
}

// Outbox waits up to wait for the sessions' sends (none when it runs
// out); each is handed out once. ErrBridgeTooOld from a bridge without
// "outbox". Give ctx a deadline beyond wait.
func (c *Bridge) Outbox(ctx context.Context, wait time.Duration) ([]Send, error) {
	if !c.Hello.Has("outbox") {
		return nil, ErrBridgeTooOld
	}
	var r struct {
		Sends []Send `json:"sends"`
	}
	err := c.call(ctx, "outbox", map[string]any{"waitMs": wait.Milliseconds()}, &r)
	return r.Sends, err
}

// OutboxDone answers send id: sent as messageID to to, or refused (code,
// why). found is false when the session no longer waits for it.
func (c *Bridge) OutboxDone(ctx context.Context, id string, messageID, to string, refused *BridgeError) (found bool, err error) {
	p := map[string]any{"id": id, "ok": refused == nil}
	if refused == nil {
		p["messageId"], p["to"] = messageID, to
	} else {
		p["error"] = map[string]string{"code": refused.Code, "message": refused.Message}
	}
	var r struct {
		Found bool `json:"found"`
	}
	err = c.call(ctx, "outboxDone", p, &r)
	return r.Found, err
}

// Options are the models and permission presets the session may be set
// to; ErrBridgeTooOld from a bridge without "options".
func (c *Bridge) Options(ctx context.Context, sessionID string) (*Options, error) {
	if !c.Hello.Has("options") {
		return nil, ErrBridgeTooOld
	}
	var o Options
	if err := c.call(ctx, "options", map[string]string{"sessionId": sessionID}, &o); err != nil {
		return nil, err
	}
	return &o, nil
}

// Attached is where Attach put a session in DSH Desktop's sidebar.
type Attached struct {
	WorkspaceID string `json:"workspaceId"`
	Path        string `json:"path"`
	Title       string `json:"title"`
	// Created: DSH made the workspace for it; Added: the session was new to it.
	Created bool `json:"created"`
	Added   bool `json:"added"`
}

// Attach puts a session a DSH process of Aide's own wrote (`dsh --profile
// acp`, so DSH Desktop knows nothing of it) in DSH Desktop's sidebar, in the workspace of
// the folder it works in, made with title when there is none (工单 #279).
// The bridge's refusals: "not-found" (DSH has not written it yet), "gone"
// (its folder is), "unavailable" (no workspaces in that profile).
// ErrBridgeTooOld from a bridge without "attach".
func (c *Bridge) Attach(ctx context.Context, sessionID, title string) (*Attached, error) {
	if !c.Hello.Has("attach") {
		return nil, ErrBridgeTooOld
	}
	var a Attached
	if err := c.call(ctx, "attach", map[string]string{"sessionId": sessionID, "title": title}, &a); err != nil {
		return nil, err
	}
	return &a, nil
}

// ACP hands the connection over to ACP (docs/dsh-takeover.md §2.4): from
// here the DSH Host at its other end is the agent, for one session of
// Aide's, and nothing else is asked over it. Closing it lets go of the
// session, which stays the Host's. ErrBridgeNoNative from a bridge without
// "native".
func (c *Bridge) ACP(ctx context.Context) (io.ReadWriteCloser, error) {
	if !c.Hello.Has("native") {
		return nil, ErrBridgeNoNative
	}
	if err := c.call(ctx, "acp", nil, nil); err != nil {
		return nil, err
	}
	c.broken = true // for calls
	return struct {
		io.Reader
		io.WriteCloser
	}{c.r, c.conn}, nil
}

// Archive archives a session in DSH Desktop's sidebar, or brings it back
// (archived false), through DSH's own workspace registry: DSH writes its own
// workspace file, as when the owner archives there. Already so is no error.
// The bridge's refusals: "not-found" (DSH knows no such session), "busy"
// (the session is at work in DSH Desktop: archiving does not stop it),
// "unavailable" (no workspaces in that profile). ErrBridgeTooOld from a
// bridge without "archive".
func (c *Bridge) Archive(ctx context.Context, sessionID string, archived bool) error {
	if !c.Hello.Has("archive") {
		return ErrBridgeTooOld
	}
	return c.call(ctx, "archive", map[string]any{"sessionId": sessionID, "archived": archived}, nil)
}

// SessionID is the id a DSH session Aide makes in the Host goes by, for the
// UUID uuid: as DSH's own go.
func SessionID(uuid string) string { return "session-" + uuid }

// Discard deletes a session that never got a message (工单 #317), and its
// place in DSH Desktop's sidebar. The bridge's refusals: "used" (it got one,
// or holds more than a session is made with), "busy" (DSH has it open, which
// it stays until DSH restarts), "not-found", "unavailable". ErrBridgeTooOld
// from a bridge without "discard".
func (c *Bridge) Discard(ctx context.Context, sessionID string) error {
	if !c.Hello.Has("discard") {
		return ErrBridgeTooOld
	}
	return c.call(ctx, "discard", map[string]string{"sessionId": sessionID}, nil)
}

// Cancel stops the session's current turn; false when no Agent runs it in
// the Host.
func (c *Bridge) Cancel(ctx context.Context, sessionID string) (bool, error) {
	var r struct {
		Cancelled bool `json:"cancelled"`
	}
	err := c.call(ctx, "cancel", map[string]string{"sessionId": sessionID}, &r)
	return r.Cancelled, err
}

func (c *Bridge) call(ctx context.Context, method string, params, result any) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.broken {
		return errors.New("the Aide plugin connection closed after an earlier error")
	}
	c.n++
	req, err := json.Marshal(map[string]any{"id": c.n, "token": c.token, "method": method, "params": params})
	if err != nil {
		return err
	}
	if d, ok := ctx.Deadline(); ok {
		c.conn.SetDeadline(d)
	} else {
		c.conn.SetDeadline(time.Time{})
	}
	var dlMu sync.Mutex
	callDone := false
	stop := context.AfterFunc(ctx, func() {
		dlMu.Lock()
		if !callDone {
			c.conn.SetDeadline(time.Now())
		}
		dlMu.Unlock()
	})
	defer func() {
		dlMu.Lock()
		callDone = true
		dlMu.Unlock()
		stop()
		if !c.broken {
			c.conn.SetDeadline(time.Time{})
		}
	}()
	failConn := func(err error) error {
		c.broken = true
		_ = c.conn.Close()
		return c.ctxErr(ctx, err)
	}
	if _, err := c.conn.Write(append(req, '\n')); err != nil {
		return failConn(err)
	}
	for {
		line, err := c.r.ReadBytes('\n')
		if err != nil {
			return failConn(err)
		}
		var res struct {
			ID     int             `json:"id"`
			Result json.RawMessage `json:"result"`
			Error  *struct {
				Code    string `json:"code"`
				Message string `json:"message"`
			} `json:"error"`
		}
		if err := json.Unmarshal(line, &res); err != nil {
			return fmt.Errorf("the Aide plugin answered something unreadable: %w", err)
		}
		if res.ID != c.n {
			continue // an answer to a call given up on earlier
		}
		if res.Error != nil {
			return &BridgeError{Code: res.Error.Code, Message: res.Error.Message}
		}
		if result == nil {
			return nil
		}
		return json.Unmarshal(res.Result, result)
	}
}

// ctxErr is err, or a timeout BridgeError when ctx ran out meanwhile.
func (c *Bridge) ctxErr(ctx context.Context, err error) error {
	if ctx.Err() != nil {
		return &BridgeError{Code: "timeout", Message: "the Aide plugin in DSH Desktop did not answer in time"}
	}
	var ne net.Error
	if errors.As(err, &ne) && ne.Timeout() {
		return &BridgeError{Code: "timeout", Message: "the Aide plugin in DSH Desktop did not answer in time"}
	}
	return err
}

// Held reports whether a DSH process holds the session's write lock (it
// has the session open), as List does, without taking it; known is false
// where this system can't tell. ErrNotFound when the home has no such
// session.
func Held(home, id string) (held, known bool, err error) {
	dir, err := sessionDir(home, id)
	if err != nil {
		return false, false, err
	}
	held, known = lockProbe()(dir)
	return held, known, nil
}

// sessionDir is the folder of the session id in the home.
func sessionDir(home, id string) (string, error) {
	if id == "" || strings.ContainsAny(id, `/\`) {
		return "", ErrNotFound
	}
	projects, err := os.ReadDir(filepath.Join(home, "sessions"))
	if errors.Is(err, fs.ErrNotExist) {
		return "", ErrNotFound
	}
	if err != nil {
		return "", err
	}
	for _, p := range projects {
		dir := filepath.Join(home, "sessions", p.Name(), encodeSegment(id))
		if path, err := logFile(dir); err == nil && path != "" {
			return dir, nil
		}
	}
	return "", ErrNotFound
}
