//! outline.go: quick_outline, symbol outlines with 1-based line ranges by
//! a lexical scan per language (ported from agy-dart
//! context/lib/code-outline.js).

use std::sync::LazyLock;

use regex::{Captures, Regex};

use super::gojson::{self, At, Val};
use super::search::{
    Walk, default_noisy_dir, detect_utf16_bom, go_lower, is_binary_bytes, is_under_allowed_explicit_prefix,
    resolve_contained_path, resolve_work_root, walk_dir,
};
use super::slim::{fit_sections_with_slim, slice_head};
use super::{Env, gore::must};
use crate::agyignore::{self, Rules};
use crate::gopath;

const MAX_OUTLINE_PATHS: usize = 40;
const MAX_OUTLINE_FILE_B: u64 = 4 << 20;

/// `QuickOutlineInput`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuickOutlineInput {
    pub paths: Vec<String>,
}

fn strings_from(v: &Val) -> Result<Vec<String>, String> {
    match v {
        Val::Null => Ok(Vec::new()),
        Val::Arr(items) => {
            let mut out = Vec::with_capacity(items.len());
            let mut first = None;
            for (i, it) in items.iter().enumerate() {
                match gojson::string(it, At::Elem(i)) {
                    Ok(s) => out.push(s.unwrap_or_default()),
                    Err(e) => {
                        first.get_or_insert(e);
                        out.push(String::new());
                    }
                }
            }
            first.map_or(Ok(out), Err)
        }
        v => Err(gojson::type_error(gojson::kind(v), At::Top, "[]string")),
    }
}

