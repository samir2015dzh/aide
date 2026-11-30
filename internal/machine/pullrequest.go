// The mapping of GitHub's check states (ghCheck) is adapted from stablyai/orca
// src/main/github/api/github-read-response.ts (mapCheckRunRESTStatus,
// mapCheckRunRESTConclusion, mapCommitStatusRESTStatus,
// mapCommitStatusRESTConclusion), and the "no pull request" test from
// src/main/github/client/gh-error-predicates.ts (isNoPullRequestError).
// Copyright (c) 2026 Lovecast Inc., MIT License.

package machine

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/shellenv"
)

// A session's pull request (docs/pull-requests.md): what GitHub has of a
// worktree session's branch, read with the machine's own gh command line,
// signed in as the machine's user signed it in. Aide keeps, reads and
// forwards no GitHub token, and nothing here writes on GitHub: gh is asked
// only `auth status`, `pr view` and GET requests of `api`.

const (
	// ghTimeout bounds each gh command.
	ghTimeout = 20 * time.Second
	// prKeep is how long an answer is kept, so that a page open on the
	// session does not ask GitHub again on every look.
	prKeep = 30 * time.Second
	// prBodyMax cuts each comment's text.
	prBodyMax = 4 << 10
)

type prKept struct {
	at  time.Time
	res *sessionv1.SessionPullRequest
}

// ghEnv is where gh is looked for and what it runs with: the PATH and
// environment the machine gives its agents.
var ghEnv = func() (string, []string) {
	path := shellenv.Path()
	return path, append(shellenv.Without(shellenv.Environ(), "PATH"), "PATH="+path)
}

var (
	prMu    sync.Mutex
	prCache = map[string]prKept{}
)

// PullRequest is the GitHub pull request of the session's branch, as the
// machine's gh sees it; for the owner only.
func (s *Sessions) PullRequest(ctx context.Context, p *Principal, req *sessionv1.GetSessionPullRequestRequest) (*sessionv1.SessionPullRequest, error) {
	if p.Kind != PrincipalOwner {
		return nil, cerr(connect.CodePermissionDenied, "only the owner's devices may read a session's pull request")
	}
	id := req.SessionId
	l, r, err := s.find(p, id, false)
	if err != nil {
		return nil, err
	}
	if l != nil {
		l.mu.Lock()
		c := *l.row
		l.mu.Unlock()
		r = &c
	}
	if r.Workspace == identityv1.Workspace_WORKSPACE_IN_PLACE {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s works in its project's folder: it has no branch of its own for a pull request", id)
	}
	if r.Branch == "" {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s has no branch yet: it gets one when its worktree is made", id)
	}
	proj, err := s.st.Project(r.ProjectID)
	if err != nil {
		return nil, err
	}
	if proj == nil {
		return nil, cerr(connect.CodeFailedPrecondition, "project %q no longer exists on this machine", r.ProjectID)
	}
	origin, err := git(ctx, proj.Path, "config", "--get", "remote.origin.url")
	if err != nil {
		return nil, cerr(connect.CodeFailedPrecondition, "project %q has no remote origin", r.ProjectID)
	}
	repo, err := parseGitHubRepo(strings.TrimSpace(origin))
	if err != nil {
		return nil, cerr(connect.CodeFailedPrecondition, "the remote origin of project %q is not on GitHub", r.ProjectID)
	}
	key := proj.Path + "\x00" + repo.String() + "\x00" + r.Branch
	if !req.Fresh {
		prMu.Lock()
		k, ok := prCache[key]
		prMu.Unlock()
		if ok && time.Since(k.at) < prKeep {
			return proto.CloneOf(k.res), nil
		}
	}
	path, env := ghEnv()
	res, err := readPullRequest(ctx, proj.Path, path, env, repo, r.Branch)
	if err != nil {
		return nil, err
	}
	prMu.Lock()
	for k, v := range prCache {
		if time.Since(v.at) >= prKeep {
			delete(prCache, k)
		}
	}
	prCache[key] = prKept{at: time.Now(), res: proto.CloneOf(res)}
	prMu.Unlock()
	return res, nil
}

