//! `pullrequest.go`: a session's pull request (docs/pull-requests.md), what
//! GitHub has of a worktree session's branch, read with the machine's own
//! gh command line, signed in as the machine's user signed it in. Aide
//! keeps, reads and forwards no GitHub token, and nothing here writes on
//! GitHub: gh is asked only `auth status`, `pr view` and GET requests of
//! `api`.
//!
//! The mapping of GitHub's check states (gh_check) is adapted from
//! stablyai/orca src/main/github/api/github-read-response.ts
//! (mapCheckRunRESTStatus, mapCheckRunRESTConclusion,
//! mapCommitStatusRESTStatus, mapCommitStatusRESTConclusion), and the "no
//! pull request" test from src/main/github/client/gh-error-predicates.ts
//! (isNoPullRequestError). Copyright (c) 2026 Lovecast Inc., MIT License.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use aide_proto::aide::identity::v1::Workspace;
use aide_proto::aide::session::v1::{
    GetSessionPullRequestRequest, GhStatus, PullRequestCheck, PullRequestComment, PullRequestCommentKind,
    PullRequestState, SessionPullRequest,
};
use buffa::{EnumValue, MessageField};
use connectrpc::ErrorCode;
use serde_json::Value;

use crate::sessions::{Principal, PrincipalKind, Sessions};
use crate::{Machine, Result, cerr};

/// `ghTimeout`: bounds each gh command.
const GH_TIMEOUT: Duration = Duration::from_secs(20);
/// `prKeep`: how long an answer is kept, so that a page open on the
/// session does not ask GitHub again on every look.
const PR_KEEP: Duration = Duration::from_secs(30);
/// `prBodyMax`: cuts each comment's text.
const PR_BODY_MAX: usize = 4 << 10;

/// `prCache`.
static PR_CACHE: LazyLock<Mutex<HashMap<String, (Instant, SessionPullRequest)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// `ghEnv`: where gh is looked for and what it runs with: the PATH and
/// environment the machine gives its agents.
fn gh_env() -> (String, Vec<String>) {
    #[cfg(all(test, unix))]
    if let Some(dir) = tests::GH_FOR_TEST.lock().unwrap().clone() {
        let env = vec![format!("PATH={dir}:/usr/bin:/bin")];
        return (dir, env);
    }
    let path = aide_proc::shellenv::path();
    let mut env = aide_proc::shellenv::without(&aide_proc::shellenv::environ(), &["PATH"]);
    env.push(format!("PATH={path}"));
    (path, env)
}

impl Sessions {
    /// `PullRequest`: the GitHub pull request of the session's branch, as
    /// the machine's gh sees it; for the owner only.
    pub(crate) async fn pull_request(
        &self,
        p: &Principal,
        req: &GetSessionPullRequestRequest,
    ) -> Result<SessionPullRequest> {
        if p.kind != PrincipalKind::Owner {
            return Err(cerr(
                ErrorCode::PermissionDenied,
                "only the owner's devices may read a session's pull request",
            ));
        }
        let id = &req.session_id;
        let (_, r) = self.find(p, id, false)?;
        if r.workspace == Workspace::WORKSPACE_IN_PLACE {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("session {id} works in its project's folder: it has no branch of its own for a pull request"),
            ));
        }
        if r.branch.is_empty() {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("session {id} has no branch yet: it gets one when its worktree is made"),
            ));
        }
        let q = |s: &str| aide_base::goquote::quote(s);
        let Some(proj) = self.st.project(&r.project_id)? else {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("project {} no longer exists on this machine", q(&r.project_id)),
            ));
        };
        let origin = git_origin(&proj.path).await.ok_or_else(|| {
            cerr(ErrorCode::FailedPrecondition, format!("project {} has no remote origin", q(&r.project_id)))
        })?;
        let repo = crate::repo::parse_github_repo(origin.trim()).map_err(|_| {
            cerr(
                ErrorCode::FailedPrecondition,
                format!("the remote origin of project {} is not on GitHub", q(&r.project_id)),
            )
        })?;
        let key = format!("{}\x00{}\x00{}", proj.path, repo, r.branch);
        if !req.fresh
            && let Some((at, res)) = PR_CACHE.lock().unwrap().get(&key)
            && at.elapsed() < PR_KEEP
        {
            return Ok(res.clone());
        }
        let (path, env) = gh_env();
        let res = read_pull_request(&proj.path, &path, env, &repo.to_string(), &r.branch).await?;
        let mut c = PR_CACHE.lock().unwrap();
        c.retain(|_, (at, _)| at.elapsed() < PR_KEEP);
        c.insert(key, (Instant::now(), res.clone()));
        Ok(res)
    }
}