impl QuickOutlineInput {
    /// Go's `json.Unmarshal` into a QuickOutlineInput: paths (or outlines,
    /// or files) as an array, or a string holding one or naming a path.
    pub fn from_json(data: &[u8]) -> Result<QuickOutlineInput, String> {
        let v = gojson::parse(data)?;
        let m = gojson::raw_map(&v)?;
        let Some((_, chosen)) = gojson::pick(m, &["paths", "outlines", "files"]) else {
            return Ok(QuickOutlineInput::default());
        };
        let paths = match chosen {
            Val::Str(s) => {
                let st = s.trim();
                if st.starts_with('[') { strings_from(&gojson::parse(st.as_bytes())?)? } else { vec![st.to_string()] }
            }
            v => strings_from(v)?,
        };
        Ok(QuickOutlineInput { paths })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Symbol {
    kind: String,
    signature: String,
    start_line: usize,
    end_line: usize,
    depth: usize,
}

fn sym(
    kind: impl Into<String>,
    signature: impl Into<String>,
    start_line: usize,
    end_line: usize,
    depth: usize,
) -> Symbol {
    Symbol { kind: kind.into(), signature: signature.into(), start_line, end_line, depth }
}

struct Target {
    abs: String,
    rel: String,
    explicit_ignore: String,
}

/// `QuickOutline`: outlines of 1..40 paths inside env.work_dir (a
/// directory: the files under it), water-filled within 8800 bytes.
pub fn quick_outline(env: &Env, in_: QuickOutlineInput) -> Result<String, String> {
    if in_.paths.is_empty() {
        return Err("quick_outline: 'paths' must contain at least 1 path".into());
    }
    if in_.paths.len() > MAX_OUTLINE_PATHS {
        return Err(format!(
            "quick_outline: 'paths' supports at most {MAX_OUTLINE_PATHS} paths per call (got {})",
            in_.paths.len()
        ));
    }
    let work_root = resolve_work_root(&env.work_dir).map_err(|e| format!("quick_outline: {e}"))?;
    let rules = agyignore::load(&[&env.project_dir, &work_root]);
    let mut targets: Vec<Target> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut trace = |rel: &str| {
        if seen.insert(rel.to_string()) {
            env.explicit_ignore(rel, "quick_outline");
        }
    };
    for (i, raw) in in_.paths.iter().enumerate() {
        if raw.trim().is_empty() {
            return Err(format!("quick_outline: paths[{i}] must be a non-empty string"));
        }
        let (abs, rel) = resolve_contained_path(&work_root, raw).map_err(|e| format!("quick_outline: {e}"))?;
        let Ok(st) = std::fs::metadata(&abs) else {
            targets.push(Target { abs, rel, explicit_ignore: String::new() });
            continue;
        };
        if st.is_dir() {
            let explicit_dir = !rel.is_empty() && rel != "." && rules.ignored(&rel, true);
            let mut allow = "";
            if explicit_dir {
                allow = &rel;
                trace(&rel);
            }
            let rem = MAX_OUTLINE_PATHS.saturating_sub(targets.len());
            if rem == 0 {
                break;
            }
            for (idx, f) in collect_dir_outline_targets(&work_root, &abs, &rules, allow, rem).into_iter().enumerate() {
                targets.push(Target {
                    abs: gopath::join(&[&work_root, &gopath::from_slash(&f)]),
                    rel: f,
                    explicit_ignore: if explicit_dir && idx == 0 { rel.clone() } else { String::new() },
                });
            }
            continue;
        }
        let mut exp = String::new();
        if !rel.is_empty() && rel != "." && rules.ignored(&rel, false) {
            exp = rel.clone();
            trace(&rel);
        }
        targets.push(Target { abs, rel, explicit_ignore: exp });
        if targets.len() >= MAX_OUTLINE_PATHS {
            break;
        }
    }
    if targets.is_empty() {
        return Ok("(no matching files to outline)".into());
    }
    let sections: Vec<String> = std::thread::scope(|s| {
        let hs: Vec<_> = targets.iter().map(|t| s.spawn(move || outline_single_file(t))).collect();
        hs.into_iter().map(|h| h.join().unwrap_or_else(|p| std::panic::resume_unwind(p))).collect()
    });
    Ok(fit_sections_with_slim(&sections, &env.spill_dir, "quick_outline"))
}

fn collect_dir_outline_targets(work_root: &str, dir: &str, rules: &Rules, allow: &str, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    walk_dir(dir, &mut |e| {
        if e.is_symlink {
            return Walk::Continue;
        }
        let rel = match gopath::rel(work_root, e.path) {
            Ok(r) if r != "." => gopath::to_slash(&r),
            _ => return Walk::Continue,
        };
        let allowed = is_under_allowed_explicit_prefix(&rel, allow);
        if e.is_dir {
            if matches!(e.name, ".git" | ".hg" | ".svn")
                || (!allowed && (default_noisy_dir(e.name) || rules.ignored(&rel, true)))
            {
                return Walk::SkipDir;
            }
            return Walk::Continue;
        }
        if !e.is_regular || (!allowed && rules.ignored(&rel, false)) {
            return Walk::Continue;
        }
        out.push(rel);
        if out.len() >= limit { Walk::Stop } else { Walk::Continue }
    });
    out.sort();
    out
}

fn outline_single_file(t: &Target) -> String {
    let trace = if t.explicit_ignore.is_empty() {
        String::new()
    } else {
        format!("[.antigravityignore explicit access: {}]\n", t.explicit_ignore)
    };
    let fail = |what: String| format!("## Outline: {}\n{trace}ERROR: {what}", t.rel);
    let st = match std::fs::symlink_metadata(&t.abs) {
        Ok(st) => st,
        Err(e) => return fail(format!("lstat {}: {}", t.abs, aide_base::gofile::errno_text(&e))),
    };
    if !st.file_type().is_file() {
        return fail("not a regular file".into());
    }
    if st.len() > MAX_OUTLINE_FILE_B {
        return fail(format!("file exceeds {MAX_OUTLINE_FILE_B} bytes"));
    }
    let data = match aide_base::gofile::read_file(std::path::Path::new(&t.abs)) {
        Ok(d) => d,
        Err(e) => return fail(e.to_string()),
    };
    let enc = detect_utf16_bom(&data);
    if !enc.is_empty() {
        return fail(format!("{enc} file not supported"));
    }
    let text = match std::str::from_utf8(&data) {
        Ok(s) if !is_binary_bytes(&data) => s,
        _ => return fail("binary or non-UTF-8 file".into()),
    };
    let content = text.strip_prefix('\u{feff}').unwrap_or(text).replace("\r\n", "\n");
    let mut lines: Vec<&str> = content.split('\n').collect();
    if lines.len() > 1 && lines.last() == Some(&"") {
        lines.pop();
    }
    let symbols = extract_outline_symbols(&t.rel, &lines);
    let header = format!("## Outline: {} ({} lines)", t.rel, lines.len());
    if symbols.is_empty() {
        return format!("{header}\n{trace}(no top-level symbols detected)");
    }
    let rows: Vec<String> = symbols
        .iter()
        .map(|s| {
            format!("{}[{}-{}] {} {}", "  ".repeat(3.min(s.depth + 1)), s.start_line, s.end_line, s.kind, s.signature)
        })
        .collect();
    format!("{header}\n{trace}{}", rows.join("\n"))
}

fn extract_outline_symbols(rel: &str, lines: &[&str]) -> Vec<Symbol> {
    let ext = go_lower(gopath::ext(rel));
    let base = go_lower(&gopath::base(rel));
    match ext.as_str() {
        ".go" => extract_go(lines),
        ".ts" | ".tsx" | ".mts" | ".cts" | ".js" | ".jsx" | ".mjs" | ".cjs" => extract_ts_js(lines),
        ".py" | ".pyi" => extract_python(lines),
        ".rs" => extract_rust(lines),
        ".kt" | ".kts" | ".java" | ".c" | ".h" | ".cc" | ".cpp" | ".cxx" | ".hpp" | ".hh" | ".hxx" | ".cs"
        | ".swift" | ".dart" => extract_c_like(lines),
        ".md" | ".mdx" | ".markdown" => extract_markdown(lines),
        ".json" | ".jsonc" => extract_json(lines),
        ".yaml" | ".yml" => extract_yaml(lines),
        ".sh" | ".bash" | ".zsh" => extract_shell(lines),
        _ if base.ends_with("rc") || base == "bashrc" || base == "zshrc" => extract_shell(lines),
        _ => extract_c_like(lines),
    }
}

// --- Lexical brace scanner (ported from agy-dart/context/lib/code-outline.js) ---

#[derive(Default)]
struct ScanState {
    in_block_comment: bool,
    in_backtick: bool,
    paren_depth: usize,
}

#[derive(Default)]
struct LineScan {
    open: i64,
    close: i64,
    ends_with_semi: bool,
    last_code_char: u8,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    Go,
    Js,
    Rust,
    C,
    Shell,
}

fn scan_braces_on_line(
    line: &str,
    st: &mut ScanState,
    lang: Lang,
    ignore_in_parens_before_open: bool,
    mut seen_open: bool,
) -> LineScan {
    let b = line.as_bytes();
    let mut res = LineScan::default();
    let (mut in_single, mut in_double, mut escaped) = (false, false, false);
    let mut i = 0;
    while i < b.len() {
        let ch = b[i];
        let next = b.get(i + 1).copied().unwrap_or(0);
        if st.in_block_comment {
            if ch == b'*' && next == b'/' {
                st.in_block_comment = false;
                i += 1;
            }
            i += 1;
            continue;
        }
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if st.in_backtick {
            if ch == b'\\' && lang != Lang::Go {
                escaped = true;
            } else if ch == b'`' {
                st.in_backtick = false;
                res.last_code_char = b'`';
            }
            i += 1;
            continue;
        }
        if in_single || in_double {
            let q = if in_single { b'\'' } else { b'"' };
            if ch == b'\\' {
                escaped = true;
            } else if ch == q {
                in_single = false;
                in_double = false;
                res.last_code_char = q;
            }
            i += 1;
            continue;
        }
        if lang == Lang::Shell && ch == b'#' && (i == 0 || matches!(b[i - 1], b' ' | b'\t' | b';')) {
            break;
        }
        if lang != Lang::Shell && ch == b'/' && next == b'/' {
            break;
        }
        if lang != Lang::Shell && ch == b'/' && next == b'*' {
            st.in_block_comment = true;
            i += 2;
            continue;
        }
        if ch == b'\'' {
            if lang == Lang::Rust {
                // Rust lifetimes ('a, 'static) open no char literal.
                if next == b'\\' || b.get(i + 2) == Some(&b'\'') {
                    in_single = true;
                }
                i += 1;
                continue;
            }
            in_single = true;
            i += 1;
            continue;
        }
        if ch == b'"' {
            in_double = true;
            i += 1;
            continue;
        }
        if ch == b'`' && matches!(lang, Lang::Go | Lang::Js | Lang::C) {
            st.in_backtick = true;
            i += 1;
            continue;
        }
        let ignored = ignore_in_parens_before_open && !seen_open && st.paren_depth > 0;
        match ch {
            b'{' => {
                if !ignored {
                    res.open += 1;
                    seen_open = true;
                }
                res.last_code_char = b'{';
            }
            b'}' => {
                if !ignored {
                    res.close += 1;
                }
                res.last_code_char = b'}';
            }
            b'(' => {
                st.paren_depth += 1;
                res.last_code_char = b'(';
            }
            b')' => {
                st.paren_depth = st.paren_depth.saturating_sub(1);
                res.last_code_char = b')';
            }
            b' ' | b'\t' | b'\r' => {}
            c => res.last_code_char = c,
        }
        i += 1;
    }
    res.ends_with_semi = res.last_code_char == b';';
    res
}

fn find_brace_block_end(lines: &[&str], start: usize, lang: Lang) -> usize {
    let mut depth = 0i64;
    let mut seen_open = false;
    let mut st = ScanState::default();
    let max_scan = lines.len().min(start + 2000);
    let mut i = start;
    while i < max_scan {
        let sc = scan_braces_on_line(lines[i], &mut st, lang, matches!(lang, Lang::Js | Lang::Go), seen_open);
        if sc.open > 0 {
            seen_open = true;
        }
        depth += sc.open - sc.close;
        if seen_open && depth <= 0 {
            if lang == Lang::Js && sc.last_code_char == b'>' && i <= start + 12 {
                seen_open = false;
                depth = 0;
                i += 1;
                continue;
            }
            return i + 1;
        }
        if !seen_open && st.paren_depth == 0 && sc.ends_with_semi {
            return i + 1;
        }
        if !seen_open && i > start + 40 {
            return start + 1;
        }
        i += 1;
    }
    if seen_open { max_scan } else { start + 1 }
}

fn clean_signature_header(line: &str) -> String {
    let mut s = line.trim();
    if let Some(i) = s.find("//")
        && i > 0
    {
        s = s[..i].trim();
    }
    let s = s.trim_end_matches(['{', ';', ' ']);
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.len() > 120 { format!("{}...", slice_head(&s, 117)) } else { s }
}

fn cap<'a>(c: &Captures<'a>, i: usize) -> &'a str {
    c.get(i).map_or("", |m| m.as_str())
}