// readPullRequest asks the gh found on path, in dir, for repo's pull
// request whose head is branch.
func readPullRequest(ctx context.Context, dir, path string, env []string, repo githubRepo, branch string) (*sessionv1.SessionPullRequest, error) {
	res := &sessionv1.SessionPullRequest{Repo: repo.String(), Branch: branch, ReadAt: timestamppb.Now()}
	bin := provider.LookPath("gh", path)
	if bin == "" {
		res.Gh = sessionv1.GhStatus_GH_STATUS_MISSING
		return res, nil
	}
	env = append(env, "GH_PROMPT_DISABLED=1", "GH_NO_UPDATE_NOTIFIER=1", "NO_COLOR=1", "GH_PAGER=", "PAGER=")
	gh := func(args ...string) ([]byte, string, error) {
		c, cancel := context.WithTimeout(ctx, ghTimeout)
		defer cancel()
		out, errb, err := provider.RunCommand(c, bin, args, dir, env)
		if err != nil && c.Err() == context.DeadlineExceeded {
			return out, "", cerr(connect.CodeUnavailable, "gh %s did not answer in %s", args[0], ghTimeout)
		}
		return out, strings.TrimSpace(string(errb)), err
	}
	// Only its exit code: what it prints names the account, and a token's
	// first characters.
	if _, _, err := gh("auth", "status", "--hostname", "github.com"); err != nil {
		if connect.CodeOf(err) == connect.CodeUnavailable {
			return nil, err
		}
		res.Gh = sessionv1.GhStatus_GH_STATUS_SIGNED_OUT
		return res, nil
	}
	res.Gh = sessionv1.GhStatus_GH_STATUS_OK
	if strings.HasPrefix(branch, "-") {
		return nil, cerr(connect.CodeFailedPrecondition, "%q is not a branch name", branch)
	}
	out, errb, err := gh("pr", "view", branch, "--repo", repo.String(), "--json",
		"number,url,title,state,isDraft,reviewDecision,headRefOid,statusCheckRollup,comments")
	if err != nil {
		if connect.CodeOf(err) == connect.CodeUnavailable {
			return nil, err
		}
		if noPullRequest.MatchString(errb) {
			res.None = true
			return res, nil
		}
		return nil, ghFailed("pr view", errb, err)
	}
	var view ghPRView
	if err := json.Unmarshal(out, &view); err != nil || view.Number <= 0 {
		return nil, cerr(connect.CodeInternal, "gh pr view printed what Aide cannot read: %v", cmp.Or(err, errors.New("no pull request number")))
	}
	res.Number, res.Url, res.Title, res.Draft = int32(view.Number), view.URL, view.Title, view.IsDraft
	res.ReviewDecision, res.HeadSha = view.ReviewDecision, view.HeadRefOid
	res.State = map[string]sessionv1.PullRequestState{"OPEN": sessionv1.PullRequestState_PULL_REQUEST_STATE_OPEN,
		"MERGED": sessionv1.PullRequestState_PULL_REQUEST_STATE_MERGED, "CLOSED": sessionv1.PullRequestState_PULL_REQUEST_STATE_CLOSED}[strings.ToUpper(view.State)]
	for _, c := range view.StatusCheckRollup {
		if ch := ghCheck(c); ch != nil {
			res.Checks = append(res.Checks, ch)
		}
	}
	for _, c := range view.Comments {
		res.Comments = append(res.Comments, prComment(sessionv1.PullRequestCommentKind_PULL_REQUEST_COMMENT_KIND_CONVERSATION,
			"c"+jsonID(c.ID), c.Author.Login, c.Body, c.URL, c.CreatedAt))
	}
	// Line comments and reviews are REST's; read, never written (-X GET).
	pulls := "repos/" + repo.String() + "/pulls/" + strconv.Itoa(view.Number)
	out, errb, err = gh("api", "-X", "GET", pulls+"/comments?per_page=100")
	if err != nil {
		return nil, cmp.Or(ghTimedOut(err), ghFailed("api", errb, err))
	}
	var lines []ghLineComment
	if err := json.Unmarshal(out, &lines); err != nil {
		return nil, cerr(connect.CodeInternal, "gh api printed what Aide cannot read: %v", err)
	}
	for _, c := range lines {
		pc := prComment(sessionv1.PullRequestCommentKind_PULL_REQUEST_COMMENT_KIND_LINE, "l"+jsonID(c.ID), c.User.Login, c.Body, c.HTMLURL, c.CreatedAt)
		pc.Path = c.Path
		if c.Line != nil && *c.Line > 0 {
			pc.Line = uint32(*c.Line)
		}
		if id := jsonID(c.InReplyTo); id != "" {
			pc.InReplyTo = "l" + id
		}
		res.Comments = append(res.Comments, pc)
	}
	out, errb, err = gh("api", "-X", "GET", pulls+"/reviews?per_page=100")
	if err != nil {
		return nil, cmp.Or(ghTimedOut(err), ghFailed("api", errb, err))
	}
	var reviews []ghReview
	if err := json.Unmarshal(out, &reviews); err != nil {
		return nil, cerr(connect.CodeInternal, "gh api printed what Aide cannot read: %v", err)
	}
	for _, rv := range reviews {
		if strings.TrimSpace(rv.Body) == "" { // an approval alone, or a review that is only its line comments
			continue
		}
		pc := prComment(sessionv1.PullRequestCommentKind_PULL_REQUEST_COMMENT_KIND_REVIEW, "r"+jsonID(rv.ID), rv.User.Login, rv.Body, rv.HTMLURL, rv.SubmittedAt)
		pc.ReviewState = rv.State
		res.Comments = append(res.Comments, pc)
	}
	slices.SortStableFunc(res.Comments, func(a, b *sessionv1.PullRequestComment) int {
		return a.CreatedAt.AsTime().Compare(b.CreatedAt.AsTime())
	})
	return res, nil
}

