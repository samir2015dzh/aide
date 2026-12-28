//! `repo.go`: a session can start in a GitHub repository instead of a
//! project (StartSessionRequest.repo): the machine clones it into its data
//! folder with its own git credentials (Aide keeps none), keeps the clone
//! as a worktree project, and fetches it again for each session started
//! there.
//!
//! M1.1 has the names (parsing, the project and clone a repository is kept
//! as, the pull request page); the git work (remoteBranch, syncClone,
//! fetchRepo, Push) comes with the workspace's git helper, in M3.4 and
//! M1.5.

use std::sync::LazyLock;

use aide_identity::pb::Workspace;
use buffa::EnumValue;
use connectrpc::ErrorCode;

use crate::store::Project;
use crate::{Result, cerr};

/// `githubRepo`: a GitHub repository a session names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GithubRepo {
    pub(crate) owner: String,
    pub(crate) name: String,
    /// What the clone fetches: an ssh URL as given, else github_url.
    pub(crate) url: String,
}

impl std::fmt::Display for GithubRepo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

static GH_OWNER: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new("^[A-Za-z0-9][A-Za-z0-9-]{0,38}$").unwrap());
static GH_NAME: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new("^[A-Za-z0-9._-]{1,100}$").unwrap());

/// `githubURL`: where git clones owner/name from: https, which the
/// machine's git reaches with its own login (gh auth setup-git, Git
/// Credential Manager, the keychain).
pub(crate) fn github_url(owner: &str, name: &str) -> String {
    format!("https://github.com/{owner}/{name}.git")
}

/// `parseGitHubRepo`: reads a repository as people write it: owner/repo,
/// github.com/owner/repo, or its https or ssh URL. An ssh URL is kept, for
/// a machine whose git reaches GitHub over ssh. A URL with credentials in
/// it is refused: the machine's own login is what reaches the repository.
pub(crate) fn parse_github_repo(s: &str) -> std::result::Result<GithubRepo, String> {
    let input = s.trim();
    let not_repo =
        || format!("{} is not a GitHub repository: give owner/repo or its URL", aide_base::goquote::quote(input));
    let (mut path, mut url) = (input.to_string(), String::new());
    if let Some(p) = input.strip_prefix("git@github.com:") {
        (path, url) = (p.to_string(), input.to_string());
    } else if let Some(p) = input.strip_prefix("ssh://git@github.com/") {
        (path, url) = (p.to_string(), input.to_string());
    } else if input.contains("://") {
        if let Ok(u) = aide_base::gourl::Url::parse(input) {
            if u.user.is_some() {
                return Err("give the repository without credentials: the machine uses its own git login".into());
            }
            if (u.scheme == "https" || u.scheme == "http")
                && u.host.eq_ignore_ascii_case("github.com")
                && u.raw_query.is_empty()
                && u.fragment.is_empty()
            {
                path = u.path.strip_prefix('/').unwrap_or(&u.path).to_string();
            } else {
                return Err(not_repo());
            }
        }
    } else {
        path = input.strip_prefix("github.com/").unwrap_or(input).to_string();
    }
    let path = path.strip_suffix('/').unwrap_or(&path);
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = path.split_once('/').unwrap_or((path, ""));
    if !GH_OWNER.is_match(owner) || !GH_NAME.is_match(name) || name == "." || name == ".." {
        return Err(not_repo());
    }
    if url.is_empty() {
        url = github_url(owner, name);
    }
    Ok(GithubRepo { owner: owner.into(), name: name.into(), url })
}

impl GithubRepo {
    /// `projectID`: the project the clone is kept as,
    /// "github.<owner>.<repo>" in lower case as GitHub compares names (an
    /// owner has no dot, so no two repositories share one).
    pub(crate) fn project_id(&self) -> String {
        format!("github.{}.{}", self.owner, self.name).to_lowercase()
    }

    /// `cloneDir`: where the machine keeps its clone.
    pub(crate) fn clone_dir(&self, data_dir: &str) -> String {
        aide_base::paths::join(&[
            data_dir,
            "repos",
            "github.com",
            &self.owner.to_lowercase(),
            &self.name.to_lowercase(),
        ])
    }
}

