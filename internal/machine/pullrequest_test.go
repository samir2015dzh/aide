package machine

import (
	"context"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	"connectrpc.com/connect"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// fakeGh is a gh command line in a folder of its own, answering from the
// files beside it, and writing each command it was given to its log.
// Canned answers only: it never reaches the network.
type fakeGh struct {
	t   *testing.T
	dir string
}

func newFakeGh(t *testing.T) *fakeGh {
	t.Helper()
	if runtime.GOOS == "windows" {
		t.Skip("the fake gh is a shell script")
	}
	dir := t.TempDir()
	script := `#!/bin/sh
d=$(dirname "$0")
echo "$*" >> "$d/log"
case "$1 $2" in
"auth status") [ -f "$d/signed-out" ] && { echo "You are not logged into any GitHub hosts. To log in, run: gh auth login" >&2; exit 1; }; echo "Logged in to github.com account octo (keyring)"; echo "Token: gho_****"; exit 0;;
"pr view") [ -f "$d/view.json" ] || { echo "no pull requests found for branch \"$3\"" >&2; exit 1; }; cat "$d/view.json";;
"api -X") case "$4" in *comments*) cat "$d/lines.json";; *reviews*) cat "$d/reviews.json";; esac;;
*) echo "unexpected: $*" >&2; exit 2;;
esac
`
	if err := os.WriteFile(filepath.Join(dir, "gh"), []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	return &fakeGh{t: t, dir: dir}
}

func (f *fakeGh) put(name, content string) {
	f.t.Helper()
	if err := os.WriteFile(filepath.Join(f.dir, name), []byte(content), 0o644); err != nil {
		f.t.Fatal(err)
	}
}

func (f *fakeGh) log() string {
	b, _ := os.ReadFile(filepath.Join(f.dir, "log"))
	return string(b)
}

func (f *fakeGh) read(t *testing.T) *sessionv1.SessionPullRequest {
	t.Helper()
	res, err := readPullRequest(context.Background(), t.TempDir(), f.dir, []string{"PATH=" + f.dir + ":/usr/bin:/bin"}, githubRepo{Owner: "acme", Name: "widget"}, "aide/s1")
	if err != nil {
		t.Fatal(err)
	}
	return res
}

const prView = `{"number":42,"url":"https://github.com/acme/widget/pull/42","title":"Fix the login page","state":"OPEN","isDraft":true,
"reviewDecision":"CHANGES_REQUESTED","headRefOid":"abc123",
"statusCheckRollup":[
 {"__typename":"CheckRun","name":"unit-tests","workflowName":"CI","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":"https://github.com/acme/widget/actions/runs/1/job/2"},
 {"__typename":"CheckRun","name":"lint","workflowName":"CI","status":"COMPLETED","conclusion":"SUCCESS","detailsUrl":"https://github.com/acme/widget/actions/runs/1/job/3"},
 {"__typename":"CheckRun","name":"e2e","status":"IN_PROGRESS","conclusion":null,"detailsUrl":null},
 {"__typename":"CheckRun","name":"old","status":"COMPLETED","conclusion":"STARTUP_FAILURE"},
 {"__typename":"StatusContext","context":"ci/legacy","state":"ERROR","targetUrl":"https://ci.example/1"},
 {"__typename":"StatusContext","context":"deploy/preview","state":"PENDING","targetUrl":""},
 {"__typename":"CheckRun","name":"","status":"COMPLETED"},
 {"__typename":"SomethingNew","weird":[1,2]}
],
"comments":[{"id":"IC_1","author":{"login":"bob"},"body":"Looks close.","url":"https://github.com/acme/widget/pull/42#issuecomment-1","createdAt":"2026-11-02T10:00:00Z"}]}`

func TestReadPullRequest(t *testing.T) {
	f := newFakeGh(t)
	f.put("view.json", prView)
	long := strings.Repeat("é", 3000) // 6000 bytes
	f.put("lines.json", `[
 {"id":7,"user":{"login":"alice"},"body":"Check err here.","path":"login.go","line":12,"html_url":"https://github.com/acme/widget/pull/42#discussion_r7","created_at":"2026-11-01T09:00:00Z"},
 {"id":8,"user":{"login":"bob"},"body":"`+long+`","path":"login.go","line":null,"original_line":3,"html_url":"https://github.com/acme/widget/pull/42#discussion_r8","created_at":"2026-11-03T09:00:00Z","in_reply_to_id":7}
]`)
	f.put("reviews.json", `[
 {"id":90,"user":{"login":"alice"},"body":"Please handle the error.","state":"CHANGES_REQUESTED","html_url":"https://github.com/acme/widget/pull/42#pullrequestreview-90","submitted_at":"2026-11-01T09:01:00Z"},
 {"id":91,"user":{"login":"carol"},"body":"","state":"APPROVED","html_url":"x","submitted_at":"2026-11-01T09:02:00Z"}
]`)
	res := f.read(t)
	if res.Gh != sessionv1.GhStatus_GH_STATUS_OK || res.None || res.Number != 42 || res.Title != "Fix the login page" || !res.Draft ||
		res.State != sessionv1.PullRequestState_PULL_REQUEST_STATE_OPEN || res.ReviewDecision != "CHANGES_REQUESTED" || res.HeadSha != "abc123" || res.Repo != "acme/widget" {
		t.Fatalf("pull request: %v", res)
	}
	type ck struct{ name, status, conclusion, url string }
	want := []ck{
		{"unit-tests", "completed", "failure", "https://github.com/acme/widget/actions/runs/1/job/2"},
		{"lint", "completed", "success", "https://github.com/acme/widget/actions/runs/1/job/3"},
		{"e2e", "in_progress", "", ""},
		{"old", "completed", "failure", ""},
		{"ci/legacy", "completed", "failure", "https://ci.example/1"},
		{"deploy/preview", "queued", "", ""},
	}
	if len(res.Checks) != len(want) {
		t.Fatalf("checks: %v", res.Checks)
	}
	for i, w := range want {
		c := res.Checks[i]
		if (ck{c.Name, c.Status, c.Conclusion, c.Url}) != w {
			t.Errorf("check %d: %v, want %v", i, c, w)
		}
	}
	if res.Checks[0].Workflow != "CI" {
		t.Errorf("workflow: %v", res.Checks[0])
	}
	// Oldest first; a review without a body left out; a long body cut on a character.
	var ids []string
	for _, c := range res.Comments {
		ids = append(ids, c.Id)
	}
	if strings.Join(ids, " ") != "l7 r90 cIC_1 l8" {
		t.Fatalf("comments: %v", ids)
	}
	l7, r90, c1, l8 := res.Comments[0], res.Comments[1], res.Comments[2], res.Comments[3]
	if l7.Kind != sessionv1.PullRequestCommentKind_PULL_REQUEST_COMMENT_KIND_LINE || l7.Path != "login.go" || l7.Line != 12 || l7.Author != "alice" ||
		l7.Url != "https://github.com/acme/widget/pull/42#discussion_r7" || l7.CreatedAt.AsTime().Format("2006-01-02") != "2026-11-01" {
		t.Errorf("line comment: %v", l7)
	}
	if r90.Kind != sessionv1.PullRequestCommentKind_PULL_REQUEST_COMMENT_KIND_REVIEW || r90.ReviewState != "CHANGES_REQUESTED" || r90.Body != "Please handle the error." {
		t.Errorf("review: %v", r90)
	}
	if c1.Kind != sessionv1.PullRequestCommentKind_PULL_REQUEST_COMMENT_KIND_CONVERSATION || c1.Author != "bob" || c1.Url == "" {
		t.Errorf("conversation comment: %v", c1)
	}
	if l8.Line != 0 || l8.InReplyTo != "l7" || !l8.Truncated || len(l8.Body) > prBodyMax || !strings.HasPrefix(long, l8.Body) || len(l8.Body)%2 != 0 {
		t.Errorf("outdated, long reply: line %d reply %q truncated %v len %d", l8.Line, l8.InReplyTo, l8.Truncated, len(l8.Body))
	}
	// gh was asked to read only.
	if got := f.log(); got != "auth status --hostname github.com\n"+
		"pr view aide/s1 --repo acme/widget --json number,url,title,state,isDraft,reviewDecision,headRefOid,statusCheckRollup,comments\n"+
		"api -X GET repos/acme/widget/pulls/42/comments?per_page=100\n"+
		"api -X GET repos/acme/widget/pulls/42/reviews?per_page=100\n" {
		t.Fatalf("gh was asked:\n%s", got)
	}
}

// gh missing, signed out, or with no pull request of the branch: said, not
// an error.
func TestReadPullRequestWithoutOne(t *testing.T) {
	f := newFakeGh(t)
	if res := f.read(t); res.Gh != sessionv1.GhStatus_GH_STATUS_OK || !res.None || res.Number != 0 {
		t.Fatalf("no pull request: %v", res)
	}
	f.put("signed-out", "")
	if res := f.read(t); res.Gh != sessionv1.GhStatus_GH_STATUS_SIGNED_OUT {
		t.Fatalf("signed out: %v", res)
	}
	res, err := readPullRequest(context.Background(), t.TempDir(), t.TempDir(), nil, githubRepo{Owner: "acme", Name: "widget"}, "aide/s1")
	if err != nil || res.Gh != sessionv1.GhStatus_GH_STATUS_MISSING {
		t.Fatalf("missing: %v %v", res, err)
	}
	// What gh prints that is not a pull request is an error, not a guess.
	os.Remove(filepath.Join(f.dir, "signed-out"))
	f.put("view.json", `{"number":"forty-two"}`)
	if _, err := readPullRequest(context.Background(), t.TempDir(), f.dir, nil, githubRepo{Owner: "acme", Name: "widget"}, "aide/s1"); connect.CodeOf(err) != connect.CodeInternal {
		t.Fatalf("garbled: %v", err)
	}
}

// Only the owner reads a session's pull request; a session in a project not
// on GitHub has none; an answer is kept for 30 s unless asked fresh.
func TestSessionPullRequest(t *testing.T) {
	f := newFakeGh(t)
	old := ghEnv
	ghEnv = func() (string, []string) { return f.dir, []string{"PATH=" + f.dir + ":/usr/bin:/bin"} }
	t.Cleanup(func() { ghEnv = old })
	h := newHarness(t, Limits{})
	ctx := context.Background()
	id := h.start("write x.txt x\nsay done")
	h.wait(id, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	owner := &Principal{Kind: PrincipalOwner}
	req := &sessionv1.GetSessionPullRequestRequest{SessionId: id}
	if _, err := h.s.PullRequest(ctx, h.p, req); connect.CodeOf(err) != connect.CodePermissionDenied {
		t.Fatalf("the client that started it: %v", err)
	}
	if _, err := h.s.PullRequest(ctx, owner, req); connect.CodeOf(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "no remote origin") {
		t.Fatalf("without a remote: %v", err)
	}
	proj, _ := h.n.st.Project("demo")
	gitOut(t, proj.Path, "remote", "add", "origin", "https://gitlab.com/acme/widget.git")
	if _, err := h.s.PullRequest(ctx, owner, req); connect.CodeOf(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "not on GitHub") {
		t.Fatalf("not on GitHub: %v", err)
	}
	gitOut(t, proj.Path, "remote", "set-url", "origin", "git@github.com:acme/widget.git")
	f.put("view.json", prView)
	f.put("lines.json", "[]")
	f.put("reviews.json", "[]")
	res, err := h.s.PullRequest(ctx, owner, req)
	if err != nil || res.Number != 42 || res.Branch != "aide/"+id || len(res.Checks) != 6 {
		t.Fatalf("read: %v %v", res, err)
	}
	asked := strings.Count(f.log(), "pr view")
	if _, err := h.s.PullRequest(ctx, owner, req); err != nil || strings.Count(f.log(), "pr view") != asked {
		t.Fatalf("not kept: %v\n%s", err, f.log())
	}
	if _, err := h.s.PullRequest(ctx, owner, &sessionv1.GetSessionPullRequestRequest{SessionId: id, Fresh: true}); err != nil || strings.Count(f.log(), "pr view") != asked+1 {
		t.Fatalf("fresh not asked again: %v\n%s", err, f.log())
	}
}