impl Machine {
    /// SessionService.GetSessionPullRequest.
    pub(crate) async fn rpc_get_session_pull_request(
        self: &Arc<Self>,
        p: Principal,
        req: GetSessionPullRequestRequest,
    ) -> Result<SessionPullRequest> {
        self.sessions.pull_request(&p, &req).await
    }
}

/// `git config --get remote.origin.url` in dir; None when it fails.
async fn git_origin(dir: &str) -> Option<String> {
    let args: Vec<String> = ["config", "--get", "remote.origin.url"].iter().map(|s| s.to_string()).collect();
    let out = tokio::time::timeout(GH_TIMEOUT, aide_provider::run_command("git", &args, dir, None)).await.ok()?;
    out.result.ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// What a gh command gave: stdout, the stderr it printed (trimmed), and
/// its error.
type GhOut = (Vec<u8>, String, std::result::Result<(), String>);

/// `readPullRequest`: asks the gh found on path, in dir, for repo's pull
/// request whose head is branch.
pub(crate) async fn read_pull_request(
    dir: &str,
    path: &str,
    mut env: Vec<String>,
    repo: &str,
    branch: &str,
) -> Result<SessionPullRequest> {
    let mut res = SessionPullRequest {
        repo: repo.into(),
        branch: branch.into(),
        read_at: MessageField::some(crate::checks::timestamp(std::time::SystemTime::now())),
        ..Default::default()
    };
    let bin = aide_provider::look_path("gh", path, &[]);
    if bin.is_empty() {
        res.gh = EnumValue::from(GhStatus::GH_STATUS_MISSING);
        return Ok(res);
    }
    env.extend(
        ["GH_PROMPT_DISABLED=1", "GH_NO_UPDATE_NOTIFIER=1", "NO_COLOR=1", "GH_PAGER=", "PAGER="].map(String::from),
    );
    let gh = |args: Vec<&str>| {
        let (bin, env, dir) = (bin.clone(), env.clone(), dir.to_string());
        let first = args[0].to_string();
        let args: Vec<String> = args.into_iter().map(String::from).collect();
        async move {
            match tokio::time::timeout(GH_TIMEOUT, aide_provider::run_command(&bin, &args, &dir, Some(&env))).await {
                Err(_) => {
                    Err(cerr(ErrorCode::Unavailable, format!("gh {first} did not answer in {}s", GH_TIMEOUT.as_secs())))
                }
                Ok(out) => {
                    let errb = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    Ok::<GhOut, crate::Error>((out.stdout, errb, out.result.map_err(|e| e.to_string())))
                }
            }
        }
    };
    // Only its exit code: what it prints names the account, and a token's
    // first characters.
    let (_, _, ok) = gh(vec!["auth", "status", "--hostname", "github.com"]).await?;
    if ok.is_err() {
        res.gh = EnumValue::from(GhStatus::GH_STATUS_SIGNED_OUT);
        return Ok(res);
    }
    res.gh = EnumValue::from(GhStatus::GH_STATUS_OK);
    if branch.starts_with('-') {
        return Err(cerr(
            ErrorCode::FailedPrecondition,
            format!("{} is not a branch name", aide_base::goquote::quote(branch)),
        ));
    }
    let (out, errb, ok) = gh(vec![
        "pr",
        "view",
        branch,
        "--repo",
        repo,
        "--json",
        "number,url,title,state,isDraft,reviewDecision,headRefOid,statusCheckRollup,comments",
    ])
    .await?;
    if let Err(e) = ok {
        if no_pull_request(&errb) {
            res.none = true;
            return Ok(res);
        }
        return Err(gh_failed("pr view", &errb, &e));
    }
    let view: Value = serde_json::from_slice(&out).unwrap_or(Value::Null);
    let number = view.get("number").and_then(Value::as_f64).unwrap_or(0.0);
    if !view.is_object() || number <= 0.0 {
        let why = match serde_json::from_slice::<Value>(&out) {
            Err(e) => e.to_string(),
            Ok(_) => "no pull request number".into(),
        };
        return Err(cerr(ErrorCode::Internal, format!("gh pr view printed what Aide cannot read: {why}")));
    }
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    res.number = number as i32;
    res.url = s(&view, "url");
    res.title = s(&view, "title");
    res.draft = view.get("isDraft").and_then(Value::as_bool).unwrap_or(false);
    res.review_decision = s(&view, "reviewDecision");
    res.head_sha = s(&view, "headRefOid");
    res.state = EnumValue::from(match s(&view, "state").to_uppercase().as_str() {
        "OPEN" => PullRequestState::PULL_REQUEST_STATE_OPEN,
        "MERGED" => PullRequestState::PULL_REQUEST_STATE_MERGED,
        "CLOSED" => PullRequestState::PULL_REQUEST_STATE_CLOSED,
        _ => PullRequestState::PULL_REQUEST_STATE_UNSPECIFIED,
    });
    for c in view.get("statusCheckRollup").and_then(Value::as_array).into_iter().flatten() {
        if let Some(ch) = gh_check(c) {
            res.checks.push(ch);
        }
    }
    for c in view.get("comments").and_then(Value::as_array).into_iter().flatten() {
        let author = c.get("author").map(|a| s(a, "login")).unwrap_or_default();
        res.comments.push(pr_comment(
            PullRequestCommentKind::PULL_REQUEST_COMMENT_KIND_CONVERSATION,
            format!("c{}", json_id(c.get("id"))),
            author,
            &s(c, "body"),
            s(c, "url"),
            &s(c, "createdAt"),
        ));
    }
    // Line comments and reviews are REST's; read, never written (-X GET).
    let pulls = format!("repos/{repo}/pulls/{}", res.number);
    let lines = gh_api(&gh, &format!("{pulls}/comments?per_page=100")).await?;
    for c in lines.as_array().into_iter().flatten() {
        let user = c.get("user").map(|a| s(a, "login")).unwrap_or_default();
        let mut pc = pr_comment(
            PullRequestCommentKind::PULL_REQUEST_COMMENT_KIND_LINE,
            format!("l{}", json_id(c.get("id"))),
            user,
            &s(c, "body"),
            s(c, "html_url"),
            &s(c, "created_at"),
        );
        pc.path = s(c, "path");
        if let Some(l) = c.get("line").and_then(Value::as_i64)
            && l > 0
        {
            pc.line = l as u32;
        }
        let reply = json_id(c.get("in_reply_to_id"));
        if !reply.is_empty() {
            pc.in_reply_to = format!("l{reply}");
        }
        res.comments.push(pc);
    }
    let reviews = gh_api(&gh, &format!("{pulls}/reviews?per_page=100")).await?;
    for rv in reviews.as_array().into_iter().flatten() {
        if s(rv, "body").trim().is_empty() {
            continue; // an approval alone, or a review that is only its line comments
        }
        let user = rv.get("user").map(|a| s(a, "login")).unwrap_or_default();
        let mut pc = pr_comment(
            PullRequestCommentKind::PULL_REQUEST_COMMENT_KIND_REVIEW,
            format!("r{}", json_id(rv.get("id"))),
            user,
            &s(rv, "body"),
            s(rv, "html_url"),
            &s(rv, "submitted_at"),
        );
        pc.review_state = s(rv, "state");
        res.comments.push(pc);
    }
    res.comments.sort_by_key(|c| c.created_at.as_option().map(|t| (t.seconds, t.nanos)).unwrap_or((0, 0)));
    Ok(res)
}

/// `gh api -X GET path`, its JSON array.
async fn gh_api<F, Fut>(gh: &F, path: &str) -> Result<Value>
where
    F: Fn(Vec<&str>) -> Fut,
    Fut: std::future::Future<Output = Result<GhOut>>,
{
    let (out, errb, ok) = gh(vec!["api", "-X", "GET", path]).await?;
    if let Err(e) = ok {
        return Err(gh_failed("api", &errb, &e));
    }
    match serde_json::from_slice::<Value>(&out) {
        Ok(v @ (Value::Array(_) | Value::Null)) => Ok(v),
        Ok(_) => Err(cerr(ErrorCode::Internal, "gh api printed what Aide cannot read: not a list")),
        Err(e) => Err(cerr(ErrorCode::Internal, format!("gh api printed what Aide cannot read: {e}"))),
    }
}

/// `noPullRequest`.
fn no_pull_request(errb: &str) -> bool {
    static RE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?i)no pull requests? found|could not find.*pull request").unwrap());
    RE.is_match(errb)
}

