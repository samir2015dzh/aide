use std::sync::Mutex;

use super::*;
use crate::agytools::MAX_INLINE_BYTES;
use crate::agytools::testutil::{git, s, write};

fn q(t: &str, pattern: &str) -> SearchQuery {
    SearchQuery { r#type: t.into(), pattern: pattern.into(), ..Default::default() }
}

/// TestBatchSearchEnginesIgnoreAndGitSafety.
#[test]
fn engines_ignore_and_git_safety() {
    let work = tempfile::tempdir().unwrap();
    let proj = tempfile::tempdir().unwrap();
    let spill = tempfile::tempdir().unwrap();
    let w = work.path();
    write(
        w,
        "src/auth/session_manager.go",
        "package auth\n// ANCHOR_TOKEN alpha\nfunc ValidateToken() bool { return true }\n",
    );
    write(w, "src/ui/session_view.tsx", "export function SessionView() { return <div>ANCHOR_TOKEN beta</div>; }\n");
    write(w, "node_modules/pkg/index.js", "ANCHOR_TOKEN noisy_dep\n");
    write(w, "secret_notes/plan.md", "ANCHOR_TOKEN secret_ignored\n");
    write(w, "assets/logo.bin", "ANCHOR_TOKEN\x00\x01\x02binary");
    write(proj.path(), ".antigravityignore", "secret_notes/\n");
    git(w, &["init", "-q"]);
    git(w, &["config", "user.email", "test@example.com"]);
    git(w, &["config", "user.name", "Test"]);
    git(w, &["add", "src/auth/session_manager.go"]);
    git(w, &["commit", "-q", "-m", "initial commit"]);

    let traces = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
    let t2 = traces.clone();
    let env = Env {
        work_dir: s(w),
        project_dir: s(proj.path()),
        spill_dir: s(&spill.path().join("spills")),
        on_explicit_ignore: Some(std::sync::Arc::new(move |rel: &str, tool: &str| {
            t2.lock().unwrap().push(format!("{tool}:{rel}"))
        })),
        ..Default::default()
    };
    let out = batch_search(
        &env,
        BatchSearchInput {
            queries: vec![
                q("text", "anchor_token"),
                SearchQuery { glob: "*.go".into(), ..q("regex", r"func\s+Validate\w+") },
                q("glob", "**/*.{go,tsx}"),
                q("fuzzy", "session_manager.go"),
                q("git", "log -n 1 --oneline"),
            ],
        },
    )
    .unwrap();
    assert!(out.len() <= MAX_INLINE_BYTES);
    for want in ["src/auth/session_manager.go", "src/ui/session_view.tsx", "ValidateToken", "initial commit"] {
        assert!(out.contains(want), "want {want:?} in:\n{out}");
    }
    for bad in ["noisy_dep", "secret_ignored", "logo.bin"] {
        assert!(!out.contains(bad), "leaked {bad:?}:\n{out}");
    }
    assert!(traces.lock().unwrap().is_empty());

    let exp = batch_search(
        &env,
        BatchSearchInput {
            queries: vec![SearchQuery { path: "secret_notes/plan.md".into(), ..q("text", "secret_ignored") }],
        },
    )
    .unwrap();
    assert!(
        exp.contains("[.antigravityignore explicit access: secret_notes/plan.md]") && exp.contains("secret_ignored"),
        "{exp}"
    );
    assert_eq!(*traces.lock().unwrap(), ["batch_search:secret_notes/plan.md"]);

    let bad = [
        SearchQuery { path: "../outside".into(), ..q("text", "x") },
        q("git", "checkout -b pwn"),
        q("git", "branch new-branch"),
        q("git", "tag v1.0.0"),
        q("git", "remote add evil https://example.com/repo.git"),
        q("git", "-c core.pager=sh log"),
        q("git", "log --output=/tmp/leak"),
        q("git", "diff --ext-diff"),
        q("git", "status; echo pwn"),
        q("git", "log | cat"),
        q("git", "log `id`"),
    ];
    for bq in bad {
        assert!(batch_search(&env, BatchSearchInput { queries: vec![bq.clone()] }).is_err(), "{bq:?}");
    }
}

/// TestAuditReadonlyGitValidation.
#[test]
fn readonly_git_validation() {
    let ws = tempfile::tempdir().unwrap();
    let w = s(ws.path());
    for bad in [
        "diff --no-index /dev/null /etc/passwd",
        "diff /dev/null /etc/passwd",
        "diff -uO/etc/passwd",
        "blame --contents=/etc/passwd README.md",
        "blame --conten=/etc/passwd README.md",
        "blame --ignore-revs-file=/etc/passwd README.md",
        "blame -S /etc/passwd README.md",
        "blame -nS/etc/passwd README.md",
        "ls-files --exclude-fr=/etc/passwd",
        "ls-files -oX/etc/passwd",
        "log -- :(top)../../etc/passwd",
        "remote show origin",
        "remote show -n https://example.com",
        "tag --sort=refname evil-tag",
        "tag --format=%(refname) evil-tag",
    ] {
        assert!(validate_readonly_git_args(&w, bad).is_err(), "{bad}");
    }
    for good in
        ["remote show -n origin", "tag -l --sort=refname", "status --short", "log -n 5 --oneline", "diff HEAD~1..HEAD"]
    {
        validate_readonly_git_args(&w, good).unwrap_or_else(|e| panic!("{good}: {e}"));
    }
    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "top-secret\n").unwrap();
        let sub = ws.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), sub.join("link")).unwrap();
        assert!(validate_readonly_git_args_in(&w, &s(&sub), "blame link").is_err());
    }
}

