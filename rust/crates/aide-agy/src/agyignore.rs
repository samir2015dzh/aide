//! `internal/agyignore`: loads and evaluates project-level
//! `.antigravityignore` files (工单 #216; ported from agy-dart
//! context/lib/ignore-rules.js).
//!
//! Matching uses linear-time dynamic programming and two-pointer glob
//! evaluation with no regular expressions, so a rule cannot backtrack
//! catastrophically (ReDoS). Files missing, unreadable, or larger than
//! [`MAX_BYTES`] fail open.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::gopath;

/// `FileName`: the ignore list file at a project or workspace root.
pub const FILE_NAME: &str = ".antigravityignore";

/// `MaxBytes`: larger `.antigravityignore` files fail open.
pub const MAX_BYTES: u64 = 64 * 1024;

/// `DefaultTemplate`: a starter `.antigravityignore` for projects.
pub const DEFAULT_TEMPLATE: &str = "# Build & dependency directories\nnode_modules/\ndist/\nbuild/\nout/\ntarget/\n.next/\ncoverage/\n*.min.js\n*.map\n";

const MAX_CACHE_ENTRIES: usize = 64;

#[derive(Clone, Debug)]
struct Rule {
    negated: bool,
    dir_only: bool,
    anchored: bool,
    segments: Vec<String>,
}

/// `Rules`: an immutable compiled rule set.
#[derive(Debug, Default)]
pub struct Rules {
    rules: Vec<Rule>,
    case_insensitive: bool,
}

struct CacheEntry {
    mtime_nano: i128,
    size: u64,
    rules: Arc<Rules>,
}

#[derive(Default)]
struct Cache {
    order: Vec<String>,
    map: HashMap<String, CacheEntry>,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

fn with_cache<T>(f: impl FnOnce(&mut Cache) -> T) -> T {
    let mut g = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    f(g.get_or_insert_with(Cache::default))
}

const CASE_INSENSITIVE: bool = cfg!(windows);

fn go_lower(s: &str) -> String {
    s.chars().map(aide_base::unicode::to_lower).collect()
}

impl Rules {
    /// `Empty`: no active ignore rules.
    pub fn empty(&self) -> bool {
        self.rules.is_empty()
    }

    fn none(case_insensitive: bool) -> Rules {
        Rules { rules: Vec::new(), case_insensitive }
    }

    /// `Ignored`: whether rel_path (relative to the workspace root) is
    /// ignored. A directory that is ignored and not un-ignored at its own
    /// level keeps what is inside it ignored, whatever negated rules say
    /// of its children.
    pub fn ignored(&self, rel_path: &str, is_dir: bool) -> bool {
        if self.rules.is_empty() || rel_path.is_empty() {
            return false;
        }
        let posix = rel_path.replace('\\', "/");
        let effective_is_dir = is_dir || posix.ends_with('/');
        let mut p = posix.as_str();
        while let Some(rest) = p.strip_prefix("./") {
            p = rest;
        }
        let p = p.trim_start_matches('/').trim_end_matches('/');
        if p.is_empty() || p == "." {
            return false;
        }
        let mut segs: Vec<String> = Vec::new();
        for seg in p.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                if segs.pop().is_none() {
                    return false;
                }
                continue;
            }
            segs.push(if self.case_insensitive { go_lower(seg) } else { seg.to_string() });
        }
        if segs.is_empty() {
            return false;
        }
        for depth in 1..=segs.len() {
            let slice_is_dir = if depth == segs.len() { effective_is_dir } else { true };
            let prefix = &segs[..depth];
            let mut matched_ignored = false;
            for r in &self.rules {
                if rule_matches_candidate(r, prefix, slice_is_dir) {
                    matched_ignored = !r.negated;
                }
            }
            if matched_ignored {
                return true;
            }
        }
        false
    }
}

/// `Parse`: compiles `.antigravityignore` text.
pub fn parse(content: &str) -> Rules {
    parse_content(content, CASE_INSENSITIVE)
}