/// `Sessions.repoProject`: the project a session in r works in: the
/// clone's, made for its first session.
pub(crate) fn repo_project(data_dir: &str, proj: Option<Project>, r: &GithubRepo) -> Result<Project> {
    let dir = r.clone_dir(data_dir);
    let Some(proj) = proj else {
        return Ok(Project {
            id: r.project_id(),
            path: dir,
            default_base_ref: "origin/HEAD".into(),
            workspace: EnumValue::from(Workspace::WORKSPACE_WORKTREE),
            description: format!("GitHub {r}, cloned by Aide"),
            ..Default::default()
        });
    };
    if proj.path != dir {
        return Err(cerr(
            ErrorCode::FailedPrecondition,
            format!(
                "project {} on this machine is not its clone of {r}: it is {}",
                aide_base::goquote::quote(&proj.id),
                proj.path
            ),
        ));
    }
    Ok(proj)
}

/// `pullRequestURL`: GitHub's page that opens a pull request of branch into
/// base ("": the repository's default branch).
pub(crate) fn pull_request_url(r: &GithubRepo, base: &str, branch: &str) -> String {
    let branch = if base.is_empty() { branch.to_string() } else { format!("{base}...{branch}") };
    format!("https://github.com/{}/{}/compare/{branch}?expand=1", r.owner, r.name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services_m11::PROJECT_ID_RE;

    fn repo(owner: &str, name: &str, url: &str) -> GithubRepo {
        GithubRepo { owner: owner.into(), name: name.into(), url: url.into() }
    }

    #[test]
    fn parse_github_repos() {
        for (input, want) in [
            ("acme/widget", repo("acme", "widget", "https://github.com/acme/widget.git")),
            (" Acme/Widget.js ", repo("Acme", "Widget.js", "https://github.com/Acme/Widget.js.git")),
            ("github.com/acme/widget", repo("acme", "widget", "https://github.com/acme/widget.git")),
            ("https://github.com/acme/widget", repo("acme", "widget", "https://github.com/acme/widget.git")),
            ("https://github.com/acme/widget.git", repo("acme", "widget", "https://github.com/acme/widget.git")),
            ("https://GitHub.com/acme/widget/", repo("acme", "widget", "https://github.com/acme/widget.git")),
            ("git@github.com:acme/widget.git", repo("acme", "widget", "git@github.com:acme/widget.git")),
            (
                "ssh://git@github.com/acme/my-widget_2.git",
                repo("acme", "my-widget_2", "ssh://git@github.com/acme/my-widget_2.git"),
            ),
        ] {
            assert_eq!(parse_github_repo(input), Ok(want), "{input:?}");
        }
        for input in [
            "",
            "acme",
            "acme/",
            "/widget",
            "acme/widget/tree/main",
            "acme/..",
            "-acme/widget",
            "ac me/widget",
            "https://gitlab.com/acme/widget",
            "file:///tmp/acme/widget",
            "https://github.com/acme/widget?tab=readme",
            "git@gitlab.com:acme/widget.git",
        ] {
            assert!(parse_github_repo(input).is_err(), "{input:?}");
        }
        // Aide keeps no credentials, not even ones written into a URL.
        let e = parse_github_repo("https://x-access-token:ghp_secret@github.com/acme/widget.git").unwrap_err();
        assert!(!e.contains("ghp_secret"), "{e}");
    }

    #[test]
    fn github_names() {
        assert_eq!(github_url("acme", "widget"), "https://github.com/acme/widget.git");
        let r = repo("Acme", "Widget.js", "");
        assert_eq!(r.project_id(), "github.acme.widget.js");
        assert!(PROJECT_ID_RE.is_match(&r.project_id()));
        assert_eq!(
            r.clone_dir("/data"),
            aide_base::paths::join(&["/data", "repos", "github.com", "acme", "widget.js"])
        );
        assert_eq!(
            pull_request_url(&r, "main", "aide/s_1"),
            "https://github.com/Acme/Widget.js/compare/main...aide/s_1?expand=1"
        );
        assert_eq!(pull_request_url(&r, "", "aide/s_1"), "https://github.com/Acme/Widget.js/compare/aide/s_1?expand=1");
        let p = repo_project("/data", None, &r).unwrap();
        assert_eq!((p.id.as_str(), p.default_base_ref.as_str()), ("github.acme.widget.js", "origin/HEAD"));
        let other = Project { id: "x".into(), path: "/elsewhere".into(), ..Default::default() };
        let e = repo_project("/data", Some(other), &r).unwrap_err();
        assert_eq!(e.code, ErrorCode::FailedPrecondition);
    }
}