/// `ghFailed`: a gh command that failed, told by what it said last.
fn gh_failed(what: &str, errb: &str, err: &str) -> crate::Error {
    let last = errb.rsplit('\n').next().unwrap_or(errb);
    let why = if last.is_empty() { err } else { last };
    cerr(ErrorCode::FailedPrecondition, format!("gh {what} failed: {why}"))
}

/// `jsonID`: an id as JSON gave it, a number or a string; "" for none.
fn json_id(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e21 => format!("{}", f as i128),
            Some(f) => f.to_string(),
            None => n.to_string(),
        },
        _ => String::new(),
    }
}

fn pr_comment(
    kind: PullRequestCommentKind,
    id: String,
    author: String,
    body: &str,
    url: String,
    at: &str,
) -> PullRequestComment {
    let (body, truncated) = cut_text(body, PR_BODY_MAX);
    let mut c = PullRequestComment {
        id,
        kind: EnumValue::from(kind),
        author,
        url,
        body: body.to_string(),
        truncated,
        ..Default::default()
    };
    if let Some(t) = crate::parse_go_time(at) {
        c.created_at = MessageField::some(crate::checks::timestamp(t));
    }
    c
}

/// `cutText`: s cut to at most n bytes, on a character's boundary.
pub(crate) fn cut_text(s: &str, mut n: usize) -> (&str, bool) {
    if s.len() <= n {
        return (s, false);
    }
    while n > 0 && !s.is_char_boundary(n) {
        n -= 1;
    }
    (&s[..n], true)
}

