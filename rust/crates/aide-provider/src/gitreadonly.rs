//! `gitreadonly.go`: whether a git command is strictly read-only, by exact
//! per-subcommand option whitelists (against git's unique-prefix option
//! abbreviation and bundled short options), with every path argument kept
//! inside the workspace.

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::presets::{inside_dir, is_abs, is_drive_letter, volume_name};
use crate::update::go_quote as q;

struct Spec {
    bool_long: &'static [&'static str],
    val_long: &'static [&'static str],
    opt_val_long: &'static [&'static str],
    bool_short: &'static str,
    val_short: &'static str,
    /// Bare -<digits> (git log -5).
    allow_num: bool,
}

const NONE: &[&str] = &[];

static SPECS: LazyLock<HashMap<&'static str, Spec>> = LazyLock::new(|| {
    HashMap::from([
        (
            "status",
            Spec {
                bool_long: &[
                    "--short",
                    "--branch",
                    "--show-stash",
                    "--long",
                    "--no-renames",
                    "--renames",
                    "--ignored",
                    "--ahead-behind",
                    "--no-ahead-behind",
                    "--no-column",
                ],
                val_long: NONE,
                opt_val_long: &["--porcelain", "--untracked-files", "--ignore-submodules", "--column", "--ignored"],
                bool_short: "sbz",
                // -u can be bare (-u), attached (-uno / -uall), or omitted.
                val_short: "",
                allow_num: false,
            },
        ),
        (
            "diff",
            Spec {
                bool_long: &[
                    "--cached",
                    "--staged",
                    "--stat",
                    "--numstat",
                    "--shortstat",
                    "--summary",
                    "--name-only",
                    "--name-status",
                    "--patch",
                    "--no-patch",
                    "--raw",
                    "--compact-summary",
                    "--check",
                    "--color",
                    "--no-color",
                    "--ignore-space-at-eol",
                    "--ignore-space-change",
                    "--ignore-all-space",
                    "--ignore-blank-lines",
                    "--ignore-cr-at-eol",
                    "--minimal",
                    "--patience",
                    "--histogram",
                    "--no-renames",
                    "--full-index",
                    "--binary",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-prefix",
                    "--exit-code",
                    "--quiet",
                    "--dirstat",
                    "--cumulative",
                    "--submodule",
                    "--word-diff",
                    "--function-context",
                    "--break-rewrites",
                    "--find-renames",
                    "--find-copies",
                    "--find-copies-harder",
                    "--irreversible-delete",
                    "--color-moved",
                    "--no-color-moved",
                    "--merge-base",
                    "--ours",
                    "--theirs",
                    "--base",
                    "--cc",
                    "--ita-invisible-in-index",
                ],
                val_long: &[
                    "--diff-filter",
                    "--unified",
                    "--diff-algorithm",
                    "--inter-hunk-context",
                    "--src-prefix",
                    "--dst-prefix",
                    "--line-prefix",
                    "--ws-error-highlight",
                ],
                opt_val_long: &[
                    "--stat",
                    "--dirstat",
                    "--unified",
                    "--abbrev",
                    "--color",
                    "--word-diff",
                    "--diff-algorithm",
                    "--find-renames",
                    "--find-copies",
                    "--relative",
                    "--submodule",
                    "--color-moved",
                    "--inter-hunk-context",
                    "--src-prefix",
                    "--dst-prefix",
                    "--line-prefix",
                    "--diff-filter",
                    "--ignore-submodules",
                    "--ws-error-highlight",
                ],
                bool_short: "pwbuWMRc",
                val_short: "USGC",
                allow_num: false,
            },
        ),
        (
            "log",
            Spec {
                bool_long: &[
                    "--oneline",
                    "--stat",
                    "--numstat",
                    "--shortstat",
                    "--summary",
                    "--name-only",
                    "--name-status",
                    "--patch",
                    "--no-patch",
                    "--raw",
                    "--graph",
                    "--decorate",
                    "--no-decorate",
                    "--all",
                    "--branches",
                    "--tags",
                    "--remotes",
                    "--first-parent",
                    "--merges",
                    "--no-merges",
                    "--reverse",
                    "--topo-order",
                    "--date-order",
                    "--author-date-order",
                    "--parents",
                    "--children",
                    "--full-history",
                    "--simplify-by-decoration",
                    "--follow",
                    "--abbrev-commit",
                    "--no-abbrev-commit",
                    "--full-diff",
                    "--color",
                    "--no-color",
                    "--notes",
                    "--no-notes",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-mailmap",
                    "--left-right",
                    "--cherry-mark",
                    "--cherry-pick",
                    "--boundary",
                    "--dense",
                    "--sparse",
                    "--source",
                    "--quiet",
                    "--regexp-ignore-case",
                    "--fixed-strings",
                    "--extended-regexp",
                    "--all-match",
                    "--invert-grep",
                    "--cc",
                    "--no-renames",
                    "--check",
                    "--compact-summary",
                ],
                val_long: &[
                    "--max-count",
                    "--skip",
                    "--since",
                    "--after",
                    "--until",
                    "--before",
                    "--author",
                    "--committer",
                    "--grep",
                    "--pretty",
                    "--format",
                    "--date",
                    "--diff-filter",
                    "--max-parents",
                    "--min-parents",
                    "--glob",
                    "--exclude",
                    "--unified",
                ],
                opt_val_long: &[
                    "--pretty",
                    "--format",
                    "--date",
                    "--decorate",
                    "--abbrev",
                    "--color",
                    "--stat",
                    "--dirstat",
                    "--unified",
                    "--branches",
                    "--tags",
                    "--remotes",
                    "--relative",
                    "--diff-filter",
                    "--word-diff",
                    "--submodule",
                    "--no-walk",
                    "--ancestry-path",
                ],
                bool_short: "psimcwWb",
                val_short: "nUGSC",
                allow_num: true,
            },
        ),
        (
            "show",
            Spec {
                bool_long: &[
                    "--oneline",
                    "--stat",
                    "--numstat",
                    "--shortstat",
                    "--summary",
                    "--name-only",
                    "--name-status",
                    "--patch",
                    "--no-patch",
                    "--raw",
                    "--decorate",
                    "--no-decorate",
                    "--abbrev-commit",
                    "--no-abbrev-commit",
                    "--color",
                    "--no-color",
                    "--notes",
                    "--no-notes",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-mailmap",
                    "--quiet",
                    "--cc",
                    "--no-renames",
                    "--check",
                    "--compact-summary",
                    "--ignore-space-at-eol",
                    "--ignore-space-change",
                    "--ignore-all-space",
                    "--ignore-blank-lines",
                    "--word-diff",
                ],
                val_long: &["--pretty", "--format", "--date", "--diff-filter", "--unified"],
                opt_val_long: &[
                    "--pretty",
                    "--format",
                    "--date",
                    "--decorate",
                    "--abbrev",
                    "--color",
                    "--stat",
                    "--dirstat",
                    "--unified",
                    "--relative",
                    "--diff-filter",
                    "--word-diff",
                    "--submodule",
                ],
                bool_short: "psimcwWb",
                val_short: "UGSC",
                allow_num: false,
            },
        ),
        (
            "rev-parse",
            Spec {
                bool_long: &[
                    "--abbrev-ref",
                    "--short",
                    "--verify",
                    "--quiet",
                    "--symbolic",
                    "--symbolic-full-name",
                    "--show-toplevel",
                    "--show-prefix",
                    "--show-cdup",
                    "--show-superproject-working-tree",
                    "--git-dir",
                    "--git-common-dir",
                    "--absolute-git-dir",
                    "--is-inside-git-dir",
                    "--is-inside-work-tree",
                    "--is-bare-repository",
                    "--is-shallow-repository",
                    "--show-object-format",
                    "--revs-only",
                    "--no-revs",
                    "--flags",
                    "--no-flags",
                    "--all",
                    "--branches",
                    "--tags",
                    "--remotes",
                    "--head",
                ],
                val_long: NONE,
                opt_val_long: &["--abbrev-ref", "--short", "--branches", "--tags", "--remotes", "--show-object-format"],
                bool_short: "q",
                val_short: "",
                allow_num: false,
            },
        ),
        (
            "ls-files",
            Spec {
                bool_long: &[
                    "--cached",
                    "--deleted",
                    "--modified",
                    "--others",
                    "--ignored",
                    "--stage",
                    "--unmerged",
                    "--killed",
                    "--directory",
                    "--no-empty-directory",
                    "--eol",
                    "--full-name",
                    "--abbrev",
                    "--deduplicate",
                    "--exclude-standard",
                    "--error-unmatch",
                    "--recurse-submodules",
                    "--sparse",
                    "--debug",
                ],
                val_long: &["--exclude", "--format"],
                opt_val_long: &["--abbrev", "--format"],
                bool_short: "cdmoiskuzt",
                val_short: "x",
                allow_num: false,
            },
        ),
        (
            "blame",
            Spec {
                bool_long: &[
                    "--porcelain",
                    "--line-porcelain",
                    "--incremental",
                    "--show-stats",
                    "--show-name",
                    "--show-number",
                    "--show-email",
                    "--suppress-blank-empty",
                    "--minimal",
                    "--root",
                    "--score-debug",
                    "--first-parent",
                    "--no-progress",
                    "--color-lines",
                    "--color-by-age",
                    "--no-mailmap",
                ],
                val_long: &["--date", "--since", "--reverse"],
                opt_val_long: &["--abbrev", "--date"],
                bool_short: "bltsfnwecpMC",
                val_short: "L",
                allow_num: false,
            },
        ),
        (
            "shortlog",
            Spec {
                bool_long: &[
                    "--numbered",
                    "--summary",
                    "--email",
                    "--no-email",
                    "--all",
                    "--branches",
                    "--tags",
                    "--remotes",
                    "--no-merges",
                    "--merges",
                    "--first-parent",
                    "--committer",
                    "--no-mailmap",
                ],
                val_long: &[
                    "--format",
                    "--group",
                    "--since",
                    "--until",
                    "--after",
                    "--before",
                    "--max-count",
                    "--author",
                    "--committer",
                    "--grep",
                ],
                opt_val_long: &["--format", "--group"],
                bool_short: "nsewc",
                val_short: "",
                allow_num: true,
            },
        ),
        (
            "describe",
            Spec {
                bool_long: &[
                    "--dirty",
                    "--broken",
                    "--all",
                    "--tags",
                    "--contains",
                    "--exact-match",
                    "--debug",
                    "--long",
                    "--always",
                    "--first-parent",
                ],
                val_long: &["--abbrev", "--candidates", "--match", "--exclude"],
                opt_val_long: &["--dirty", "--broken", "--abbrev", "--candidates"],
                bool_short: "",
                val_short: "",
                allow_num: false,
            },
        ),
    ])
});

