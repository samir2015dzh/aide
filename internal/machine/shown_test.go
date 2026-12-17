package machine

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"connectrpc.com/connect"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

func TestShownPictures(t *testing.T) {
	got := shownPictures("see ![a](/tmp/a.png) and ![b](<shots/b c.png> \"title\") ![](https://example.com/x.png)\n" +
		"![d](data:image/png;base64,AAAA) ![e](file:///tmp/e.png) ![a again](/tmp/a.png) ![w](C:\\shots\\w.png) [link](/tmp/l.png)")
	want := []string{"/tmp/a.png", "shots/b c.png", "file:///tmp/e.png", `C:\shots\w.png`}
	if !slices.Equal(got, want) {
		t.Fatalf("shown: %q", got)
	}
	if p := pictureFile("shots/b.png", "/work"); p != filepath.Join("/work", "shots", "b.png") {
		t.Fatalf("relative: %s", p)
	}
	if p := pictureFile("file:///tmp/e%20f.png", "/work"); p != filepath.Clean("/tmp/e f.png") {
		t.Fatalf("file URL: %s", p)
	}
	if p := pictureFile("shots/b.png", ""); p != "" {
		t.Fatalf("relative without a directory: %s", p)
	}
}

func shaOf(b []byte) string {
	s := sha256.Sum256(b)
	return hex.EncodeToString(s[:])
}

// 工单 #156/#158: a session gives back what a user message attached and the
// pictures its replies showed (kept when the turn ends), by SHA-256, and
// nothing else.
func TestReadAttachment(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	ctx := context.Background()
	pic := pngBytes(t)
	sess, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "images",
		Attachments: []*sessionv1.Attachment{{Name: "shot.png", Data: pic}, {Name: "notes.txt", Data: []byte("notes")}}})
	if err != nil {
		t.Fatal(err)
	}
	id := sess.SessionId
	h.wait(id, idle)
	read := func(p *Principal, sha, path string) (*sessionv1.ReadAttachmentResponse, error) {
		return h.s.ReadAttachment(p, &sessionv1.ReadAttachmentRequest{SessionId: id, Sha256: sha, Path: path})
	}
	notFound := func(res *sessionv1.ReadAttachmentResponse, err error) {
		t.Helper()
		if connect.CodeOf(err) != connect.CodeNotFound {
			t.Fatalf("want not found, got %v %v", res.GetName(), err)
		}
	}

	// What a user message attached, any file.
	if res, err := read(h.p, shaOf(pic), ""); err != nil || !bytes.Equal(res.Data, pic) || res.Name != "shot.png" || res.MediaType != "image/png" {
		t.Fatalf("attached picture: %v %v", res.GetName(), err)
	}
	if res, err := read(h.p, shaOf([]byte("notes")), ""); err != nil || string(res.Data) != "notes" {
		t.Fatalf("attached notes: %v", err)
	}
	notFound(read(h.p, shaOf([]byte("never sent")), ""))
	if _, err := read(h.p, "../../etc/passwd", ""); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("bad sha: %v", err)
	}

	// The pictures a reply shows are kept when the turn ends: only inside the
	// session's workspace, the same file once, never a web address, never a file
	// that is not a picture.
	dir := h.s.ws.Path(id)
	shot := filepath.Join(dir, "screen.png")
	secret := filepath.Join(dir, "secret.txt")
	other := filepath.Join(dir, "other.png")
	outsideDir := t.TempDir()
	outside := filepath.Join(outsideDir, "host-secret.png")
	escapeLink := filepath.Join(dir, "escape.png")
	os.WriteFile(shot, pic, 0o600)
	os.WriteFile(secret, []byte("the secret is 42"), 0o600)
	os.WriteFile(other, pic, 0o600)
	os.WriteFile(outside, pic, 0o600)
	_ = os.Symlink(outside, escapeLink)
	h.send(id, "say look ![screen]("+shot+") again ![same]("+shot+") ![s]("+secret+") ![out]("+outside+") ![esc]("+escapeLink+") ![w](https://example.com/x.png) ![later]("+filepath.Join(dir, "later.png")+")")
	h.wait(id, idle)
	tc := h.lastTurn(id)
	if len(tc.Shown) != 1 || tc.Shown[0].Path != shot || tc.Shown[0].Sha256 != shaOf(pic) || tc.Shown[0].Name != "screen.png" || !tc.Shown[0].Image {
		t.Fatalf("shown: %v", tc.Shown)
	}
	// Kept as the turn left it: changed or gone on disk, it is still there.
	os.WriteFile(shot, []byte("\x89PNG\r\n\x1a\nchanged"), 0o600)
	if res, err := read(h.p, tc.Shown[0].Sha256, ""); err != nil || !bytes.Equal(res.Data, pic) {
		t.Fatalf("kept picture: %v", err)
	}
	if res, err := read(h.p, "", shot); err != nil || !bytes.Equal(res.Data, pic) {
		t.Fatalf("kept picture by its path: %v", err)
	}
	if res, err := read(h.p, "", strings.ReplaceAll(shot, "/", "%2F")); err != nil || !bytes.Equal(res.Data, pic) {
		t.Fatalf("kept picture by its path as a renderer encodes it: %v", err)
	}

	// A picture a reply showed that no turn kept (here: made after the turn
	// ended): the owner only, as it is now.
	later := filepath.Join(dir, "later.png")
	os.WriteFile(later, pic, 0o600)
	notFound(read(h.p, "", later))
	owner := &Principal{Kind: PrincipalOwner}
	if res, err := read(owner, "", later); err != nil || !bytes.Equal(res.Data, pic) || res.Sha256 != shaOf(pic) {
		t.Fatalf("shown, not kept: %v", err)
	}
	// Never a file outside the workspace, a symlink escape, a file no reply showed, nor one that is not a picture.
	notFound(read(owner, "", outside))
	notFound(read(owner, "", escapeLink))
	notFound(read(owner, "", other))
	notFound(read(owner, "", secret))

	// Another session's files are not this one's.
	sess2, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "say hi"})
	if err != nil {
		t.Fatal(err)
	}
	h.wait(sess2.SessionId, idle)
	if _, err := h.s.ReadAttachment(h.p, &sessionv1.ReadAttachmentRequest{SessionId: sess2.SessionId, Sha256: shaOf(pic)}); connect.CodeOf(err) != connect.CodeNotFound {
		t.Fatalf("another session's file: %v", err)
	}
}