// --- Language extractors ---

static GO_FUNC: LazyLock<Regex> = LazyLock::new(|| must(r"^func\s+(?:\(([^)]+)\)\s+)?([A-Za-z_]\w*)\s*(.*)"));
static GO_TYPE: LazyLock<Regex> = LazyLock::new(|| must(r"^type\s+([A-Za-z_]\w*)\s+(struct|interface)\b"));
static GO_ALIAS: LazyLock<Regex> = LazyLock::new(|| must(r"^type\s+([A-Za-z_]\w*)\b"));

fn extract_go(lines: &[&str]) -> Vec<Symbol> {
    let mut out = Vec::new();
    let mut st = ScanState::default();
    for (i, line) in lines.iter().enumerate() {
        let was_comment = st.in_block_comment || st.in_backtick;
        scan_braces_on_line(line, &mut st, Lang::Go, false, false);
        if was_comment {
            continue;
        }
        if let Some(m) = GO_FUNC.captures(line) {
            let kind = if cap(&m, 1).trim().is_empty() { "func" } else { "method" };
            let t = line.trim();
            let sig = clean_signature_header(t.strip_prefix("func ").unwrap_or(t));
            out.push(sym(kind, sig, i + 1, find_brace_block_end(lines, i, Lang::Go), 0));
            continue;
        }
        if let Some(m) = GO_TYPE.captures(line) {
            out.push(sym(cap(&m, 2), cap(&m, 1), i + 1, find_brace_block_end(lines, i, Lang::Go), 0));
            continue;
        }
        if GO_ALIAS.is_match(line) {
            let t = line.trim();
            out.push(sym("type", clean_signature_header(t.strip_prefix("type ").unwrap_or(t)), i + 1, i + 1, 0));
        }
    }
    out
}

