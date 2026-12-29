//! search.go: batch_search, and the workspace helpers the other tools
//! share (containment, walking, binary sniffing, git's read-only gate).

use std::sync::Arc;

use regex::Regex;

use super::gojson::{self, At, Val};
use super::slim::{fit_sections_with_slim, slice_head};
use super::{Env, gore};
use crate::agyignore::{self, Rules};
use crate::gopath;

const MAX_BATCH_QUERIES: usize = 20;
const MAX_CONTEXT_LINES: i64 = 10;
const DEFAULT_CTX_LINES: i64 = 1;
const DEFAULT_MAX_HITS: i64 = 30;
const MAX_SEARCH_HITS: i64 = 200;
pub(crate) const MAX_WALK_FILES: usize = 10000;
const MAX_SEARCH_FILE_B: u64 = 4 << 20;
const BINARY_PROBE_BYTES: usize = 8192;

pub(crate) fn default_noisy_dir(name: &str) -> bool {
    matches!(
        name,
        "node_modules"
            | ".git"
            | ".hg"
            | ".svn"
            | "dist"
            | "build"
            | "target"
            | "coverage"
            | "__pycache__"
            | ".venv"
            | ".next"
    )
}

/// `SearchQuery`: one query of a batch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchQuery {
    pub r#type: String,
    pub pattern: String,
    pub path: String,
    pub glob: String,
    pub case_sensitive: bool,
    pub context_lines: i64,
    pub max_results: i64,
    pub output_mode: String,
    /// context_lines was given (0 then means 0, not the default 1).
    pub context_lines_explicit: bool,
}

impl SearchQuery {
    /// `UnmarshalJSON`: snake_case or camelCase keys.
    fn from_val(v: &Val) -> Result<SearchQuery, String> {
        let m = gojson::raw_map(v)?;
        let field = |k: &str, e: String| format!("field {}: {e}", aide_base::goquote::quote(k));
        let get_str = |keys: &[&str]| -> Result<String, String> {
            match gojson::pick(m, keys) {
                Some((k, v)) => gojson::string(v, At::Top).map(Option::unwrap_or_default).map_err(|e| field(k, e)),
                None => Ok(String::new()),
            }
        };
        let mut q = SearchQuery {
            r#type: get_str(&["type"])?,
            pattern: get_str(&["pattern"])?,
            path: get_str(&["path"])?,
            glob: get_str(&["glob"])?,
            output_mode: get_str(&["output_mode", "outputMode"])?,
            ..Default::default()
        };
        if let Some((k, v)) = gojson::pick(m, &["case_sensitive", "caseSensitive"]) {
            q.case_sensitive = gojson::boolean(v, At::Top).map_err(|e| field(k, e))?.unwrap_or_default();
        }
        if let Some((k, v)) = gojson::pick(m, &["context_lines", "contextLines"]) {
            q.context_lines = gojson::int(v, At::Top).map_err(|e| field(k, e))?.unwrap_or_default();
            q.context_lines_explicit = true;
        }
        if let Some((k, v)) = gojson::pick(m, &["max_results", "maxResults"]) {
            q.max_results = gojson::int(v, At::Top).map_err(|e| field(k, e))?.unwrap_or_default();
        }
        Ok(q)
    }
}

/// `BatchSearchInput`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatchSearchInput {
    pub queries: Vec<SearchQuery>,
}

impl BatchSearchInput {
    /// Go's `json.Unmarshal` into a BatchSearchInput: queries as an array,
    /// or a string holding one.
    pub fn from_json(data: &[u8]) -> Result<BatchSearchInput, String> {
        let v = gojson::parse(data)?;
        let members = match &v {
            Val::Null => &[][..],
            Val::Obj(m) => m,
            v => {
                return Err(gojson::type_error(
                    gojson::kind(v),
                    At::Top,
                    "struct { Queries jsontext.Value \"json:\\\"queries\\\"\" }",
                ));
            }
        };
        let raw = members.iter().rev().find(|(k, _)| gojson::field_name_matches(k, "queries")).map(|(_, v)| v);
        let Some(raw) = raw.filter(|v| **v != Val::Null) else { return Ok(BatchSearchInput::default()) };
        let queries = match raw {
            Val::Str(s) => queries_from(&gojson::parse(s.as_bytes())?)?,
            v => queries_from(v)?,
        };
        Ok(BatchSearchInput { queries })
    }
}

fn queries_from(v: &Val) -> Result<Vec<SearchQuery>, String> {
    match v {
        Val::Null => Ok(Vec::new()),
        Val::Arr(items) => {
            let mut out = Vec::with_capacity(items.len());
            let mut first_err = None;
            for it in items {
                match SearchQuery::from_val(it) {
                    Ok(q) => out.push(q),
                    Err(e) => {
                        first_err.get_or_insert(e);
                        out.push(SearchQuery::default());
                    }
                }
            }
            first_err.map_or(Ok(out), Err)
        }
        v => Err(gojson::type_error(gojson::kind(v), At::Top, "[]agytools.SearchQuery")),
    }
}

#[derive(Default)]
struct Outcome {
    section: String,
    explicit_ignore: String,
    err: Option<String>,
}