fn parse_content(content: &str, case_insensitive: bool) -> Rules {
    if content.is_empty() {
        return Rules::none(case_insensitive);
    }
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let rules = split_lines(content).into_iter().filter_map(|l| parse_rule_line(l, case_insensitive)).collect();
    Rules { rules, case_insensitive }
}

/// `HasRules`: whether dir holds a readable `.antigravityignore` within
/// [`MAX_BYTES`] with at least one active rule.
pub fn has_rules(dir: &str) -> bool {
    if dir.trim().is_empty() {
        return false;
    }
    !load(&[dir]).empty()
}

/// `Load`: `<dir>/.antigravityignore` of each non-empty dir, merged in
/// order. Missing, unreadable, irregular or oversized files fail open.
pub fn load(dirs: &[&str]) -> Arc<Rules> {
    let mut loaded: Vec<Arc<Rules>> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for dir in dirs {
        let dir = dir.trim();
        if dir.is_empty() {
            continue;
        }
        let abs_dir = gopath::abs(dir).unwrap_or_else(|_| gopath::clean(dir));
        let ignore_path = gopath::join(&[&abs_dir, FILE_NAME]);
        if !seen.insert(ignore_path.clone()) {
            continue;
        }
        let r = load_single(&ignore_path, CASE_INSENSITIVE);
        if !r.empty() {
            loaded.push(r);
        }
    }
    match loaded.len() {
        0 => Arc::new(Rules::none(CASE_INSENSITIVE)),
        1 => loaded.pop().expect("one"),
        _ => Arc::new(Rules {
            rules: loaded.iter().flat_map(|r| r.rules.iter().cloned()).collect(),
            case_insensitive: CASE_INSENSITIVE,
        }),
    }
}

fn mtime_nano(m: &std::fs::Metadata) -> i128 {
    match m.modified() {
        Ok(t) => match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_nanos() as i128,
            Err(e) => -(e.duration().as_nanos() as i128),
        },
        Err(_) => 0,
    }
}

fn load_single(ignore_path: &str, case_insensitive: bool) -> Arc<Rules> {
    let st = match std::fs::metadata(ignore_path) {
        Ok(st) if st.is_file() && st.len() > 0 && st.len() <= MAX_BYTES => st,
        _ => {
            evict_cache(ignore_path);
            return Arc::new(Rules::none(case_insensitive));
        }
    };
    let (mtime, size) = (mtime_nano(&st), st.len());
    let hit = with_cache(|c| {
        c.map
            .get(ignore_path)
            .filter(|e| e.mtime_nano == mtime && e.size == size && e.rules.case_insensitive == case_insensitive)
            .map(|e| e.rules.clone())
    });
    if let Some(r) = hit {
        return r;
    }
    let raw = match std::fs::read(ignore_path) {
        Ok(raw) if !raw.is_empty() && raw.len() as u64 <= MAX_BYTES => raw,
        _ => {
            evict_cache(ignore_path);
            return Arc::new(Rules::none(case_insensitive));
        }
    };
    // Go's string(raw): invalid UTF-8 is kept byte for byte there, and only
    // ever compared; here it reads as U+FFFD.
    let compiled = Arc::new(parse_content(&String::from_utf8_lossy(&raw), case_insensitive));
    with_cache(|c| {
        if !c.map.contains_key(ignore_path) {
            if c.order.len() >= MAX_CACHE_ENTRIES {
                let oldest = c.order.remove(0);
                c.map.remove(&oldest);
            }
            c.order.push(ignore_path.to_string());
        }
        c.map.insert(ignore_path.to_string(), CacheEntry { mtime_nano: mtime, size, rules: compiled.clone() });
    });
    compiled
}

fn evict_cache(ignore_path: &str) {
    with_cache(|c| {
        if c.map.remove(ignore_path).is_some()
            && let Some(i) = c.order.iter().position(|k| k == ignore_path)
        {
            c.order.remove(i);
        }
    });
}