static TS_CLASS: LazyLock<Regex> =
    LazyLock::new(|| must(r"^(?:export\s+(?:default\s+)?)?(?:declare\s+)?(?:abstract\s+)?class\s+([A-Za-z_$][\w$]*)"));
static TS_INTERFACE: LazyLock<Regex> =
    LazyLock::new(|| must(r"^(?:export\s+)?(?:declare\s+)?interface\s+([A-Za-z_$][\w$]*)"));
static TS_TYPE: LazyLock<Regex> =
    LazyLock::new(|| must(r"^(?:export\s+)?(?:declare\s+)?type\s+([A-Za-z_$][\w$]*)\s*(?:<[^>]*>)?\s*="));
static TS_ENUM: LazyLock<Regex> =
    LazyLock::new(|| must(r"^(?:export\s+)?(?:declare\s+)?(?:const\s+)?enum\s+([A-Za-z_$][\w$]*)"));
static TS_FUNC: LazyLock<Regex> = LazyLock::new(|| {
    must(r"^(?:export\s+(?:default\s+)?)?(?:declare\s+)?(?:async\s+)?function\*?\s+([A-Za-z_$][\w$]*)")
});
static TS_ARROW: LazyLock<Regex> = LazyLock::new(|| {
    must(
        r"^(?:export\s+)?(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*(?::[^=]+)?=\s*(?:async\s+)?(?:function\b|\([^)]*\)\s*(?::[^=]+)?=>|[A-Za-z_$][\w$]*\s*=>)",
    )
});
static TS_METHOD: LazyLock<Regex> = LazyLock::new(|| {
    must(
        r"^([ \t]{1,6})(?:(?:public|private|protected|static|readonly|override|abstract|async|get|set)\s+)*([A-Za-z_$][\w$]*)\s*(?:<[^>]*>)?\s*\(",
    )
});