/// `ghCheck`: an entry of statusCheckRollup: a check run or a commit
/// status; None for one without a name.
pub(crate) fn gh_check(m: &Value) -> Option<PullRequestCheck> {
    let s = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    if s("__typename") == "StatusContext" || (!s("context").is_empty() && s("name").is_empty()) {
        let name = s("context");
        if name.is_empty() {
            return None;
        }
        let mut c = PullRequestCheck { name, url: s("targetUrl"), status: "completed".into(), ..Default::default() };
        match s("state").to_lowercase().as_str() {
            "pending" | "expected" => c.status = "queued".into(),
            "success" => c.conclusion = "success".into(),
            "failure" | "error" => c.conclusion = "failure".into(),
            _ => {}
        }
        return Some(c);
    }
    let name = s("name");
    if name.is_empty() {
        return None;
    }
    let url = if s("detailsUrl").is_empty() { s("url") } else { s("detailsUrl") };
    let mut c = PullRequestCheck { name, url, workflow: s("workflowName"), ..Default::default() };
    match s("status").to_lowercase().as_str() {
        "in_progress" => c.status = "in_progress".into(),
        "completed" => {
            c.status = "completed".into();
            c.conclusion = match s("conclusion").to_lowercase().as_str() {
                "success" => "success",
                "failure" | "stale" | "startup_failure" => "failure",
                "cancelled" => "cancelled",
                "timed_out" => "timed_out",
                "skipped" => "skipped",
                "neutral" => "neutral",
                "action_required" => "action_required",
                _ => "",
            }
            .into();
        }
        _ => c.status = "queued".into(),
    }
    Some(c)
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use aide_proto::aide::session::v1::{GhStatus, PullRequestCommentKind, PullRequestState, SessionPullRequest};

    /// The folder of a stand-in for the machine's gh (Go's tests replace
    /// ghEnv).
    pub(crate) static GH_FOR_TEST: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

    /// `fakeGh`: a gh command line in a folder of its own, answering from
    /// the files beside it, and writing each command it was given to its
    /// log. Canned answers only: it never reaches the network.
    pub(crate) struct FakeGh {
        dir: tempfile::TempDir,
    }

    const SCRIPT: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "$*" >> "$d/log"
case "$1 $2" in
"auth status") [ -f "$d/signed-out" ] && { echo "You are not logged into any GitHub hosts. To log in, run: gh auth login" >&2; exit 1; }; echo "Logged in to github.com account octo (keyring)"; echo "Token: gho_****"; exit 0;;
"pr view") [ -f "$d/view.json" ] || { echo "no pull requests found for branch \"$3\"" >&2; exit 1; }; cat "$d/view.json";;
"api -X") case "$4" in *comments*) cat "$d/lines.json";; *reviews*) cat "$d/reviews.json";; esac;;
*) echo "unexpected: $*" >&2; exit 2;;
esac
"#;

    impl FakeGh {
        pub(crate) fn new() -> FakeGh {
            use std::os::unix::fs::PermissionsExt as _;
            let dir = tempfile::tempdir().unwrap();
            let p = dir.path().join("gh");
            std::fs::write(&p, SCRIPT).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            FakeGh { dir }
        }

        pub(crate) fn put(&self, name: &str, content: &str) {
            std::fs::write(self.dir.path().join(name), content).unwrap();
        }

        pub(crate) fn log(&self) -> String {
            std::fs::read_to_string(self.dir.path().join("log")).unwrap_or_default()
        }

        pub(crate) fn path(&self) -> String {
            self.dir.path().to_string_lossy().into_owned()
        }

        async fn read(&self, env: Vec<String>) -> crate::Result<SessionPullRequest> {
            let work = tempfile::tempdir().unwrap();
            super::read_pull_request(&work.path().to_string_lossy(), &self.path(), env, "acme/widget", "aide/s1").await
        }

        fn env(&self) -> Vec<String> {
            vec![format!("PATH={}:/usr/bin:/bin", self.path())]
        }
    }

    pub(crate) const PR_VIEW: &str = r#"{"number":42,"url":"https://github.com/acme/widget/pull/42","title":"Fix the login page","state":"OPEN","isDraft":true,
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
"comments":[{"id":"IC_1","author":{"login":"bob"},"body":"Looks close.","url":"https://github.com/acme/widget/pull/42#issuecomment-1","createdAt":"2026-11-02T10:00:00Z"}]}"#;

    /// `TestReadPullRequest`.
    #[tokio::test]
    async fn read_pull_request() {
        let f = FakeGh::new();
        f.put("view.json", PR_VIEW);
        let long = "é".repeat(3000); // 6000 bytes
        f.put(
            "lines.json",
            &format!(
                r#"[
 {{"id":7,"user":{{"login":"alice"}},"body":"Check err here.","path":"login.go","line":12,"html_url":"https://github.com/acme/widget/pull/42#discussion_r7","created_at":"2026-11-01T09:00:00Z"}},
 {{"id":8,"user":{{"login":"bob"}},"body":"{long}","path":"login.go","line":null,"original_line":3,"html_url":"https://github.com/acme/widget/pull/42#discussion_r8","created_at":"2026-11-03T09:00:00Z","in_reply_to_id":7}}
]"#
            ),
        );
        f.put(
            "reviews.json",
            r#"[
 {"id":90,"user":{"login":"alice"},"body":"Please handle the error.","state":"CHANGES_REQUESTED","html_url":"https://github.com/acme/widget/pull/42#pullrequestreview-90","submitted_at":"2026-11-01T09:01:00Z"},
 {"id":91,"user":{"login":"carol"},"body":"","state":"APPROVED","html_url":"x","submitted_at":"2026-11-01T09:02:00Z"}
]"#,
        );
        let res = f.read(f.env()).await.unwrap();
        assert!(
            res.gh == GhStatus::GH_STATUS_OK
                && !res.none
                && res.number == 42
                && res.title == "Fix the login page"
                && res.draft
                && res.state == PullRequestState::PULL_REQUEST_STATE_OPEN
                && res.review_decision == "CHANGES_REQUESTED"
                && res.head_sha == "abc123"
                && res.repo == "acme/widget",
            "pull request: {res:?}"
        );
        let want = [
            ("unit-tests", "completed", "failure", "https://github.com/acme/widget/actions/runs/1/job/2"),
            ("lint", "completed", "success", "https://github.com/acme/widget/actions/runs/1/job/3"),
            ("e2e", "in_progress", "", ""),
            ("old", "completed", "failure", ""),
            ("ci/legacy", "completed", "failure", "https://ci.example/1"),
            ("deploy/preview", "queued", "", ""),
        ];
        let got: Vec<(&str, &str, &str, &str)> = res
            .checks
            .iter()
            .map(|c| (c.name.as_str(), c.status.as_str(), c.conclusion.as_str(), c.url.as_str()))
            .collect();
        assert_eq!(got, want, "checks");
        assert_eq!(res.checks[0].workflow, "CI");
        // Oldest first; a review without a body left out; a long body cut on a character.
        let ids: Vec<&str> = res.comments.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids.join(" "), "l7 r90 cIC_1 l8", "comments");
        let (l7, r90, c1, l8) = (&res.comments[0], &res.comments[1], &res.comments[2], &res.comments[3]);
        let day = |c: &aide_proto::aide::session::v1::PullRequestComment| {
            crate::go_time_json(crate::feed::as_time(c.created_at.as_option().unwrap()))[..10].to_string()
        };
        assert!(
            l7.kind == PullRequestCommentKind::PULL_REQUEST_COMMENT_KIND_LINE
                && l7.path == "login.go"
                && l7.line == 12
                && l7.author == "alice"
                && l7.url == "https://github.com/acme/widget/pull/42#discussion_r7"
                && day(l7) == "2026-11-01",
            "line comment: {l7:?}"
        );
        assert!(
            r90.kind == PullRequestCommentKind::PULL_REQUEST_COMMENT_KIND_REVIEW
                && r90.review_state == "CHANGES_REQUESTED"
                && r90.body == "Please handle the error.",
            "review: {r90:?}"
        );
        assert!(
            c1.kind == PullRequestCommentKind::PULL_REQUEST_COMMENT_KIND_CONVERSATION
                && c1.author == "bob"
                && !c1.url.is_empty(),
            "conversation comment: {c1:?}"
        );
        assert!(
            l8.line == 0
                && l8.in_reply_to == "l7"
                && l8.truncated
                && l8.body.len() <= super::PR_BODY_MAX
                && long.starts_with(&l8.body)
                && l8.body.len() % 2 == 0,
            "outdated, long reply: {} {} {} {}",
            l8.line,
            l8.in_reply_to,
            l8.truncated,
            l8.body.len()
        );
        // gh was asked to read only.
        assert_eq!(
            f.log(),
            "auth status --hostname github.com\n\
             pr view aide/s1 --repo acme/widget --json number,url,title,state,isDraft,reviewDecision,headRefOid,statusCheckRollup,comments\n\
             api -X GET repos/acme/widget/pulls/42/comments?per_page=100\n\
             api -X GET repos/acme/widget/pulls/42/reviews?per_page=100\n"
        );
    }

    /// `TestReadPullRequestWithoutOne`: gh missing, signed out, or with no
    /// pull request of the branch: said, not an error.
    #[tokio::test]
    async fn read_pull_request_without_one() {
        let f = FakeGh::new();
        let res = f.read(f.env()).await.unwrap();
        assert!(res.gh == GhStatus::GH_STATUS_OK && res.none && res.number == 0, "no pull request: {res:?}");
        f.put("signed-out", "");
        let res = f.read(f.env()).await.unwrap();
        assert_eq!(res.gh, GhStatus::GH_STATUS_SIGNED_OUT);
        let (work, empty) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let res = super::read_pull_request(
            &work.path().to_string_lossy(),
            &empty.path().to_string_lossy(),
            Vec::new(),
            "acme/widget",
            "aide/s1",
        )
        .await
        .unwrap();
        assert_eq!(res.gh, GhStatus::GH_STATUS_MISSING);
        // What gh prints that is not a pull request is an error, not a guess.
        std::fs::remove_file(f.dir.path().join("signed-out")).unwrap();
        f.put("view.json", r#"{"number":"forty-two"}"#);
        let err = f.read(Vec::new()).await.unwrap_err();
        assert_eq!(err.code, connectrpc::ErrorCode::Internal, "garbled: {err:?}");
    }
}