/// `BatchSearch`: 1..20 independent text, regex, glob, fuzzy or read-only
/// git queries, run at once inside env.work_dir, their answers
/// water-filled within [`super::MAX_INLINE_BYTES`].
pub fn batch_search(env: &Env, mut in_: BatchSearchInput) -> Result<String, String> {
    if in_.queries.is_empty() {
        return Err("batch_search: 'queries' must contain at least 1 query".into());
    }
    if in_.queries.len() > MAX_BATCH_QUERIES {
        return Err(format!(
            "batch_search: 'queries' supports at most {MAX_BATCH_QUERIES} queries per call (got {})",
            in_.queries.len()
        ));
    }
    let work_root = resolve_work_root(&env.work_dir).map_err(|e| format!("batch_search: {e}"))?;
    let rules = agyignore::load(&[&env.project_dir, &work_root]);

    // Types, git's safety and containment, checked before anything runs.
    for (i, q) in in_.queries.iter_mut().enumerate() {
        let mut q_type = go_lower(q.r#type.trim());
        if q_type.is_empty() {
            q_type = "text".into();
            q.r#type = "text".into();
        }
        if !matches!(q_type.as_str(), "text" | "regex" | "glob" | "fuzzy" | "git") {
            return Err(format!(
                "batch_search: query #{} has unsupported type {} (expected text, regex, glob, fuzzy, or git)",
                i + 1,
                aide_base::goquote::quote(&q.r#type)
            ));
        }
        if q.pattern.trim().is_empty() && q_type != "glob" {
            return Err(format!("batch_search: query #{} pattern must be non-empty", i + 1));
        }
        if !q.output_mode.is_empty() && !matches!(q.output_mode.as_str(), "content" | "files_with_matches" | "count") {
            return Err(format!(
                "batch_search: query #{} invalid output_mode {}",
                i + 1,
                aide_base::goquote::quote(&q.output_mode)
            ));
        }
        if !q.path.trim().is_empty() {
            resolve_contained_path(&work_root, &q.path).map_err(|e| format!("batch_search: query #{}: {e}", i + 1))?;
        }
        if q_type == "git" {
            validate_readonly_git_args(&work_root, &q.pattern)
                .map_err(|e| format!("batch_search: query #{}: {e}", i + 1))?;
        }
    }

    let outcomes: Vec<Outcome> = std::thread::scope(|s| {
        let handles: Vec<_> = in_
            .queries
            .iter()
            .enumerate()
            .map(|(i, q)| {
                let (work_root, rules) = (&work_root, &rules);
                s.spawn(move || execute_single_query(work_root, rules, i, q))
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|p| std::panic::resume_unwind(p))).collect()
    });

    let mut sections = Vec::with_capacity(outcomes.len());
    let mut seen = std::collections::HashSet::new();
    for out in outcomes {
        if let Some(e) = out.err {
            return Err(e);
        }
        if !out.explicit_ignore.is_empty() && seen.insert(out.explicit_ignore.clone()) {
            env.explicit_ignore(&out.explicit_ignore, "batch_search");
        }
        sections.push(out.section);
    }
    Ok(fit_sections_with_slim(&sections, &env.spill_dir, "batch_search"))
}

fn execute_single_query(work_root: &str, rules: &Arc<Rules>, idx: usize, q: &SearchQuery) -> Outcome {
    let fail = |e: String| Outcome { err: Some(e), ..Default::default() };
    let q_type = go_lower(q.r#type.trim());
    let max_res = match q.max_results {
        n if n <= 0 => DEFAULT_MAX_HITS,
        n if n > MAX_SEARCH_HITS => MAX_SEARCH_HITS,
        n => n,
    } as usize;
    let mut ctx_lines = q.context_lines;
    if !q.context_lines_explicit && ctx_lines == 0 {
        ctx_lines = DEFAULT_CTX_LINES;
    }
    let ctx_lines = ctx_lines.clamp(0, MAX_CONTEXT_LINES) as usize;
    let mode = if q.output_mode.is_empty() { "content" } else { q.output_mode.as_str() };

    let mut header = format!("### Query #{} [{q_type}] {}", idx + 1, aide_base::goquote::quote(&q.pattern));
    if !q.path.trim().is_empty() {
        header += &format!(" (path: {})", q.path.trim());
    }

    let mut search_abs = work_root.to_string();
    let mut rel_target = String::new();
    let mut explicit_ignored = String::new();
    let mut explicit_allow = String::new();
    if !q.path.trim().is_empty() {
        match resolve_contained_path(work_root, &q.path) {
            Ok((abs, rel)) => (search_abs, rel_target) = (abs, rel),
            Err(e) => return fail(e),
        }
        let Ok(st) = std::fs::metadata(&search_abs) else {
            return Outcome { section: format!("{header}\n(path not found: {rel_target})"), ..Default::default() };
        };
        if !rel_target.is_empty() && rel_target != "." {
            if rules.ignored(&rel_target, st.is_dir()) {
                explicit_ignored = rel_target.clone();
                explicit_allow = rel_target.clone();
            } else if is_default_noisy_path(&rel_target) {
                explicit_allow = rel_target.clone();
            }
        }
    }
    let trace = if explicit_ignored.is_empty() {
        String::new()
    } else {
        format!("[.antigravityignore explicit access: {explicit_ignored}]\n")
    };
    let done = |section: String| Outcome { section, explicit_ignore: explicit_ignored.clone(), err: None };

    if q_type == "git" {
        return match run_readonly_git_query(work_root, &search_abs, &q.pattern) {
            Ok(out) => done(format!("{header}\n{trace}{out}")),
            Err(e) => fail(e),
        };
    }

    let glob_filter = if q.glob.trim().is_empty() {
        None
    } else {
        match compile_glob_regex(&q.glob) {
            Ok(re) => Some(re),
            Err(e) => {
                return fail(format!(
                    "batch_search: query #{} invalid glob {}: {e}",
                    idx + 1,
                    aide_base::goquote::quote(&q.glob)
                ));
            }
        }
    };
    let (files, walk_trunc) =
        collect_candidate_files(work_root, &search_abs, rules, &explicit_allow, glob_filter.as_ref());

    match q_type.as_str() {
        "glob" => {
            let pat = match q.pattern.trim() {
                "" => "**/*",
                p => p,
            };
            let re = match compile_glob_regex(pat) {
                Ok(re) => re,
                Err(e) => {
                    return fail(format!(
                        "batch_search: query #{} invalid glob pattern {}: {e}",
                        idx + 1,
                        aide_base::goquote::quote(pat)
                    ));
                }
            };
            let mut matched = Vec::new();
            let target_prefix = format!("{rel_target}/");
            for rel in &files {
                if !rel_target.is_empty()
                    && rel_target != "."
                    && let Some(inner) = rel.strip_prefix(&target_prefix)
                    && (re.is_match(inner) || re.is_match(rel))
                {
                    // Matched relative to the workspace or to query.path.
                    matched.push(rel.clone());
                    continue;
                }
                if re.is_match(rel) || (!pat.contains('/') && re.is_match(&gopath::base(rel))) {
                    matched.push(rel.clone());
                }
            }
            done(format_path_list_outcome(&header, &trace, &matched, max_res, mode, walk_trunc))
        }
        "fuzzy" => {
            let (shown, total) = rank_fuzzy_paths(&q.pattern, &files, max_res);
            done(format_fuzzy_outcome(&header, &trace, &shown, total, mode, walk_trunc))
        }
        "text" | "regex" => {
            let line_re = if q_type == "regex" {
                let expr = if q.case_sensitive { q.pattern.clone() } else { format!("(?i){}", q.pattern) };
                match gore::compile(&expr) {
                    Ok(re) => Some(re),
                    Err(e) => {
                        return fail(format!(
                            "batch_search: query #{} invalid regex {}: {e}",
                            idx + 1,
                            aide_base::goquote::quote(&q.pattern)
                        ));
                    }
                }
            } else {
                None
            };
            let c = ContentSearch { work_root, q, line_re: line_re.as_ref(), ctx_lines, max_res, mode };
            done(c.run(&files, &header, &trace, walk_trunc))
        }
        _ => Outcome { section: format!("{header}\n(no matches)"), ..Default::default() },
    }
}

fn format_path_list_outcome(
    header: &str,
    trace: &str,
    matched: &[String],
    max_res: usize,
    mode: &str,
    walk_trunc: bool,
) -> String {
    let total = matched.len();
    if mode == "count" {
        return format!("{header}\n{trace}{total} matching file(s)");
    }
    if total == 0 {
        return format!("{header}\n{trace}(no matching files)");
    }
    let shown = &matched[..total.min(max_res)];
    let mut b = format!("{header}\n{trace}{}", shown.join("\n"));
    if total > shown.len() {
        b += &format!("\n... ({} of {total} matching files shown)", shown.len());
    } else if walk_trunc {
        b += &format!("\n... (workspace scan capped at {MAX_WALK_FILES} files)");
    }
    b
}

fn format_fuzzy_outcome(
    header: &str,
    trace: &str,
    shown: &[String],
    total: usize,
    mode: &str,
    walk_trunc: bool,
) -> String {
    if mode == "count" {
        return format!("{header}\n{trace}{total} matching file(s)");
    }
    if shown.is_empty() {
        return format!("{header}\n{trace}(no fuzzy path matches)");
    }
    let mut b = format!("{header}\n{trace}{}", shown.join("\n"));
    if total > shown.len() {
        b += &format!("\n... ({} of {total} fuzzy matches shown)", shown.len());
    } else if walk_trunc {
        b += &format!("\n... (workspace scan capped at {MAX_WALK_FILES} files)");
    }
    b
}

struct ContentSearch<'a> {
    work_root: &'a str,
    q: &'a SearchQuery,
    line_re: Option<&'a Regex>,
    ctx_lines: usize,
    max_res: usize,
    mode: &'a str,
}

impl ContentSearch<'_> {
    fn run(&self, files: &[String], header: &str, trace: &str, walk_trunc: bool) -> String {
        let needle = &self.q.pattern;
        let needle_lower = go_lower(needle);
        let mut blocks: Vec<String> = Vec::new();
        let mut matched_files: Vec<String> = Vec::new();
        let (mut total_hits, mut shown_hits) = (0usize, 0usize);
        for rel in files {
            let abs = gopath::join(&[self.work_root, &gopath::from_slash(rel)]);
            let Some(data) = read_searchable_file(&abs) else { continue };
            let text = go_string(&data).replace("\r\n", "\n");
            let lines: Vec<&str> = text.split('\n').collect();
            let hits: Vec<usize> = lines
                .iter()
                .enumerate()
                .filter(|(_, line)| match self.line_re {
                    Some(re) => re.is_match(line),
                    None if self.q.case_sensitive => line.contains(needle.as_str()),
                    None => contains_case_insensitive(line, &needle_lower),
                })
                .map(|(i, _)| i)
                .collect();
            if hits.is_empty() {
                continue;
            }
            total_hits += hits.len();
            matched_files.push(format!("{rel} ({})", hits.len()));
            if self.mode != "content" || shown_hits >= self.max_res {
                continue;
            }
            // Context windows that do not overlap, up to the hits left.
            let mut file_lines = vec![format!("{rel}:")];
            let mut last_printed: isize = -2;
            let hit_set: std::collections::HashSet<usize> = hits.iter().copied().collect();
            for &h in &hits {
                if shown_hits >= self.max_res {
                    break;
                }
                shown_hits += 1;
                let from = h.saturating_sub(self.ctx_lines);
                let to = (lines.len() - 1).min(h + self.ctx_lines);
                if last_printed >= 0 && from as isize > last_printed + 1 {
                    file_lines.push("  --".into());
                }
                let start = (from as isize).max(last_printed + 1) as usize;
                for (k, line) in lines.iter().enumerate().take(to + 1).skip(start) {
                    let sep = if hit_set.contains(&k) { ':' } else { '-' };
                    let line_text =
                        if line.len() > 240 { format!("{}...", slice_head(line, 237)) } else { line.to_string() };
                    file_lines.push(format!("  {}{sep} {line_text}", k + 1));
                    last_printed = k as isize;
                }
            }
            blocks.push(file_lines.join("\n"));
        }
        match self.mode {
            "count" => format!("{header}\n{trace}{total_hits} match(es) across {} file(s)", matched_files.len()),
            "files_with_matches" => {
                if matched_files.is_empty() {
                    return format!("{header}\n{trace}(no matches)");
                }
                let shown = &matched_files[..matched_files.len().min(self.max_res)];
                let mut out = format!("{header}\n{trace}{}", shown.join("\n"));
                if matched_files.len() > shown.len() {
                    out += &format!(
                        "\n... ({} of {} matching files shown; {total_hits} total matches)",
                        shown.len(),
                        matched_files.len()
                    );
                }
                out
            }
            _ => {
                if blocks.is_empty() {
                    return format!("{header}\n{trace}(no matches)");
                }
                let mut out = format!("{header}\n{trace}{}", blocks.join("\n"));
                if total_hits > shown_hits {
                    out += &format!(
                        "\n... ({shown_hits} of {total_hits} matches shown across {} files)",
                        matched_files.len()
                    );
                } else if walk_trunc {
                    out += &format!("\n... (workspace scan capped at {MAX_WALK_FILES} files)");
                }
                out
            }
        }
    }
}

/// Go's `strings.ToLower`.
pub(crate) fn go_lower(s: &str) -> String {
    s.chars().map(aide_base::unicode::to_lower).collect()
}

/// Go's `string(b)` as it reaches the tools' JSON answers: each byte that
/// is not UTF-8 one U+FFFD.
pub(crate) fn go_string(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => {
            let mut out = String::with_capacity(b.len());
            let mut rest = b;
            while !rest.is_empty() {
                match std::str::from_utf8(rest) {
                    Ok(s) => {
                        out.push_str(s);
                        break;
                    }
                    Err(e) => {
                        let ok = e.valid_up_to();
                        out.push_str(std::str::from_utf8(&rest[..ok]).unwrap_or_default());
                        out.push('\u{fffd}');
                        rest = &rest[ok + 1..];
                    }
                }
            }
            out
        }
    }
}