var noPullRequest = regexp.MustCompile(`(?i)no pull requests? found|could not find.*pull request`)

func ghTimedOut(err error) error {
	if connect.CodeOf(err) == connect.CodeUnavailable {
		return err
	}
	return nil
}

// ghFailed is a gh command that failed, told by what it said last.
func ghFailed(what, errb string, err error) error {
	if i := strings.LastIndexByte(errb, '\n'); i >= 0 {
		errb = errb[i+1:]
	}
	return cerr(connect.CodeFailedPrecondition, "gh %s failed: %s", what, cmp.Or(errb, err.Error()))
}

// What gh prints, read as loosely as it can be: any field may be missing
// or null.
type ghPRView struct {
	Number            int              `json:"number"`
	URL               string           `json:"url"`
	Title             string           `json:"title"`
	State             string           `json:"state"`
	IsDraft           bool             `json:"isDraft"`
	ReviewDecision    string           `json:"reviewDecision"`
	HeadRefOid        string           `json:"headRefOid"`
	StatusCheckRollup []map[string]any `json:"statusCheckRollup"`
	Comments          []struct {
		ID        any    `json:"id"`
		Author    ghUser `json:"author"`
		Body      string `json:"body"`
		URL       string `json:"url"`
		CreatedAt string `json:"createdAt"`
	} `json:"comments"`
}

type ghUser struct {
	Login string `json:"login"`
}

type ghLineComment struct {
	ID        any    `json:"id"`
	User      ghUser `json:"user"`
	Body      string `json:"body"`
	Path      string `json:"path"`
	Line      *int64 `json:"line"`
	HTMLURL   string `json:"html_url"`
	CreatedAt string `json:"created_at"`
	InReplyTo any    `json:"in_reply_to_id"`
}

type ghReview struct {
	ID          any    `json:"id"`
	User        ghUser `json:"user"`
	Body        string `json:"body"`
	State       string `json:"state"`
	HTMLURL     string `json:"html_url"`
	SubmittedAt string `json:"submitted_at"`
}

// jsonID is an id as JSON gave it, a number or a string; "" for none.
func jsonID(v any) string {
	switch x := v.(type) {
	case string:
		return x
	case float64:
		return strconv.FormatFloat(x, 'f', -1, 64)
	}
	return ""
}

func prComment(kind sessionv1.PullRequestCommentKind, id, author, body, url, at string) *sessionv1.PullRequestComment {
	c := &sessionv1.PullRequestComment{Id: id, Kind: kind, Author: author, Url: url}
	c.Body, c.Truncated = cutText(body, prBodyMax)
	if t, err := time.Parse(time.RFC3339, at); err == nil {
		c.CreatedAt = timestamppb.New(t)
	}
	return c
}

// cutText cuts s to at most n bytes, on a character's boundary.
func cutText(s string, n int) (string, bool) {
	if len(s) <= n {
		return s, false
	}
	for n > 0 && !utf8.RuneStart(s[n]) {
		n--
	}
	return s[:n], true
}

// ghCheck is an entry of statusCheckRollup: a check run or a commit
// status; nil for one without a name.
func ghCheck(m map[string]any) *sessionv1.PullRequestCheck {
	str := func(k string) string { s, _ := m[k].(string); return s }
	if str("__typename") == "StatusContext" || str("context") != "" && str("name") == "" {
		name := str("context")
		if name == "" {
			return nil
		}
		c := &sessionv1.PullRequestCheck{Name: name, Url: str("targetUrl"), Status: "completed"}
		switch strings.ToLower(str("state")) {
		case "pending", "expected":
			c.Status = "queued"
		case "success":
			c.Conclusion = "success"
		case "failure", "error":
			c.Conclusion = "failure"
		}
		return c
	}
	name := str("name")
	if name == "" {
		return nil
	}
	c := &sessionv1.PullRequestCheck{Name: name, Url: cmp.Or(str("detailsUrl"), str("url")), Workflow: str("workflowName")}
	switch strings.ToLower(str("status")) {
	case "queued", "pending", "waiting", "requested":
		c.Status = "queued"
	case "in_progress":
		c.Status = "in_progress"
	case "completed":
		c.Status = "completed"
		c.Conclusion = checkConclusions[strings.ToLower(str("conclusion"))]
	default:
		c.Status = "queued"
	}
	return c
}

var checkConclusions = map[string]string{
	"success": "success", "failure": "failure", "cancelled": "cancelled", "timed_out": "timed_out",
	"skipped": "skipped", "neutral": "neutral", "action_required": "action_required",
	"stale": "failure", "startup_failure": "failure",
}