const BRANCH_BOOL: &[&str] = &[
    "--all",
    "--remotes",
    "--verbose",
    "--list",
    "--show-current",
    "--no-abbrev",
    "--color",
    "--no-color",
    "--ignore-case",
    "--omit-empty",
    "--no-column",
    "--quiet",
];
const BRANCH_VAL: &[&str] =
    &["--contains", "--no-contains", "--points-at", "--sort", "--format", "--merged", "--no-merged"];
const BRANCH_OPT_VAL: &[&str] = &["--abbrev", "--color", "--column"];
const TAG_BOOL: &[&str] = &["--list", "--color", "--no-color", "--ignore-case", "--omit-empty", "--no-column"];
const TAG_VAL: &[&str] =
    &["--contains", "--no-contains", "--points-at", "--sort", "--format", "--merged", "--no-merged"];
const TAG_OPT_VAL: &[&str] = &["--color", "--column"];
/// Flags that ask for a listing.
const LISTING: &[&str] = &["--contains", "--no-contains", "--points-at", "--merged", "--no-merged"];

fn is_all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn has_parent_segment(p: &str) -> bool {
    p.replace('\\', "/").split('/').any(|s| s == "..")
}

fn has_win_drive(p: &str) -> bool {
    let b = p.as_bytes();
    !volume_name(p).is_empty() || (b.len() >= 2 && is_drive_letter(b[0]) && b[1] == b':')
}