func TestLinkedPages(t *testing.T) {
	got := linkedPages("交付：[报告](out/report.html)、[页](<docs/a b.htm#top>) [网](https://example.com/x.html) ![图](shot.html) " +
		"[本地](file:///work/demo/c.html) [盘](file:///C:/work/d.html) [源](src/main.go) [说明](README.md)")
	want := []string{"out/report.html", "docs/a b.htm", "/work/demo/c.html", "C:/work/d.html"}
	if !slices.Equal(got, want) {
		t.Fatalf("linked: %q", got)
	}
}

// 工单 #295: a web page a reply handed over as a link is read back by its
// path, as it is now, for the owner's preview: never one no reply linked,
// one outside the session's roots, one too large, nor anything but a page.
func TestReadLinkedPage(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	owner := &Principal{Kind: PrincipalOwner}
	id := h.start("say hi")
	h.wait(id, idle)
	dir := h.s.ws.Path(id)
	os.MkdirAll(filepath.Join(dir, "out"), 0o755)
	page := filepath.Join(dir, "out", "report.html")
	os.WriteFile(page, []byte("<h1>周报</h1>"), 0o600)
	os.WriteFile(filepath.Join(dir, "out", "unlinked.html"), []byte("<p>x</p>"), 0o600)
	os.WriteFile(filepath.Join(dir, "notes.txt"), []byte("secret"), 0o600)
	os.WriteFile(filepath.Join(dir, "big.html"), bytes.Repeat([]byte("a"), maxShownPicture+1), 0o600)
	outside := filepath.Join(t.TempDir(), "host.html")
	os.WriteFile(outside, []byte("<p>host</p>"), 0o600)
	os.Symlink(outside, filepath.Join(dir, "escape.html"))
	h.send(id, "say 好了：[周报](out/report.html)、[笔记](notes.txt)、[大](big.html)、[外]("+outside+")、[逃](escape.html)")
	h.wait(id, idle)
	read := func(p *Principal, path string) (*sessionv1.ReadAttachmentResponse, error) {
		return h.s.ReadAttachment(p, &sessionv1.ReadAttachmentRequest{SessionId: id, Path: path})
	}
	res, err := read(owner, "out/report.html")
	if err != nil || string(res.Data) != "<h1>周报</h1>" || res.MediaType != "text/html" || res.Name != "report.html" {
		t.Fatalf("linked page: %v %v", res.GetMediaType(), err)
	}
	// As it is now: changed on disk, the preview shows the change.
	os.WriteFile(page, []byte("<h1>周报 v2</h1>"), 0o600)
	if res, err := read(owner, "out/report.html"); err != nil || string(res.Data) != "<h1>周报 v2</h1>" {
		t.Fatalf("changed page: %v", err)
	}
	for _, p := range []string{"out/unlinked.html", "notes.txt", "big.html", outside, "escape.html"} {
		if _, err := read(owner, p); connect.CodeOf(err) != connect.CodeNotFound {
			t.Fatalf("%s: %v", p, err)
		}
	}
	// The owner only.
	if _, err := read(h.p, "out/report.html"); connect.CodeOf(err) != connect.CodeNotFound {
		t.Fatalf("an agent reads a page: %v", err)
	}
}