fn js_control_keyword(s: &str) -> bool {
    matches!(
        s,
        "if" | "for"
            | "while"
            | "switch"
            | "catch"
            | "else"
            | "try"
            | "return"
            | "new"
            | "throw"
            | "await"
            | "super"
            | "typeof"
            | "delete"
    )
}

fn extract_ts_js(lines: &[&str]) -> Vec<Symbol> {
    let mut out = Vec::new();
    let mut st = ScanState::default();
    let mut class_end: Option<usize> = None;
    let mut class_indent: Option<usize> = None;
    for (i, &line) in lines.iter().enumerate() {
        let was_in = st.in_block_comment || st.in_backtick;
        scan_braces_on_line(line, &mut st, Lang::Js, false, false);
        if was_in {
            continue;
        }
        let t = line.trim();
        if t.is_empty() || t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') {
            continue;
        }
        if !line.starts_with([' ', '\t']) {
            let end = || find_brace_block_end(lines, i, Lang::Js);
            if TS_CLASS.is_match(line) {
                let e = end();
                class_end = Some(e);
                class_indent = None;
                out.push(sym("class", clean_signature_header(line), i + 1, e, 0));
                continue;
            }
            if TS_INTERFACE.is_match(line) {
                out.push(sym("interface", clean_signature_header(line), i + 1, end(), 0));
                continue;
            }
            if TS_TYPE.is_match(line) {
                let e = if line.contains('{') { end() } else { i + 1 };
                out.push(sym("type", clean_signature_header(line), i + 1, e, 0));
                continue;
            }
            if TS_ENUM.is_match(line) {
                out.push(sym("enum", clean_signature_header(line), i + 1, end(), 0));
                continue;
            }
            if TS_FUNC.is_match(line) {
                out.push(sym("function", clean_signature_header(line), i + 1, end(), 0));
                continue;
            }
            if let Some(m) = TS_ARROW.captures(line) {
                out.push(sym("function", cap(&m, 1), i + 1, end(), 0));
                continue;
            }
        }
        if class_end.is_some_and(|e| i < e)
            && let Some(m) = TS_METHOD.captures(line)
            && !js_control_keyword(cap(&m, 2))
        {
            let indent = cap(&m, 1).replace('\t', "  ").len();
            let ci = *class_indent.get_or_insert(indent);
            if indent == ci && has_brace_soon(lines, i, 8) {
                out.push(sym(
                    "method",
                    clean_signature_header(line),
                    i + 1,
                    find_brace_block_end(lines, i, Lang::Js),
                    1,
                ));
            }
        }
    }
    out
}