fn contains_case_insensitive(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let (h, n) = (haystack.as_bytes(), needle_lower.as_bytes());
        return h.len() >= n.len()
            && h.windows(n.len()).any(|w| w.iter().zip(n).all(|(a, b)| a.to_ascii_lowercase() == *b));
    }
    go_lower(haystack).contains(needle_lower)
}

fn read_searchable_file(abs: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    let f = std::fs::File::open(abs).ok()?;
    let st = f.metadata().ok()?;
    if !st.is_file() || st.len() > MAX_SEARCH_FILE_B {
        return None;
    }
    if st.len() == 0 {
        return Some(Vec::new());
    }
    let mut data = Vec::new();
    f.take(MAX_SEARCH_FILE_B + 1).read_to_end(&mut data).ok()?;
    if data.len() as u64 > MAX_SEARCH_FILE_B || is_binary_bytes(&data) || !detect_utf16_bom(&data).is_empty() {
        return None;
    }
    Some(data)
}

/// `isBinaryBytes`: a NUL, or more than 10% control bytes, in the first
/// 8 KiB.
pub(crate) fn is_binary_bytes(b: &[u8]) -> bool {
    let sample = &b[..b.len().min(BINARY_PROBE_BYTES)];
    if sample.is_empty() {
        return false;
    }
    let mut ctrl = 0;
    for &c in sample {
        if c == 0 {
            return true;
        }
        if (c < 0x20 && !matches!(c, b'\t' | b'\n' | b'\r' | 0x0c)) || c == 0x7f {
            ctrl += 1;
        }
    }
    ctrl * 10 > sample.len()
}