/// A long flag's name and whether it has "=value".
fn split_long(a: &str) -> (&str, bool) {
    match a.find('=') {
        Some(i) => (&a[..i], true),
        None => (a, false),
    }
}

/// `ValidateReadOnlyGit`: whether a git subcommand and its arguments are
/// strictly read-only, by exact per-subcommand option whitelists
/// (preventing git's unique-prefix option abbreviation and bundled
/// short-option bypasses), with every workspace or path argument inside
/// clean_work when resolved relative to base_dir.
pub fn validate_read_only_git(
    clean_work: &str,
    base_dir: &str,
    subcmd: &str,
    args: &[String],
    require_tag_list: bool,
) -> Result<(), String> {
    if clean_work.is_empty() {
        return Err("workspace root is empty".into());
    }
    let base_dir = if base_dir.is_empty() { clean_work } else { base_dir };
    match subcmd {
        "branch" => return validate_branch(args),
        "tag" => return validate_tag(args, require_tag_list),
        "remote" => return validate_remote(args),
        _ => {}
    }
    let Some(spec) = SPECS.get(subcmd) else {
        return Err(format!("git subcommand {} is not allowed (read-only only)", q(subcmd)));
    };
    let mut pre = Vec::new();
    let mut post = Vec::new();
    let mut after_dash_dash = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        i += 1;
        if after_dash_dash {
            post.push(a);
            continue;
        }
        if a == "--" {
            after_dash_dash = true;
            continue;
        }
        if a.starts_with("--") {
            let (name, has_eq) = split_long(a);
            if !has_eq && spec.bool_long.contains(&name) || spec.opt_val_long.contains(&name) {
                continue;
            }
            if spec.val_long.contains(&name) {
                if !has_eq {
                    if i >= args.len() {
                        return Err(format!("git flag {} requires a value", q(a)));
                    }
                    i += 1;
                }
                continue;
            }
            return Err(format!("flag {} is not allowed in read-only git {subcmd}", q(a)));
        }
        if a.starts_with('-') && a.len() > 1 {
            if spec.allow_num && is_all_digits(&a[1..]) {
                continue;
            }
            // status -u / -uno / -unormal / -uall
            if subcmd == "status" && matches!(a, "-u" | "-uno" | "-unormal" | "-uall") {
                continue;
            }
            let b = a.as_bytes();
            let mut ok_short = true;
            for j in 1..b.len() {
                let ch = b[j];
                if spec.bool_short.as_bytes().contains(&ch) {
                    continue;
                }
                if spec.val_short.as_bytes().contains(&ch) {
                    if j == b.len() - 1 {
                        if i >= args.len() {
                            return Err(format!("git flag {} requires a value", q(a)));
                        }
                        i += 1;
                    }
                    // The rest of this token is the flag's value.
                    break;
                }
                ok_short = false;
                break;
            }
            if !ok_short {
                return Err(format!("flag {} is not allowed in read-only git {subcmd}", q(a)));
            }
            continue;
        }
        pre.push(a);
    }
    for a in pre {
        validate_arg_path(clean_work, base_dir, a, false)?;
    }
    for a in post {
        validate_arg_path(clean_work, base_dir, a, true)?;
    }
    Ok(())
}

