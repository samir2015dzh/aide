package e2e

import (
	"context"
	"os"
	"path/filepath"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// The prpanel spec's world (工单 #190, docs/pull-requests.md): a gh command
// line of the test's own, first on the PATH aided gives its agents, signed
// in and answering from canned JSON (never the network): the branch named
// in its pr-branch file has pull request #7 with a failed check and a
// review comment; any other branch has none. Each command it is given is
// written to its log.

const fakePRView = `{"number":7,"url":"https://github.com/acme/widget/pull/7","title":"Fix the login page","state":"OPEN","isDraft":false,
"reviewDecision":"CHANGES_REQUESTED","headRefOid":"0123abc",
"statusCheckRollup":[
 {"__typename":"CheckRun","name":"lint","workflowName":"CI","status":"COMPLETED","conclusion":"SUCCESS","detailsUrl":"https://github.com/acme/widget/actions/runs/101/job/201"},
 {"__typename":"CheckRun","name":"unit-tests","workflowName":"CI","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":"https://github.com/acme/widget/actions/runs/101/job/202"}
],"comments":[]}`

const fakePRLines = `[{"id":501,"user":{"login":"alice"},"body":"This returns before closing the file.","path":"login.go","line":12,
"html_url":"https://github.com/acme/widget/pull/7#discussion_r501","created_at":"2026-11-01T09:00:00Z"}]`

// fakeGhEnv writes the fake gh and returns its folder and the daemon's
// environment for it: its folder first on the PATH, and a login shell that
// keeps that PATH as it is (a real one may put the computer's own gh first).
func fakeGhEnv(t *testing.T) (string, []string) {
	dir := t.TempDir()
	for name, content := range map[string]string{"view.json": fakePRView, "lines.json": fakePRLines, "pr-branch": "none"} {
		os.WriteFile(filepath.Join(dir, name), []byte(content), 0o644)
	}
	os.WriteFile(filepath.Join(dir, "gh"), []byte(`#!/bin/sh
d=`+dir+`
echo "$*" >> "$d/log"
case "$1 $2" in
"auth status") exit 0;;
"pr view") if [ "$3" = "$(cat "$d/pr-branch")" ]; then cat "$d/view.json"; else echo "no pull requests found for branch \"$3\"" >&2; exit 1; fi;;
"api -X") case "$4" in *comments*) cat "$d/lines.json";; *) echo '[]';; esac;;
*) echo "the fake gh does not do: $*" >&2; exit 2;;
esac
`), 0o755)
	shell := filepath.Join(t.TempDir(), "sh")
	os.WriteFile(shell, []byte("#!/bin/sh\n# As a login shell: run the command with the PATH given.\nexec /bin/sh -c \"$2\"\n"), 0o755)
	return dir, []string{"PATH=" + dir + string(os.PathListSeparator) + os.Getenv("PATH"), "SHELL=" + shell}
}

// prSessions starts two sessions of the owner's in acme/widget on its
// GitHub: 修登录页, whose branch has the pull request, and 开个 PR, whose
// branch has none yet.
func prSessions(t *testing.T, f desktopFixture, gh string) {
	w := f.owner
	ctx := context.Background()
	bare := filepath.Join(f.GitHub, "acme", "widget.git")
	gitOut(t, w.repo, "init", "-q", "--bare", "-b", "main", bare)
	gitOut(t, w.repo, "push", "-q", bare, "HEAD:refs/heads/main")
	st, err := w.app.client.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	for _, title := range []string{"修登录页", "开个 PR"} {
		res, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{MachineId: st.LocalMachineId,
			Session: &sessionv1.StartSessionRequest{Repo: "acme/widget", Agent: "gemini", Title: title, Prompt: "write login.go package login\nsay 好了"}})
		if err != nil || res.GetSession().GetCreatedBy() != "owner" {
			t.Fatalf("%s: %v %v", title, res, err)
		}
		id := res.GetSession().GetSessionId()
		eventually(t, 2*time.Minute, title+" idle", func() bool {
			l, err := w.app.client.ListSessions(ctx, &localv1.ListSessionsRequest{MachineId: st.LocalMachineId})
			if err != nil {
				return false
			}
			for _, s := range l.Sessions {
				if s.SessionId == id {
					return s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.Branch != ""
				}
			}
			return false
		})
		f.Sessions[title] = id
		ownerOpened(t, w, id)
	}
	os.WriteFile(filepath.Join(gh, "pr-branch"), []byte("aide/"+f.Sessions["修登录页"]), 0o644)
}