pub(crate) fn is_default_noisy_path(rel: &str) -> bool {
    rel.split('/').any(default_noisy_dir)
}

pub(crate) fn is_under_allowed_explicit_prefix(rel: &str, allow: &str) -> bool {
    !allow.is_empty() && (rel == allow || rel.strip_prefix(allow).is_some_and(|r| r.starts_with('/')))
}

/// What `filepath.WalkDir` tells of an entry.
pub(crate) struct Entry<'a> {
    pub(crate) path: &'a str,
    pub(crate) name: &'a str,
    pub(crate) is_dir: bool,
    pub(crate) is_symlink: bool,
    pub(crate) is_regular: bool,
}

pub(crate) enum Walk {
    Continue,
    SkipDir,
    Stop,
}

/// `filepath.WalkDir` from root, in lexical order, links not followed; a
/// directory that cannot be read is passed by.
pub(crate) fn walk_dir(root: &str, f: &mut dyn FnMut(&Entry<'_>) -> Walk) {
    let Ok(md) = std::fs::symlink_metadata(root) else { return };
    let name = gopath::base(root);
    let t = md.file_type();
    let root_entry =
        Entry { path: root, name: &name, is_dir: t.is_dir(), is_symlink: t.is_symlink(), is_regular: t.is_file() };
    if let Walk::Continue = f(&root_entry)
        && root_entry.is_dir
    {
        walk_children(&root_entry, f);
    }
}

/// false: stop.
fn walk_children(e: &Entry<'_>, f: &mut dyn FnMut(&Entry<'_>) -> Walk) -> bool {
    let Ok(rd) = std::fs::read_dir(e.path) else { return true };
    let mut ents: Vec<(std::ffi::OsString, std::fs::FileType)> =
        rd.flatten().filter_map(|d| d.file_type().ok().map(|t| (d.file_name(), t))).collect();
    ents.sort_by(|a, b| a.0.as_encoded_bytes().cmp(b.0.as_encoded_bytes()));
    for (name, t) in ents {
        let name = name.to_string_lossy();
        let path = gopath::join(&[e.path, &name]);
        let child =
            Entry { path: &path, name: &name, is_dir: t.is_dir(), is_symlink: t.is_symlink(), is_regular: t.is_file() };
        match f(&child) {
            Walk::Stop => return false,
            Walk::SkipDir if child.is_dir => {}
            Walk::SkipDir => break,
            Walk::Continue if child.is_dir => {
                if !walk_children(&child, f) {
                    return false;
                }
            }
            Walk::Continue => {}
        }
    }
    true
}