#[test]
fn git_tokenizer_and_metachars() {
    assert_eq!(tokenize_git_args(r#"log --grep="a b" 'c d' e\ f"#).unwrap(), ["log", "--grep=a b", "c d", "e f"]);
    assert_eq!(tokenize_git_args("log 'x").unwrap_err(), "unterminated quote in git query");
    assert_eq!(
        tokenize_git_args("log \"$(id)\"").unwrap_err(),
        "shell metacharacter '$' is not allowed in read-only git query"
    );
    assert_eq!(
        tokenize_git_args("log\n").unwrap_err(),
        "shell metacharacter '\\n' is not allowed in read-only git query"
    );
    assert!(tokenize_git_args("log '|'").is_ok());
}

#[test]
fn glob_compiler() {
    let m = |g: &str, p: &str| compile_glob_regex(g).unwrap().is_match(p);
    assert!(m("**/*.{go,tsx}", "a/b/c.go") && m("**/*.{go,tsx}", "c.tsx") && !m("**/*.{go,tsx}", "c.ts"));
    assert!(m("src/*.rs", "src/a.rs") && !m("src/*.rs", "src/x/a.rs"));
    assert!(m("[!a]b", "cb") && !m("[!a]b", "ab") && !m("[!a]b", "/b"));
    assert!(m("a?c", "abc") && !m("a?c", "a/c"));
    assert!(m("./x/**", "x/y/z") && m("a(b).c", "a(b).c"));
    assert!(m("{a,{b,c}}.md", "c.md") && m("[{]x", "{x"));
}

#[test]
fn fuzzy_ranking() {
    let cands: Vec<String> = ["src/auth/session_manager.go", "src/ui/session_view.tsx", "docs/manager.md", "x/sm.go"]
        .map(String::from)
        .to_vec();
    let (shown, total) = rank_fuzzy_paths("session_manager.go", &cands, 10);
    assert_eq!(shown[0], "src/auth/session_manager.go");
    assert_eq!(total, 1);
    let (shown, _) = rank_fuzzy_paths("sm", &cands, 10);
    assert_eq!(shown[0], "x/sm.go");
}

#[test]
fn containment_and_sniffing() {
    let ws = tempfile::tempdir().unwrap();
    let root = resolve_work_root(&s(ws.path())).unwrap();
    assert_eq!(resolve_contained_path(&root, "").unwrap(), (root.clone(), ".".into()));
    assert_eq!(resolve_contained_path(&root, "a/b").unwrap().1, "a/b");
    assert_eq!(resolve_contained_path(&root, "../x").unwrap_err(), "path \"../x\" escapes workspace root");
    assert!(resolve_contained_path(&root, "/etc").is_err());
    assert!(
        is_git_internal_path(".git/config")
            && is_git_internal_path("a/.GIT. /x")
            && is_git_internal_path("a/.git::$DATA")
    );
    assert!(!is_git_internal_path("a/.gitignore"));
    assert_eq!(detect_utf16_bom(b"\xff\xfe\0\0"), "UTF-32 LE");
    assert_eq!(detect_utf16_bom(b"\xfe\xffa"), "UTF-16 BE");
    assert!(is_binary_bytes(b"a\0b") && !is_binary_bytes(b"plain\ttext\n") && is_binary_bytes(b"\x01\x02abc"));
    assert_eq!(go_string(b"a\xffb\xe4\xb8"), "a\u{fffd}b\u{fffd}\u{fffd}");
    let missing = s(&ws.path().join("nope"));
    assert_eq!(resolve_work_root(&missing).unwrap_err(), format!("workspace directory does not exist: {missing}"));
}

#[test]
fn input_decoding() {
    let in_ = BatchSearchInput::from_json(
        br#"{"QUERIES":"[{\"type\":\"text\",\"pattern\":\"x\",\"contextLines\":0,\"maxResults\":5,\"caseSensitive\":true}]"}"#,
    )
    .unwrap();
    assert_eq!(
        in_.queries,
        [SearchQuery {
            r#type: "text".into(),
            pattern: "x".into(),
            case_sensitive: true,
            max_results: 5,
            context_lines_explicit: true,
            ..Default::default()
        }]
    );
    assert_eq!(
        BatchSearchInput::from_json(br#"{"queries":[{"pattern":1}]}"#).unwrap_err(),
        "field \"pattern\": json: cannot unmarshal number into Go value of type string"
    );
    assert_eq!(
        BatchSearchInput::from_json(br#"{"queries":{}}"#).unwrap_err(),
        "json: cannot unmarshal object into Go value of type []agytools.SearchQuery"
    );
    assert_eq!(BatchSearchInput::from_json(b"{}").unwrap(), BatchSearchInput::default());
}
