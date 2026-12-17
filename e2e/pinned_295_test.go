package e2e

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/local/v1/localv1connect"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// 工单 #295 条目 1, end to end with real binaries: the desktop app pins a
// session; its machine keeps it, so the phone (the Android app's own core,
// logged in to the same account) reads it pinned too, on its list and its
// watch, and its finished turn is still a new result (pinning is not
// seeing). The phone unpins another; the desktop's watch has it at once.
// aided restarts (its machine with it): the pin is still there, on the
// desktop's watch again and on the phone's list. What the phone read is
// recorded for the app's PinnedSessionsTest (AIDE_ANDROID_PINNED_RECORD
// names the file; apps/android/app/src/test/resources/pinned295-recorded.json
// holds one), which draws it on the app's list.
func TestPinnedSession295(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	phone, _ := newPhone(t, w)

	ids := map[string]string{}
	for _, title := range []string{"盯住的发布", "顺手的小改"} {
		s, r := w.startSession(time.Minute, "--title", title, "--prompt", "say 好了", "--wait")
		if s.SessionID == "" {
			t.Fatalf("start %s: %+v", title, r)
		}
		ids[title] = s.SessionID
	}
	pinned, other := ids["盯住的发布"], ids["顺手的小改"]
	scr := &heldScreen{sessions: map[string]*sessionv1.Session{}}
	scr.follow(ctx, t, w.app.client)
	onScreen := func(id string, want bool) bool {
		scr.mu.Lock()
		defer scr.mu.Unlock()
		s := scr.sessions[id]
		return s != nil && s.Pinned == want
	}
	listedOn := func(c localv1connect.LocalServiceClient, id string, want bool) *sessionv1.Session {
		t.Helper()
		var got *sessionv1.Session
		eventually(t, time.Minute, fmt.Sprintf("the session read pinned=%v", want), func() bool {
			res, err := c.ListSessions(ctx, &localv1.ListSessionsRequest{})
			if err != nil {
				return false
			}
			i := slices.IndexFunc(res.Sessions, func(s *sessionv1.Session) bool { return s.SessionId == id })
			if i < 0 || res.Sessions[i].Pinned != want {
				return false
			}
			got = res.Sessions[i]
			return true
		})
		return got
	}

	// The desktop pins both.
	for _, id := range []string{pinned, other} {
		r, err := w.app.client.SetSessionPinned(ctx, &sessionv1.SetSessionPinnedRequest{SessionId: id, Pinned: true})
		if err != nil || !r.Session.GetPinned() {
			t.Fatalf("pin: %v %v", r, err)
		}
	}
	eventually(t, 10*time.Second, "both pinned on the desktop's watch", func() bool { return onScreen(pinned, true) && onScreen(other, true) })
	onPhone := listedOn(phone, pinned, true)
	if onPhone.Seen.GetTurns() != 0 {
		t.Fatalf("pinning saw its turn: %v", onPhone.Seen)
	}

	// The phone unpins one: the desktop's watch has it.
	if _, err := phone.SetSessionPinned(ctx, &sessionv1.SetSessionPinnedRequest{SessionId: other, Pinned: false}); err != nil {
		t.Fatal(err)
	}
	eventually(t, 10*time.Second, "unpinned from the phone, on the desktop's watch", func() bool { return onScreen(other, false) })
	unpinned := listedOn(phone, other, false)

	// aided restarts: the pin is kept.
	w.restartOwner(false)
	scr.follow(ctx, t, w.app.client)
	eventually(t, 30*time.Second, "still pinned on the desktop's watch after the restart", func() bool { return onScreen(pinned, true) && onScreen(other, false) })
	after := listedOn(phone, pinned, true)
	if res, err := w.app.client.ListSessions(ctx, &localv1.ListSessionsRequest{}); err != nil {
		t.Fatal(err)
	} else if i := slices.IndexFunc(res.Sessions, func(s *sessionv1.Session) bool { return s.SessionId == pinned }); i < 0 || !res.Sessions[i].Pinned {
		t.Fatal("not pinned on the desktop's list after the restart")
	}

	if out := os.Getenv("AIDE_ANDROID_PINNED_RECORD"); out != "" {
		doc := map[string]json.RawMessage{"pinned": appJSON(t, after), "unpinned": appJSON(t, unpinned)}
		b, _ := json.MarshalIndent(doc, "", " ")
		if err := os.WriteFile(filepath.Clean(out), append(b, '\n'), 0o644); err != nil {
			t.Fatal(err)
		}
	}
}