fn split_lines(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\r' => {
                lines.push(&s[start..i]);
                if i + 1 < b.len() && b[i + 1] == b'\n' {
                    i += 1;
                }
                start = i + 1;
            }
            b'\n' => {
                lines.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    lines.push(&s[start..]);
    lines
}

/// Backslashes right before index end (exclusive).
fn backslashes_before(b: &[u8], end: usize) -> usize {
    b[..end].iter().rev().take_while(|&&c| c == b'\\').count()
}

fn trim_unescaped_trailing_space(line: &str) -> &str {
    let b = line.as_bytes();
    let mut end = b.len();
    while end > 0 && (b[end - 1] == b' ' || b[end - 1] == b'\t') {
        if backslashes_before(b, end - 1) % 2 == 1 {
            break;
        }
        end -= 1;
    }
    &line[..end]
}

fn parse_rule_line(raw_line: &str, case_insensitive: bool) -> Option<Rule> {
    let trimmed = trim_unescaped_trailing_space(raw_line);
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let (negated, mut body) = match trimmed.strip_prefix('!') {
        Some(rest) => (true, rest),
        None => (false, trimmed),
    };
    if body.is_empty() {
        return None;
    }
    let mut dir_only = false;
    while body.len() > 1 && body.ends_with('/') {
        if backslashes_before(body.as_bytes(), body.len() - 1) % 2 == 1 {
            break;
        }
        dir_only = true;
        body = &body[..body.len() - 1];
    }
    if body == "/" {
        return None;
    }
    let anchored = body.contains('/');
    let body = body.trim_start_matches('/');
    if body.is_empty() {
        return None;
    }
    let mut segments: Vec<String> = Vec::new();
    for seg in body.split('/') {
        if seg.is_empty() {
            continue;
        }
        let seg = if seg != "**" && case_insensitive { go_lower(seg) } else { seg.to_string() };
        if seg == "**" && segments.last().is_some_and(|l| l == "**") {
            continue;
        }
        segments.push(seg);
    }
    if segments.is_empty() {
        return None;
    }
    Some(Rule { negated, dir_only, anchored, segments })
}

fn rule_matches_candidate(r: &Rule, candidate: &[String], candidate_is_dir: bool) -> bool {
    if r.dir_only && !candidate_is_dir {
        return false;
    }
    if !r.anchored && r.segments.len() == 1 {
        let single = &r.segments[0];
        if single == "**" {
            return true;
        }
        return match_glob_segment(single, &candidate[candidate.len() - 1]);
    }
    match_anchored_segments(&r.segments, candidate)
}

/// `matchGlobSegment`: linear-time one-segment glob matching with '*',
/// '?' and '\x' escapes, '?' matching one code point.
fn match_glob_segment(pat: &str, text: &str) -> bool {
    if pat == "*" {
        return true;
    }
    if pat.is_ascii() && text.is_ascii() {
        return match_glob(pat.as_bytes(), text.as_bytes());
    }
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    match_glob(&p, &t)
}

trait GlobChar: Copy + PartialEq {
    fn is(self, c: char) -> bool;
}
impl GlobChar for u8 {
    fn is(self, c: char) -> bool {
        self as char == c
    }
}
impl GlobChar for char {
    fn is(self, c: char) -> bool {
        self == c
    }
}

fn match_glob<C: GlobChar>(pat: &[C], text: &[C]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let mut star_p: Option<usize> = None;
    let mut match_t = 0usize;
    while t < text.len() {
        if p < pat.len() && pat[p].is('\\') {
            let (lit, step) = if p + 1 < pat.len() { (pat[p + 1], 2) } else { (pat[p], 1) };
            if lit == text[t] {
                p += step;
                t += 1;
                continue;
            }
        } else if p < pat.len() && (pat[p].is('?') || pat[p] == text[t]) {
            p += 1;
            t += 1;
            continue;
        } else if p < pat.len() && pat[p].is('*') {
            star_p = Some(p);
            match_t = t;
            p += 1;
            continue;
        }
        match star_p {
            Some(sp) => {
                p = sp + 1;
                match_t += 1;
                t = match_t;
            }
            None => return false,
        }
    }
    while p < pat.len() && pat[p].is('*') {
        p += 1;
    }
    p == pat.len()
}