fn collect_candidate_files(
    work_root: &str,
    start: &str,
    rules: &Rules,
    explicit_allow: &str,
    glob_filter: Option<&Regex>,
) -> (Vec<String>, bool) {
    let Ok(st) = std::fs::symlink_metadata(start) else { return (Vec::new(), false) };
    let glob_ok = |rel: &str, name: &str| glob_filter.is_none_or(|g| g.is_match(rel) || g.is_match(name));
    if st.file_type().is_symlink() {
        return (Vec::new(), false);
    }
    if st.is_file() {
        let Ok(rel) = gopath::rel(work_root, start) else { return (Vec::new(), false) };
        let rel = gopath::to_slash(&rel);
        if is_git_internal_path(&rel)
            || (!is_under_allowed_explicit_prefix(&rel, explicit_allow) && rules.ignored(&rel, false))
            || !glob_ok(&rel, &gopath::base(&rel))
        {
            return (Vec::new(), false);
        }
        return (vec![rel], false);
    }
    if !st.is_dir() {
        return (Vec::new(), false);
    }
    let mut files = Vec::new();
    let mut truncated = false;
    walk_dir(start, &mut |e| {
        if e.is_symlink {
            return Walk::Continue;
        }
        let Ok(rel) = gopath::rel(work_root, e.path) else { return Walk::Continue };
        let rel = gopath::to_slash(&rel);
        if rel == "." {
            return Walk::Continue;
        }
        let allowed = is_under_allowed_explicit_prefix(&rel, explicit_allow);
        if e.is_dir {
            if matches!(e.name, ".git" | ".hg" | ".svn") {
                return Walk::SkipDir;
            }
            if !allowed && (default_noisy_dir(e.name) || rules.ignored(&rel, true)) {
                return Walk::SkipDir;
            }
            return Walk::Continue;
        }
        if !e.is_regular || (!allowed && rules.ignored(&rel, false)) || !glob_ok(&rel, e.name) {
            return Walk::Continue;
        }
        if files.len() >= MAX_WALK_FILES {
            truncated = true;
            return Walk::Stop;
        }
        files.push(rel);
        Walk::Continue
    });
    files.sort();
    (files, truncated)
}