fn has_brace_soon(lines: &[&str], start: usize, lookahead: usize) -> bool {
    for l in &lines[start..lines.len().min(start + lookahead)] {
        if l.contains('{') {
            return true;
        }
        if l.trim().ends_with(';') {
            return false;
        }
    }
    false
}

static PY_SYM: LazyLock<Regex> = LazyLock::new(|| must(r"^([ \t]*)(async\s+def|def|class)\s+([A-Za-z_]\w*.*)"));

fn extract_python(lines: &[&str]) -> Vec<Symbol> {
    let mut in_triple = vec![false; lines.len()];
    let mut active: &str = "";
    for (i, line) in lines.iter().enumerate() {
        in_triple[i] = !active.is_empty();
        let b = line.as_bytes();
        let mut j = 0;
        while j < b.len() {
            if !active.is_empty() {
                if b[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if b[j..].starts_with(active.as_bytes()) {
                    active = "";
                    j += 3;
                    continue;
                }
                j += 1;
                continue;
            }
            if b[j] == b'#' {
                break;
            }
            if b[j..].starts_with(b"\"\"\"") {
                active = "\"\"\"";
                j += 3;
                continue;
            }
            if b[j..].starts_with(b"'''") {
                active = "'''";
                j += 3;
                continue;
            }
            if b[j] == b'"' || b[j] == b'\'' {
                let q = b[j];
                j += 1;
                while j < b.len() && b[j] != q {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                j += 1;
                continue;
            }
            j += 1;
        }
    }

    struct Raw {
        indent: usize,
        kind: &'static str,
        sig: String,
        idx: usize,
    }
    let mut raw = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if in_triple[i] {
            continue;
        }
        let Some(m) = PY_SYM.captures(line) else { continue };
        let indent = cap(&m, 1).replace('\t', "    ").len();
        let kind = if cap(&m, 2) == "class" {
            "class"
        } else if indent > 0 {
            "method"
        } else {
            "function"
        };
        let t = cap(&m, 3).trim();
        let mut sig = t.strip_suffix(':').unwrap_or(t);
        if let Some(h) = sig.find('#')
            && h > 0
        {
            sig = sig[..h].trim();
        }
        let sig = sig.strip_suffix(':').unwrap_or(sig);
        let sig = if sig.len() > 110 { format!("{}...", slice_head(sig, 107)) } else { sig.to_string() };
        raw.push(Raw { indent, kind, sig, idx: i });
    }

    let mut out = Vec::new();
    for item in raw {
        let mut header_end = item.idx;
        let mut paren_bal = 0i64;
        for (h, l) in lines.iter().enumerate().take(lines.len().min(item.idx + 30)).skip(item.idx) {
            paren_bal += l.matches('(').count() as i64 - l.matches(')').count() as i64;
            header_end = h;
            if paren_bal <= 0 {
                break;
            }
        }
        let mut end = lines.len() as isize - 1;
        for j in header_end + 1..lines.len() {
            if in_triple[j] {
                continue;
            }
            let t = lines[j].trim();
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            if count_leading_spaces(lines[j]) <= item.indent {
                end = j as isize - 1;
                break;
            }
        }
        while end > item.idx as isize && lines[end as usize].trim().is_empty() {
            end -= 1;
        }
        let depth = usize::from(item.indent > 0);
        out.push(sym(item.kind, item.sig, item.idx + 1, (end + 1) as usize, depth));
    }
    out
}

fn count_leading_spaces(s: &str) -> usize {
    let mut n = 0;
    for c in s.bytes() {
        match c {
            b' ' => n += 1,
            b'\t' => n += 4,
            _ => return n,
        }
    }
    n
}

static RUST_SYM: LazyLock<Regex> = LazyLock::new(|| {
    must(
        r#"^([ \t]*)(?:pub(?:\([^)]*\))?\s+)?(?:(?:async|unsafe|const|extern(?:\s+"[^"]*")?)\s+)*(fn|struct|enum|trait|impl|mod)\s+(.+)"#,
    )
});

fn extract_rust(lines: &[&str]) -> Vec<Symbol> {
    let mut out = Vec::new();
    let mut st = ScanState::default();
    for (i, line) in lines.iter().enumerate() {
        let was_comment = st.in_block_comment;
        scan_braces_on_line(line, &mut st, Lang::Rust, false, false);
        if was_comment || line.len() > 2048 {
            continue;
        }
        let Some(m) = RUST_SYM.captures(line) else { continue };
        let indent = count_leading_spaces(cap(&m, 1));
        if indent > 4 {
            continue;
        }
        out.push(sym(
            cap(&m, 2),
            clean_signature_header(cap(&m, 3)),
            i + 1,
            find_brace_block_end(lines, i, Lang::Rust),
            usize::from(indent > 0),
        ));
    }
    out
}

static C_TYPE: LazyLock<Regex> = LazyLock::new(|| {
    must(
        r"^([ \t]{0,4})(?:(?:public|private|protected|internal|static|final|abstract|sealed|data|open|export|partial|base|mixin|value)\s+)*(class|interface|enum|struct|record|protocol|namespace|mixin|extension|object)\s+([A-Za-z_]\w*.*)",
    )
});
static C_KW_FUNC: LazyLock<Regex> = LazyLock::new(|| {
    must(
        r"^([ \t]{0,4})(?:@[A-Za-z_]\w*\s+)*(?:(?:public|private|protected|internal|static|final|override|virtual|inline|async|suspend|open|mutating|nonisolated)\s+)*(?:fun|func)\s+([A-Za-z_]\w*.*)",
    )
});
static C_METHOD: LazyLock<Regex> = LazyLock::new(|| {
    must(
        r"^([ \t]{0,4})(?:(?:public|private|protected|internal|static|final|abstract|override|virtual|inline|constexpr|extern|async|synchronized|native|unsigned|signed|const|factory|late|covariant|external)\s+)*(?:[A-Za-z_~][\w:<>,?\[\]\s*&]*?\s+)([A-Za-z_~][\w.:]*)\s*(?:<[^{;()]{1,64}>)?\s*\([^;]*$",
    )
});

fn c_control_excluded(s: &str) -> bool {
    matches!(
        s,
        "if" | "for"
            | "while"
            | "switch"
            | "catch"
            | "else"
            | "return"
            | "sizeof"
            | "alignof"
            | "decltype"
            | "new"
            | "delete"
            | "throw"
            | "typedef"
            | "using"
            | "case"
    )
}

fn extract_c_like(lines: &[&str]) -> Vec<Symbol> {
    let mut out = Vec::new();
    let mut st = ScanState::default();
    for (i, line) in lines.iter().enumerate() {
        let was_comment = st.in_block_comment;
        scan_braces_on_line(line, &mut st, Lang::C, false, false);
        if was_comment {
            continue;
        }
        let t = line.trim();
        if t.is_empty() || t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') || t.starts_with('#') {
            continue;
        }
        if let Some(m) = C_TYPE.captures(line) {
            let depth = usize::from(!cap(&m, 1).is_empty());
            out.push(sym(
                cap(&m, 2),
                clean_signature_header(cap(&m, 3)),
                i + 1,
                find_brace_block_end(lines, i, Lang::C),
                depth,
            ));
            continue;
        }
        if let Some(m) = C_KW_FUNC.captures(line) {
            let nested = !cap(&m, 1).is_empty();
            let kind = if nested { "method" } else { "function" };
            out.push(sym(
                kind,
                clean_signature_header(cap(&m, 2)),
                i + 1,
                find_brace_block_end(lines, i, Lang::C),
                usize::from(nested),
            ));
            continue;
        }
        if let Some(m) = C_METHOD.captures(line)
            && !c_control_excluded(cap(&m, 2))
        {
            if t.contains('=') && !t.contains("=>") {
                continue;
            }
            let has_brace = has_brace_soon(lines, i, 8);
            if has_brace || t.contains("=>") {
                let nested = !cap(&m, 1).is_empty();
                let kind = if nested { "method" } else { "function" };
                let end = if has_brace { find_brace_block_end(lines, i, Lang::C) } else { i + 1 };
                out.push(sym(kind, clean_signature_header(t), i + 1, end, usize::from(nested)));
            }
        }
    }
    out
}