/// `matchAnchoredSegments`: multi-segment patterns with '**', by linear DP.
fn match_anchored_segments(pat_segs: &[String], path_segs: &[String]) -> bool {
    let m = path_segs.len();
    let mut dp = vec![false; m + 1];
    dp[0] = true;
    for (i, p_seg) in pat_segs.iter().enumerate() {
        if p_seg == "**" {
            // A trailing 'foo/**' matches everything inside 'foo/' (at least one
            // child segment) without locking 'foo' itself, so '!foo/keep' still
            // works inside 'foo/'.
            if pat_segs.len() > 1 && i == pat_segs.len() - 1 {
                let mut next = vec![false; m + 1];
                for j in 1..=m {
                    if dp[j - 1] || next[j - 1] {
                        next[j] = true;
                    }
                }
                dp = next;
            } else {
                for j in 1..=m {
                    if dp[j - 1] {
                        dp[j] = true;
                    }
                }
            }
        } else {
            let mut next = vec![false; m + 1];
            for j in 1..=m {
                if dp[j - 1] && match_glob_segment(p_seg, &path_segs[j - 1]) {
                    next[j] = true;
                }
            }
            dp = next;
        }
    }
    dp[m]
}

#[cfg(test)]
mod tests {
    //! ignore_test.go.
    use super::*;

    fn check(r: &Rules, cases: &[(&str, bool, bool)]) {
        for &(path, is_dir, want) in cases {
            assert_eq!(r.ignored(path, is_dir), want, "ignored({path:?}, is_dir={is_dir})");
        }
    }

    #[test]
    fn parse_wildcards_escapes_and_bom() {
        let raw = String::from("\u{feff}")
            + &[
                "# Comment line",
                "   ",
                r"\#literal-hash.md",
                r"\!literal-bang.md",
                r"trailing-space\   ",
                r"literal\*star.txt",
                r"literal\?q.txt",
                "10-笔记/",
                "全景图.canvas",
                "/Home.md",
                "_studio/shadow-play/",
                "*.pyc",
                "draft-?.txt",
                "报告?.md",
            ]
            .join("\r\n");
        let r = parse(&raw);
        assert!(!r.empty());
        check(
            &r,
            &[
                ("#literal-hash.md", false, true),
                ("!literal-bang.md", false, true),
                ("trailing-space ", false, true),
                ("trailing-space", false, false),
                ("literal*star.txt", false, true),
                ("literalXstar.txt", false, false),
                ("literal?q.txt", false, true),
                ("literalXq.txt", false, false),
                ("10-笔记", true, true),
                ("10-笔记/daily.md", false, true),
                ("10-笔记", false, false),
                ("全景图.canvas", false, true),
                ("Home.md", false, true),
                ("nested/Home.md", false, false),
                ("_studio/shadow-play", true, true),
                ("_studio/shadow-play/src/main.ts", false, true),
                ("_studio/courses/index.html", false, false),
                ("a/b/mod.pyc", false, true),
                ("draft-1.txt", false, true),
                ("draft-12.txt", false, false),
                ("报告一.md", false, true),
                ("报告一二.md", false, false),
            ],
        );
    }