/// `compileGlobRegex`: '**', '*', '?', '{a,b}' and '[abc]'.
pub(crate) fn compile_glob_regex(pattern: &str) -> Result<Regex, String> {
    let mut norm = pattern.replace('\\', "/").trim().to_string();
    if let Some(rest) = norm.strip_prefix("./") {
        norm = rest.to_string();
    }
    while norm.contains("***") {
        norm = norm.replace("***", "**");
    }
    while norm.contains("**/**/") {
        norm = norm.replace("**/**/", "**/");
    }
    gore::compile(&format!("^{}$", compile_glob_body(&norm)))
}

fn compile_glob_body(norm: &str) -> String {
    let b = norm.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'*' => {
                if i + 1 < b.len() && b[i + 1] == b'*' {
                    if i + 2 < b.len() && b[i + 2] == b'/' {
                        out.extend_from_slice(b"(?:.*/)?");
                        i += 3;
                    } else {
                        out.extend_from_slice(b".*");
                        i += 2;
                    }
                } else {
                    out.extend_from_slice(b"[^/]*");
                    i += 1;
                }
            }
            b'?' => {
                out.extend_from_slice(b"[^/]");
                i += 1;
            }
            b'[' => match find_closing_bracket(b, i) {
                None => {
                    out.extend_from_slice(b"\\[");
                    i += 1;
                }
                Some(close) => {
                    let mut inner = &norm[i + 1..close];
                    let neg = inner.starts_with('!') || inner.starts_with('^');
                    if neg {
                        inner = &inner[1..];
                    }
                    let inner = inner.replace('\\', "\\\\");
                    out.extend_from_slice(if neg { format!("[^/{inner}]") } else { format!("[{inner}]") }.as_bytes());
                    i = close + 1;
                }
            },
            b'{' => match find_closing_brace(b, i) {
                None => {
                    out.extend_from_slice(b"\\{");
                    i += 1;
                }
                Some(close) => {
                    let sub: Vec<String> =
                        split_brace_alts(&norm[i + 1..close]).into_iter().map(compile_glob_body).collect();
                    out.extend_from_slice(format!("(?:{})", sub.join("|")).as_bytes());
                    i = close + 1;
                }
            },
            c => {
                if b".+^$()|\\".contains(&c) {
                    out.push(b'\\');
                }
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

fn find_closing_bracket(s: &[u8], open: usize) -> Option<usize> {
    let mut i = open + 1;
    if i < s.len() && (s[i] == b'!' || s[i] == b'^') {
        i += 1;
    }
    if i < s.len() && s[i] == b']' {
        i += 1;
    }
    (i..s.len()).find(|&j| s[j] == b']')
}

fn find_closing_brace(s: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0;
    let mut i = open;
    while i < s.len() {
        if s[i] == b'['
            && let Some(c) = find_closing_bracket(s, i)
        {
            i = c + 1;
            continue;
        }
        match s[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn split_brace_alts(inner: &str) -> Vec<&str> {
    let s = inner.as_bytes();
    let mut parts = Vec::new();
    let (mut depth, mut start, mut i) = (0i32, 0usize, 0usize);
    while i < s.len() {
        if s[i] == b'['
            && let Some(c) = find_closing_bracket(s, i)
        {
            i = c + 1;
            continue;
        }
        match s[i] {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            b',' if depth == 0 => {
                parts.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&inner[start..]);
    parts
}

// --- Fuzzy path matcher (ported from agy-fast/src/utils/fuzzy-match.ts) ---

fn subsequence_cost(needle: &str, haystack: &str) -> Option<i64> {
    if needle.is_empty() {
        return Some(1 << 30);
    }
    let h: Vec<char> = go_lower(haystack).chars().collect();
    let n: Vec<char> = go_lower(needle).chars().collect();
    if n.len() > h.len() {
        return None;
    }
    if let Some(idx) = (0..=h.len() - n.len()).find(|&s| h[s..s + n.len()] == n[..]) {
        if idx == 0 {
            return Some(-100);
        }
        return Some(-60 + 25.min(idx as i64));
    }
    let mut cursor = 0;
    let (mut first, mut last): (Option<usize>, usize) = (None, 0);
    for &ch in &n {
        while cursor < h.len() && h[cursor] != ch {
            cursor += 1;
        }
        if cursor == h.len() {
            return None;
        }
        first.get_or_insert(cursor);
        last = cursor;
        cursor += 1;
    }
    let first = first.unwrap_or(0);
    let mut cost = 0.max(last as i64 - first as i64 + 1 - n.len() as i64);
    if first == 0 {
        cost -= 20;
    }
    Some(cost)
}

fn score_subsequence(query: &str, target: &str) -> i64 {
    match subsequence_cost(query, target) {
        Some(cost) => 1.max(1000 - cost),
        None => -1,
    }
}

/// Go's `strings.EqualFold`, by simple case folding.
fn equal_fold(a: &str, b: &str) -> bool {
    let up = |c: char| {
        let mut u = c.to_uppercase();
        match (u.next(), u.next()) {
            (Some(x), None) => x,
            _ => c,
        }
    };
    a.chars().count() == b.chars().count()
        && a.chars().zip(b.chars()).all(|(x, y)| {
            x == y || aide_base::unicode::to_lower(x) == aide_base::unicode::to_lower(y) || up(x) == up(y)
        })
}

fn fuzzy_score_path(query: &str, candidate: &str) -> i64 {
    let trimmed = query.replace('\\', "/");
    let trimmed = trimmed.trim();
    if trimmed.is_empty() {
        return -1;
    }
    let basename = candidate.rsplit('/').next().unwrap_or(candidate);
    let mut total = 0;
    for tok in trimmed.split_whitespace() {
        let full = score_subsequence(tok, candidate);
        if full < 0 {
            return -1;
        }
        let base = if tok.contains('/') { -1 } else { score_subsequence(tok, basename) };
        total += if base >= 0 { full.max(base + 45) } else { full };
        if equal_fold(basename, tok) {
            total += 60;
        }
    }
    total
}

/// The paths shown (at most max) and how many matched.
fn rank_fuzzy_paths(query: &str, candidates: &[String], max: usize) -> (Vec<String>, usize) {
    let mut hits: Vec<(&String, i64)> =
        candidates.iter().filter_map(|c| Some((c, fuzzy_score_path(query, c))).filter(|(_, s)| *s >= 0)).collect();
    hits.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.len().cmp(&b.0.len())).then(a.0.cmp(b.0)));
    let total = hits.len();
    (hits.into_iter().take(max).map(|(p, _)| p.clone()).collect(), total)
}

// --- Strict read-only git validation and runner ---

fn readonly_git_subcommand(s: &str) -> bool {
    matches!(
        s,
        "status"
            | "diff"
            | "log"
            | "show"
            | "branch"
            | "rev-parse"
            | "ls-files"
            | "blame"
            | "shortlog"
            | "describe"
            | "tag"
            | "remote"
    )
}

fn contains_shell_metachars(raw: &str) -> Option<char> {
    let (mut in_single, mut in_double, mut escaped) = (false, false, false);
    for r in raw.chars() {
        if r == '\n' || r == '\r' || r == '\0' {
            return Some(r);
        }
        if escaped {
            escaped = false;
            continue;
        }
        if r == '\\' && !in_single {
            escaped = true;
            continue;
        }
        if r == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if r == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        // '`' and '$' even inside double quotes; shell operators outside quotes.
        if r == '`' || r == '$' {
            return Some(r);
        }
        if !in_single && !in_double && matches!(r, ';' | '|' | '&' | '<' | '>') {
            return Some(r);
        }
    }
    None
}

fn tokenize_git_args(input: &str) -> Result<Vec<String>, String> {
    if let Some(bad) = contains_shell_metachars(input) {
        return Err(format!("shell metacharacter {} is not allowed in read-only git query", gojson::quote_rune(bad)));
    }
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for r in input.chars() {
        if escaped {
            cur.push(r);
            escaped = false;
            continue;
        }
        if r == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if r == q {
                quote = None;
            } else {
                cur.push(r);
            }
            continue;
        }
        if r == '\'' || r == '"' {
            quote = Some(r);
            continue;
        }
        if r.is_whitespace() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.push(r);
    }
    if quote.is_some() {
        return Err("unterminated quote in git query".into());
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    Ok(tokens)
}

pub(crate) fn validate_readonly_git_args(work_root: &str, pattern: &str) -> Result<Vec<String>, String> {
    validate_readonly_git_args_in(work_root, work_root, pattern)
}

pub(crate) fn validate_readonly_git_args_in(
    work_root: &str,
    base_dir: &str,
    pattern: &str,
) -> Result<Vec<String>, String> {
    let mut tokens = tokenize_git_args(pattern.trim())?;
    if tokens.first().is_some_and(|t| t == "git") {
        tokens.remove(0);
    }
    if tokens.is_empty() {
        return Err("empty git query".into());
    }
    let subcmd = tokens.remove(0);
    if subcmd.starts_with('-') {
        return Err(format!(
            "git query must start with a read-only subcommand (got {})",
            aide_base::goquote::quote(&subcmd)
        ));
    }
    if !readonly_git_subcommand(&subcmd) {
        return Err(format!("git subcommand {} is not allowed (read-only only)", aide_base::goquote::quote(&subcmd)));
    }
    let mut clean_work = work_root.to_string();
    if !clean_work.is_empty() {
        let cw = aide_provider::clean_workspace(work_root);
        if !cw.is_empty() {
            clean_work = cw;
        }
    }
    let mut eff_base = base_dir.to_string();
    if eff_base.is_empty() {
        eff_base = clean_work.clone();
    } else if !clean_work.is_empty()
        && let Some(r) = aide_provider::resolve_path(&clean_work, &eff_base)
    {
        eff_base = r;
    }
    aide_provider::gitreadonly::validate_read_only_git(&clean_work, &eff_base, &subcmd, &tokens, false)?;
    let mut out = vec!["--no-pager".to_string(), subcmd];
    out.extend(tokens);
    Ok(out)
}

/// `sanitizedChildEnv`: this process's environment less Aide's tool
/// tokens and sockets.
pub(crate) fn sanitized_child_env() -> Vec<(String, String)> {
    sanitize_env(std::env::vars_os().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned())))
}

pub(crate) fn sanitize_env(vars: impl Iterator<Item = (String, String)>) -> Vec<(String, String)> {
    vars.filter(|(k, _)| {
        !matches!(
            k.to_uppercase().as_str(),
            "AIDE_TOOLS_TOKEN" | "AIDE_TOOLS_SOCKET" | "HERMESH_TOOLS_TOKEN" | "HERMESH_TOOLS_SOCKET"
        )
    })
    .collect()
}

fn run_readonly_git_query(work_root: &str, search_abs: &str, pattern: &str) -> Result<String, String> {
    let mut dir = search_abs.to_string();
    if !std::fs::metadata(&dir).is_ok_and(|m| m.is_dir()) {
        dir = gopath::dir(&dir);
    }
    if !is_path_inside_root(work_root, &dir) {
        dir = work_root.to_string();
    }
    let args = validate_readonly_git_args_in(work_root, &dir, pattern)?;
    let mut env = sanitized_child_env();
    for kv in [("GIT_TERMINAL_PROMPT", "0"), ("GIT_OPTIONAL_LOCKS", "0"), ("PAGER", "cat")] {
        env.push((kv.0.into(), kv.1.into()));
    }
    let run = super::verify::run_combined("git", &args, &dir, &env, std::time::Duration::from_secs(20), false);
    let text = run.output.trim_end_matches(['\r', '\n']);
    match run.err {
        Some(e) if !text.is_empty() => Ok(format!("ERROR ({e}):\n{text}")),
        Some(e) => Ok(format!("ERROR: {e}")),
        None if text.is_empty() => Ok("(empty output)".into()),
        None => Ok(text.to_string()),
    }
}

// --- Workspace containment shared by the tools ---

pub(crate) fn resolve_work_root(work_dir: &str) -> Result<String, String> {
    let mut raw = work_dir.trim().to_string();
    if raw.is_empty() {
        raw = std::env::current_dir()
            .map_err(|e| format!("getwd: {}", aide_base::gofile::errno_text(&e)))?
            .to_string_lossy()
            .into_owned();
    }
    let abs = gopath::abs(&raw)?;
    if let Err(e) = std::fs::metadata(&abs)
        && e.kind() == std::io::ErrorKind::NotFound
    {
        return Err(format!("workspace directory does not exist: {abs}"));
    }
    let clean = aide_provider::clean_workspace(&abs);
    Ok(if clean.is_empty() { abs } else { clean })
}

#[allow(dead_code)] // apply_edits' and quick_outline's (M5.1b)
pub(crate) fn canonicalize_target_ancestors(abs: &str) -> String {
    aide_provider::resolve_path("", abs).unwrap_or_else(|| gopath::clean(abs))
}

pub(crate) fn is_path_inside_root(work_root: &str, target: &str) -> bool {
    match gopath::rel(work_root, target) {
        Err(_) => false,
        Ok(r) if r == "." => true,
        Ok(r) => !(r == ".." || r.starts_with(&format!("..{}", gopath::SEP)) || gopath::is_abs(&r)),
    }
}

/// `resolveContainedPath`: user_path's canonical absolute path and its
/// slashed path relative to the workspace, or the error that it escapes.
pub(crate) fn resolve_contained_path(work_root: &str, user_path: &str) -> Result<(String, String), String> {
    let trimmed = user_path.trim();
    if trimmed.is_empty() {
        return Ok((work_root.to_string(), ".".into()));
    }
    let escapes = || format!("path {} escapes workspace root", aide_base::goquote::quote(user_path));
    if !aide_provider::inside_dir(work_root, trimmed) {
        return Err(escapes());
    }
    let canon = match aide_provider::resolve_path(work_root, trimmed) {
        Some(c) if is_path_inside_root(work_root, &c) => c,
        _ => return Err(escapes()),
    };
    if !gopath::is_abs(trimmed) && !is_path_inside_root(work_root, &gopath::join(&[work_root, trimmed])) {
        return Err(escapes());
    }
    let rel = gopath::rel(work_root, &canon).map_err(|_| escapes())?;
    Ok((canon, gopath::to_slash(&rel)))
}

pub(crate) fn is_git_internal_path(p: &str) -> bool {
    p.replace('\\', "/").split('/').filter(|s| !s.is_empty()).any(|seg| {
        let s = go_lower(seg);
        let mut s = s.trim_end_matches(['.', ' ']);
        if let Some(i) = s.find(':') {
            s = s[..i].trim_end_matches(['.', ' ']);
        }
        s == ".git"
    })
}

pub(crate) fn detect_utf16_bom(b: &[u8]) -> &'static str {
    if b.len() < 2 {
        return "";
    }
    if b[0] == 0xff && b[1] == 0xfe {
        if b.len() >= 4 && b[2] == 0 && b[3] == 0 {
            return "UTF-32 LE";
        }
        return "UTF-16 LE";
    }
    if b[0] == 0xfe && b[1] == 0xff {
        return "UTF-16 BE";
    }
    ""
}

#[cfg(test)]
mod tests;