fn validate_branch(args: &[String]) -> Result<(), String> {
    let mut has_list = false;
    let mut after_dash_dash = false;
    let mut pos = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        i += 1;
        if after_dash_dash {
            pos.push(a);
            continue;
        }
        if a == "--" {
            after_dash_dash = true;
            continue;
        }
        if a.starts_with("--") {
            let (name, has_eq) = split_long(a);
            if !has_eq && BRANCH_BOOL.contains(&name) {
                if name == "--list" {
                    has_list = true;
                }
            } else if BRANCH_OPT_VAL.contains(&name) {
            } else if BRANCH_VAL.contains(&name) {
                if LISTING.contains(&name) {
                    has_list = true;
                }
                if !has_eq {
                    if i >= args.len() {
                        return Err(format!("flag {} requires a value in read-only git branch", q(a)));
                    }
                    i += 1;
                }
            } else {
                return Err(format!("flag {} is not allowed in read-only git branch", q(a)));
            }
            continue;
        }
        if a.starts_with('-') && a.len() > 1 {
            for ch in a.bytes().skip(1) {
                if !b"arvlqi".contains(&ch) {
                    return Err(format!("flag {} is not allowed in read-only git branch", q(a)));
                }
                if ch == b'l' {
                    has_list = true;
                }
            }
            continue;
        }
        pos.push(a);
    }
    if !pos.is_empty() && !has_list {
        return Err(format!("positional branch argument {} requires -l/--list in read-only mode", q(pos[0])));
    }
    Ok(())
}

fn validate_tag(args: &[String], require_list: bool) -> Result<(), String> {
    let mut has_list = false;
    let mut after_dash_dash = false;
    let mut pos = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        i += 1;
        if after_dash_dash {
            pos.push(a);
            continue;
        }
        if a == "--" {
            after_dash_dash = true;
            continue;
        }
        if a.starts_with("--") {
            let (name, has_eq) = split_long(a);
            if !has_eq && TAG_BOOL.contains(&name) {
                if name == "--list" {
                    has_list = true;
                }
            } else if TAG_OPT_VAL.contains(&name) {
            } else if TAG_VAL.contains(&name) {
                if LISTING.contains(&name) {
                    has_list = true;
                }
                if !has_eq {
                    if i >= args.len() {
                        return Err(format!("flag {} requires a value in read-only git tag", q(a)));
                    }
                    i += 1;
                }
            } else {
                return Err(format!("flag {} is not allowed in read-only git tag", q(a)));
            }
            continue;
        }
        if a.starts_with('-') && a.len() > 1 {
            if a == "-n" || (a.starts_with("-n") && is_all_digits(&a[2..])) {
                continue;
            }
            for ch in a.bytes().skip(1) {
                if ch != b'l' && ch != b'i' {
                    return Err(format!("flag {} is not allowed in read-only git tag", q(a)));
                }
                if ch == b'l' {
                    has_list = true;
                }
            }
            continue;
        }
        pos.push(a);
    }
    if (require_list || !pos.is_empty()) && !has_list {
        return Err("git tag requires -l/--list in read-only mode".into());
    }
    Ok(())
}