    #[test]
    fn double_star_negation_and_parent_dir_lock() {
        let r = parse(
            &[
                "**/generated/*.pb.go",
                "a/**/b",
                "logs/**",
                "!logs/keep.log",
                "build/*",
                "!build/keep.txt",
                "locked_dir/",
                "!locked_dir/unignorable.txt",
                "reopened_dir/",
                "!reopened_dir/",
                "reopened_dir/*.tmp",
            ]
            .join("\n"),
        );
        check(
            &r,
            &[
                ("generated/foo.pb.go", false, true),
                ("pkg/v1/generated/foo.pb.go", false, true),
                ("pkg/v1/generated/foo.go", false, false),
                ("a/b", false, true),
                ("a/x/y/z/b", false, true),
                ("a/x/c", false, false),
                ("logs/2026/app.log", false, true),
                ("logs/keep.log", false, false),
                ("build/temp.bin", false, true),
                ("build/keep.txt", false, false),
                // locked_dir/ is ignored and never un-ignored at its own level:
                // !locked_dir/unignorable.txt stays ignored, as .gitignore has it.
                ("locked_dir", true, true),
                ("locked_dir/unignorable.txt", false, true),
                // reopened_dir/ was un-ignored at its own level by !reopened_dir/.
                ("reopened_dir", true, false),
                ("reopened_dir/keep.go", false, false),
                ("reopened_dir/cache.tmp", false, true),
            ],
        );
    }

    #[test]
    fn windows_backslashes_traversal_and_linear_time() {
        let r = parse(&format!("{DEFAULT_TEMPLATE}\n{}b\n", "*a".repeat(30)));
        assert!(r.ignored(r".\node_modules\pkg\index.js", false));
        assert!(r.ignored(r"packages\web\dist\app.min.js", false));
        assert!(!r.ignored(r"..\outside\node_modules\x.js", false), "paths escaping the workspace must not match");
        assert!(!r.ignored("", false) && !r.ignored(".", true) && !Rules::default().ignored("node_modules", true));
        let start = std::time::Instant::now();
        assert!(!r.ignored(&format!("{}c", "a".repeat(200)), false));
        assert!(start.elapsed() < std::time::Duration::from_millis(100), "took {:?}", start.elapsed());
    }

    #[test]
    fn load_fail_open_cache_and_multi_dir_merge() {
        let proj = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (pd, wd) = (proj.path().to_str().unwrap(), work.path().to_str().unwrap());
        assert!(!has_rules(pd), "no file");
        let proj_ignore = proj.path().join(FILE_NAME);
        std::fs::write(&proj_ignore, "a".repeat(MAX_BYTES as usize + 128)).unwrap();
        assert!(!has_rules(pd) && load(&[pd]).empty(), "oversized fails open");
        assert!(!load(&[pd]).ignored("anything", false));

        std::fs::write(&proj_ignore, "dist/\n*.generated.go\nshared_dir/\n").unwrap();
        let work_ignore = work.path().join(FILE_NAME);
        std::fs::write(&work_ignore, "!keep.generated.go\n!shared_dir/\nlocal_only/\n").unwrap();
        assert!(has_rules(pd) && has_rules(wd));

        let merged = load(&["", pd, wd, pd]);
        assert!(merged.ignored("dist/bundle.js", false));
        assert!(merged.ignored("pkg/foo.generated.go", false));
        assert!(!merged.ignored("pkg/keep.generated.go", false));
        assert!(!merged.ignored("shared_dir/file.go", false));
        assert!(merged.ignored("local_only/secret.txt", false));

        std::thread::sleep(std::time::Duration::from_millis(5));
        std::fs::write(&work_ignore, "extra_ignored.txt\n").unwrap();
        let updated = load(&[wd]);
        assert!(!updated.ignored("local_only/secret.txt", false), "stale rule survived the cache");
        assert!(updated.ignored("extra_ignored.txt", false));
    }

    #[test]
    fn ignored_normalizes_dot_dot() {
        let r = parse(".env\nsecrets/\n");
        assert!(r.ignored("sub/../.env", false));
        assert!(r.ignored("a/b/../../secrets/key.pem", false));
        assert!(!r.ignored("../.env", false));
    }

    #[test]
    fn case_insensitive_lowers_rules_and_paths() {
        let r = parse_content("Build/\n**/Secret.TXT\n", true);
        assert!(r.ignored("BUILD/x", false));
        assert!(r.ignored("a/secret.txt", false));
        assert!(!parse_content("Build/\n", false).ignored("build/x", false));
    }
}