fn extract_markdown(lines: &[&str]) -> Vec<Symbol> {
    let mut raw: Vec<(usize, String, usize)> = Vec::new();
    let mut in_fence = false;
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || !line.starts_with('#') {
            continue;
        }
        let b = line.as_bytes();
        let mut lvl = 0;
        while lvl < b.len() && lvl <= 5 && b[lvl] == b'#' {
            lvl += 1;
        }
        if !(1..=4).contains(&lvl) || lvl >= b.len() || (b[lvl] != b' ' && b[lvl] != b'\t') {
            continue;
        }
        let title = line[lvl + 1..].trim().trim_end_matches('#').trim();
        if !title.is_empty() {
            raw.push((lvl, title.to_string(), i + 1));
        }
    }
    let n = lines.len();
    raw.iter()
        .enumerate()
        .map(|(i, (lvl, title, start))| {
            let end = raw[i + 1..].iter().find(|(l, _, _)| l <= lvl).map_or(n, |(_, _, s)| s - 1);
            sym(format!("h{lvl}"), title.clone(), *start, end.max(*start), lvl - 1)
        })
        .collect()
}

static JSON_KEY: LazyLock<Regex> = LazyLock::new(|| must(r#"^([ \t]+)"([^"]+)"\s*:"#));
static YAML_KEY: LazyLock<Regex> = LazyLock::new(|| must(r#"^([A-Za-z0-9_.-]+|"[^"]+"|'[^']+')\s*:"#));
static SHELL_FN: LazyLock<Regex> =
    LazyLock::new(|| must(r"^(?:function\s+([A-Za-z_][\w-]*)\s*(?:\(\))?|([A-Za-z_][\w-]*)\s*\(\))\s*\{?"));

fn extract_json(lines: &[&str]) -> Vec<Symbol> {
    let mut out: Vec<Symbol> = Vec::new();
    let mut key_indent: Option<String> = None;
    for (i, line) in lines.iter().enumerate() {
        let Some(m) = JSON_KEY.captures(line) else { continue };
        let ind = key_indent.get_or_insert_with(|| cap(&m, 1).to_string());
        if cap(&m, 1) == ind {
            out.push(sym("key", cap(&m, 2), i + 1, i + 1, 0));
        }
    }
    let starts: Vec<usize> = out.iter().map(|s| s.start_line).collect();
    for (i, s) in out.iter_mut().enumerate() {
        let mut end = lines.len();
        if i + 1 < starts.len() {
            end = starts[i + 1] - 1;
        } else {
            while end > s.start_line && lines[end - 1].trim() == "}" {
                end -= 1;
            }
        }
        s.end_line = end.max(s.start_line);
    }
    out
}

fn extract_yaml(lines: &[&str]) -> Vec<Symbol> {
    let mut out: Vec<Symbol> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if line.trim().starts_with('#') {
            continue;
        }
        let Some(m) = YAML_KEY.captures(line) else { continue };
        out.push(sym("key", cap(&m, 1).trim_matches(['"', '\'']), i + 1, i + 1, 0));
    }
    let starts: Vec<usize> = out.iter().map(|s| s.start_line).collect();
    for (i, s) in out.iter_mut().enumerate() {
        let mut end = if i + 1 < starts.len() { starts[i + 1] - 1 } else { lines.len() };
        while end > s.start_line && lines[end - 1].trim().is_empty() {
            end -= 1;
        }
        s.end_line = end.max(s.start_line);
    }
    out
}

fn extract_shell(lines: &[&str]) -> Vec<Symbol> {
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some(m) = SHELL_FN.captures(line) else { continue };
        let name = if cap(&m, 1).is_empty() { cap(&m, 2) } else { cap(&m, 1) };
        if name.is_empty() {
            continue;
        }
        if !line.contains('{') && lines.get(i + 1).is_none_or(|n| !n.trim().starts_with('{')) {
            continue;
        }
        out.push(sym("function", format!("{name}()"), i + 1, find_brace_block_end(lines, i, Lang::Shell), 0));
    }
    out
}

#[cfg(test)]
mod tests;