fn validate_remote(args: &[String]) -> Result<(), String> {
    let Some(first) = args.first() else { return Ok(()) };
    let named = |a: &str| a.contains("://") || a.contains([':', '/', '\\']);
    match first.as_str() {
        "-v" | "--verbose" => {
            if args.len() != 1 {
                return Err(format!("unexpected arguments after git remote {first}"));
            }
            Ok(())
        }
        "show" => {
            let (mut no_query, mut remote) = (false, false);
            for a in &args[1..] {
                if a.starts_with('-') {
                    if a != "-n" {
                        return Err(format!("flag {} is not allowed for git remote show", q(a)));
                    }
                    no_query = true;
                    continue;
                }
                if named(a) {
                    return Err(format!("remote target {} must be a configured remote name", q(a)));
                }
                remote = true;
            }
            if !no_query || !remote {
                return Err("git remote show requires -n and a remote name in read-only mode".into());
            }
            Ok(())
        }
        "get-url" => {
            let mut remote = false;
            for a in &args[1..] {
                if a.starts_with('-') {
                    if a != "--push" && a != "--all" {
                        return Err(format!("flag {} is not allowed for git remote get-url", q(a)));
                    }
                    continue;
                }
                if named(a) {
                    return Err(format!("remote target {} must be a configured remote name", q(a)));
                }
                remote = true;
            }
            if !remote {
                return Err("git remote get-url requires a remote name".into());
            }
            Ok(())
        }
        other => Err(format!("mutating or unknown git remote subcommand {} is not allowed", q(other))),
    }
}

fn validate_arg_path(clean_work: &str, base_dir: &str, arg: &str, after_dash_dash: bool) -> Result<(), String> {
    let mut p = arg.to_string();
    let mut is_pathspec = false;
    let mut top_relative = false;
    if p.starts_with(':')
        && (after_dash_dash || p.starts_with(":(") || p.starts_with(":/") || p.starts_with(":!") || p.starts_with(":^"))
    {
        is_pathspec = true;
        let mut rest = p[1..].to_string();
        if let Some(r) = rest.strip_prefix('(') {
            let Some(end) = r.find(')') else { return Err(format!("malformed git pathspec {}", q(arg))) };
            if r[..end].split(',').any(|t| t.trim() == "top") {
                top_relative = true;
            }
            rest = r[end + 1..].to_string();
        } else {
            if rest.contains('/') {
                // Leading ":/" magic is top-relative.
                for ch in rest.chars() {
                    if ch == '/' {
                        top_relative = true;
                        break;
                    }
                    if ch != '!' && ch != '^' && ch != '*' {
                        break;
                    }
                }
            }
            rest = rest.trim_start_matches(['/', '!', '^', '*']).to_string();
        }
        p = rest;
        if p.is_empty() {
            return Ok(());
        }
    }
    if p.starts_with('/')
        || p.starts_with('\\')
        || p.starts_with('~')
        || is_abs(&p)
        || has_win_drive(&p)
        || has_parent_segment(&p)
    {
        return Err(format!("git argument {} escapes workspace root", q(arg)));
    }
    let root = if top_relative { clean_work } else { base_dir };
    let target = aide_base::paths::join(&[root, &p]);
    let escapes = || Err(format!("git path {} escapes workspace root", q(arg)));
    if after_dash_dash || is_pathspec {
        if !inside_dir(clean_work, &target) {
            return escapes();
        }
        return Ok(());
    }
    // Before "--": if it exists relative to base_dir (or clean_work),
    // resolving links must keep it inside clean_work.
    if std::fs::symlink_metadata(&target).is_ok() && !inside_dir(clean_work, &target) {
        return escapes();
    }
    if root != clean_work {
        let alt = aide_base::paths::join(&[clean_work, &p]);
        if alt != target && std::fs::symlink_metadata(&alt).is_ok() && !inside_dir(clean_work, &alt) {
            return escapes();
        }
    }
    Ok(())
}
