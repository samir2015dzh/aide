//! slim.go: inline tool output slimming (工单 #213; ported from agy-fast
//! src/utils/output-filter.ts and src/utils/spill.ts).

use std::sync::LazyLock;

use regex::{NoExpand, Regex};

use super::gore::must;
use crate::gopath;

/// `MaxInlineBytes`: inline tool answers stay within 8.8 KB of UTF-8, so
/// Antigravity never spills a tool result into a file it must read in
/// another turn.
pub const MAX_INLINE_BYTES: usize = 8800;

/// `MaxSpillBytes`: the most of the raw output a spill file keeps.
pub const MAX_SPILL_BYTES: usize = 2 << 20;

const MAX_SPILL_FILES: usize = 20;
const MIN_FOLD_RUN_LINES: usize = 4;
const PROTECTED_TAIL_ROWS: usize = 15;

/// `SlimOptions`.
#[derive(Clone, Debug, Default)]
pub struct SlimOptions {
    /// 0: [`MAX_INLINE_BYTES`].
    pub max_bytes: usize,
    pub spill_dir: String,
    pub tool_name: String,
    pub is_error: bool,
}

/// `SlimResult`: the slimmed text, its byte accounting, the noise lines
/// folded, and the spill file written, if any.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlimResult {
    pub text: String,
    pub slimmed: bool,
    pub raw_bytes: usize,
    pub kept_bytes: usize,
    pub removed_noise_lines: usize,
    pub spill_path: String,
}

static ANSI: LazyLock<Regex> =
    LazyLock::new(|| must(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-Z\\-_])"));
static LINE_ERASE_CSI: LazyLock<Regex> = LazyLock::new(|| must(r"\x1b\[(?:2K|0?K)"));
static LEADING_CLEAR_TO_EOL: LazyLock<Regex> = LazyLock::new(|| must(r"^(?:\x1b\[0?K)+"));
static BENIGN_ZERO_LEADING: LazyLock<Regex> =
    LazyLock::new(|| must(r"(?i)\b(?:0|no)\s+(?:errors?|warnings?|fail(?:ed|ures?|ing)?)(?:\(s\))?\b"));
static BENIGN_ZERO_TRAILING: LazyLock<Regex> =
    LazyLock::new(|| must(r"(?i)\b(?:errors?|warnings?|failures?|failed|failing)\s*(?:[:=]\s*0\b|\(\s*0\s*\))"));
static ERROR_ANCHOR: LazyLock<Regex> =
    LazyLock::new(|| must(r"(?:FAIL\b|ERROR\b|error:|panic:|Traceback\b|error TS\d*)"));
static DANGER_FOLD: LazyLock<Regex> = LazyLock::new(|| {
    must(
        r"(?i)(?:\berr!|\b(?:errors?|fail(?:ed|ing|ure|ures)?|warnings?|exceptions?|tracebacks?|panics?|fatals?|assertions?|timed out|timeout|denied|segfault|sigsegv|sigkill)\b|error:|panic:|Traceback|error TS)",
    )
});
static PROGRESS_PASS: LazyLock<Regex> = LazyLock::new(|| {
    must(concat!(
        r"^(?:",
        r"[✓✔]\s+\S|",
        r"PASS\s+\S|",
        r"---\s+PASS:\s*\S|",
        r"===\s+(?:RUN|PAUSE|CONT)\s+\S|",
        r"ok\t\S|",
        r"ok\s+\S+\s+(?:\d+(?:\.\d+)?s|\(cached\))|",
        r"test\s+\S+\s+\.\.\.\s+ok\b|",
        r"(?:Compiling|Checking|Downloading|Downloaded|Updating|Fresh|Locking|Packaging|Documenting|Finished)\s+\S|",
        r"go:\s+downloading\s+\S|",
        r">\s+Task\s+:[\w:.-]+\s+(?:UP-TO-DATE|FROM-CACHE|NO-SOURCE|SKIPPED)\s*$|",
        r"(?:\[\s*\d+/\d+\]|\(\s*\d+/\d+\)|\d{1,3}%)\s+\S",
        r")"
    ))
});
static DIGITS: LazyLock<Regex> = LazyLock::new(|| must(r"\d+"));

/// `SlimToolOutput`: normalizes terminal output (ANSI escapes stripped,
/// carriage-return progress overwrites resolved, runs of repeated or
/// passing progress lines folded) and keeps it within the budget, with a
/// footer that says so and, when spill_dir is set, a file with the raw
/// output.
pub fn slim_tool_output(raw: &str, opts: &SlimOptions) -> SlimResult {
    let max_bytes = if opts.max_bytes == 0 { MAX_INLINE_BYTES } else { opts.max_bytes };
    let raw_bytes = raw.len();
    if raw_bytes == 0 {
        return SlimResult::default();
    }
    let norm_lines = normalize_terminal_lines(raw);
    let total_lines = norm_lines.len();
    let (folded, removed) = fold_noise_lines(norm_lines);
    let norm_text = folded.join("\n");

    if norm_text.len() <= max_bytes {
        if removed > 0 {
            let note = format!("\n[Aide slimmed output: folded {removed} repetitive/progress lines.]");
            if norm_text.len() + note.len() <= max_bytes {
                return SlimResult {
                    kept_bytes: norm_text.len(),
                    text: norm_text + &note,
                    slimmed: true,
                    raw_bytes,
                    removed_noise_lines: removed,
                    spill_path: String::new(),
                };
            }
        } else {
            return SlimResult {
                kept_bytes: norm_text.len(),
                text: norm_text,
                slimmed: raw_bytes > max_bytes,
                raw_bytes,
                removed_noise_lines: 0,
                spill_path: String::new(),
            };
        }
    }

    let spill_path = if opts.spill_dir.trim().is_empty() {
        String::new()
    } else {
        write_spill_file(raw, &opts.spill_dir, &opts.tool_name)
    };
    let worst = format_slim_footer(max_bytes, raw_bytes, total_lines, &spill_path);
    let avail = max_bytes as isize - worst.len() as isize;
    if avail < 32 {
        let text = slice_head(&norm_text, max_bytes as isize).to_string();
        return SlimResult {
            kept_bytes: text.len(),
            text,
            slimmed: true,
            raw_bytes,
            removed_noise_lines: removed,
            spill_path,
        };
    }
    let err_idx = find_first_error_anchor_line(&folded);
    let mut body = if opts.is_error || err_idx.is_some() {
        slice_error_preserving(&folded, &norm_text, err_idx, avail)
    } else {
        slice_head_tail_38_62(&norm_text, avail)
    };
    let mut kept = body.len();
    let mut combined = body.clone() + &format_slim_footer(kept, raw_bytes, total_lines, &spill_path);
    if combined.len() > max_bytes {
        let trim = combined.len() - max_bytes;
        if trim < body.len() {
            body = slice_head(&body, (body.len() - trim) as isize).to_string();
            kept = body.len();
            combined = body + &format_slim_footer(kept, raw_bytes, total_lines, &spill_path);
        }
        if combined.len() > max_bytes {
            combined = slice_head(&combined, max_bytes as isize).to_string();
        }
    }
    SlimResult { text: combined, slimmed: true, raw_bytes, kept_bytes: kept, removed_noise_lines: removed, spill_path }
}

fn format_slim_footer(kept: usize, raw: usize, lines: usize, spill_path: &str) -> String {
    if !spill_path.is_empty() {
        return format!(
            "\n\n[Aide slimmed output: kept {kept} of {raw} bytes ({lines} lines). Full output saved at: {spill_path} — read specific line ranges if needed.]"
        );
    }
    format!("\n\n[Aide slimmed output: kept {kept} of {raw} bytes ({lines} lines).]")
}

fn strip_ansi(s: &str) -> String {
    if !s.contains('\x1b') {
        return s.to_string();
    }
    ANSI.replace_all(s, NoExpand("")).into_owned()
}

fn normalize_terminal_lines(raw: &str) -> Vec<String> {
    let unified = raw.replace("\r\n", "\n");
    let mut out: Vec<String> = Vec::new();
    for raw_line in unified.split('\n') {
        if raw_line.is_empty() {
            out.push(String::new());
            continue;
        }
        let had_line_erase = raw_line.contains('\x1b') && LINE_ERASE_CSI.is_match(raw_line);
        let working = match raw_line.rfind("\x1b[2K") {
            Some(i) => &raw_line[i + 4..],
            None => raw_line,
        };
        if !working.contains('\r') && !had_line_erase {
            out.push(strip_ansi(working));
            continue;
        }
        let mut current = String::new();
        for (idx, seg) in working.split('\r').enumerate() {
            if idx > 0 && LEADING_CLEAR_TO_EOL.is_match(seg) {
                current = strip_ansi(&LEADING_CLEAR_TO_EOL.replace_all(seg, NoExpand("")));
                continue;
            }
            let clean = strip_ansi(seg);
            if !clean.is_empty() {
                current = clean;
            }
        }
        if had_line_erase && current.is_empty() {
            continue;
        }
        out.push(current);
    }
    while out.len() > 1 && out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    out
}

fn strip_benign_zero_counts(line: &str) -> String {
    let s = BENIGN_ZERO_LEADING.replace_all(line, NoExpand(" "));
    BENIGN_ZERO_TRAILING.replace_all(&s, NoExpand(" ")).into_owned()
}

fn has_danger_token(line: &str) -> bool {
    DANGER_FOLD.is_match(&strip_benign_zero_counts(line))
}

fn is_progress_pass_line(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return false;
    }
    if t.starts_with("--- PASS:") || t.starts_with("ok\t") {
        return true;
    }
    if has_danger_token(t) {
        return false;
    }
    PROGRESS_PASS.is_match(t)
}

fn repetition_signature(line: &str) -> String {
    let t = line.trim();
    if t.len() < 6 || has_danger_token(t) {
        return String::new();
    }
    DIGITS.replace_all(t, NoExpand("#")).into_owned()
}

fn fold_marker(n: usize) -> String {
    format!("... [folded {n} repetitive/progress lines] ...")
}

fn fold_noise_lines(lines: Vec<String>) -> (Vec<String>, usize) {
    if lines.len() < PROTECTED_TAIL_ROWS + MIN_FOLD_RUN_LINES {
        return (lines, 0);
    }
    let foldable_end = lines.len() - PROTECTED_TAIL_ROWS;
    let mut out: Vec<String> = Vec::new();
    let mut removed = 0;
    let mut i = 0;
    while i < foldable_end {
        let line = &lines[i];
        if is_progress_pass_line(line) {
            let start = i;
            let mut last = i;
            let mut count = 1;
            i += 1;
            while i < foldable_end {
                let cur = &lines[i];
                if is_progress_pass_line(cur) {
                    last = i;
                    count += 1;
                    i += 1;
                } else if cur.trim().is_empty() {
                    i += 1;
                } else {
                    break;
                }
            }
            if count >= MIN_FOLD_RUN_LINES {
                let run_len = last - start + 1;
                let marker = fold_marker(run_len);
                if run_bytes(&lines[start..=last]) > marker.len() {
                    out.push(marker);
                    removed += run_len;
                    i = last + 1;
                    continue;
                }
            }
            out.extend_from_slice(&lines[start..=last]);
            i = last + 1;
            continue;
        }
        let sig = repetition_signature(line);
        if !sig.is_empty() {
            let start = i;
            i += 1;
            while i < foldable_end && repetition_signature(&lines[i]) == sig {
                i += 1;
            }
            let run_len = i - start;
            if run_len >= MIN_FOLD_RUN_LINES {
                // The first line stays as the exemplar; the other run_len-1 fold.
                let marker = fold_marker(run_len - 1);
                if run_bytes(&lines[start + 1..i]) > marker.len() {
                    out.push(lines[start].clone());
                    out.push(marker);
                    removed += run_len - 1;
                    continue;
                }
            }
            out.extend_from_slice(&lines[start..i]);
            continue;
        }
        out.push(line.clone());
        i += 1;
    }
    out.extend_from_slice(&lines[foldable_end..]);
    (out, removed)
}

fn run_bytes(lines: &[String]) -> usize {
    if lines.is_empty() {
        return 0;
    }
    lines.len() - 1 + lines.iter().map(String::len).sum::<usize>()
}

fn find_first_error_anchor_line(lines: &[String]) -> Option<usize> {
    lines.iter().position(|l| ERROR_ANCHOR.is_match(&strip_benign_zero_counts(l)))
}

fn budget(content: isize, frac: f64, floor: isize) -> isize {
    floor.max((content as f64 * frac) as isize)
}

fn slice_head_tail_38_62(text: &str, max: isize) -> String {
    if text.len() as isize <= max {
        return text.to_string();
    }
    const MARKER: &str = "\n... [omitted middle] ...\n";
    if max <= MARKER.len() as isize + 32 {
        return slice_head(text, max).to_string();
    }
    let content = max - MARKER.len() as isize;
    let head = slice_head_snap_newline(text, budget(content, 0.38, 16));
    let tail = slice_tail_snap_newline(text, 16.max(content - head.len() as isize));
    let res = format!("{head}{MARKER}{tail}");
    if res.len() as isize > max {
        return slice_head(&res, max).to_string();
    }
    res
}

fn slice_error_preserving(lines: &[String], full: &str, err_idx: Option<usize>, max: isize) -> String {
    if full.len() as isize <= max {
        return full.to_string();
    }
    const SEP: &str = "\n... [omitted] ...\n";
    let sep = SEP.len() as isize;
    let err_idx = match err_idx {
        Some(e) if max > 2 * sep + 64 => e,
        _ => {
            // Error output with no anchor in the middle: 25% head, 75% tail.
            if max <= sep + 32 {
                return slice_tail(full, max).to_string();
            }
            let content = max - sep;
            let head = slice_head_snap_newline(full, budget(content, 0.25, 16));
            let tail = slice_tail_snap_newline(full, content - head.len() as isize);
            let res = format!("{head}{SEP}{tail}");
            if res.len() as isize > max {
                return slice_tail(&res, max).to_string();
            }
            return res;
        }
    };
    let win_start = err_idx.saturating_sub(3);
    let win_end = (lines.len() - 1).min(err_idx + 3);
    let err_window = lines[win_start..=win_end].join("\n");
    let content = max - 2 * sep;
    let head_budget = budget(content, 0.15, 16);
    let err_budget = budget(content, 0.35, 32);
    let prefix = lines[..win_start].join("\n");
    let suffix = lines[win_end + 1..].join("\n");

    // An error window at the very start or end: no empty or doubled splits.
    if prefix.is_empty() {
        let err_clipped = slice_head(&err_window, err_budget + head_budget);
        let rem = max - err_clipped.len() as isize - sep;
        if suffix.is_empty() || rem <= 16 {
            return slice_head(err_clipped, max).to_string();
        }
        return format!("{err_clipped}{SEP}{}", slice_tail_snap_newline(&suffix, rem));
    }
    if suffix.is_empty() {
        let err_clipped = slice_tail(&err_window, max - head_budget - sep);
        let head = slice_head_snap_newline(&prefix, max - err_clipped.len() as isize - sep);
        return format!("{head}{SEP}{err_clipped}");
    }
    let head = slice_head_snap_newline(&prefix, head_budget);
    let mid = slice_head(&err_window, err_budget);
    let tail = slice_tail_snap_newline(&suffix, 16.max(content - head.len() as isize - mid.len() as isize));
    let res = format!("{head}{SEP}{mid}{SEP}{tail}");
    if res.len() as isize > max {
        return slice_head(&res, max).to_string();
    }
    res
}

/// `sliceUTF8Head`: at most max bytes of s's start, whole characters.
pub(crate) fn slice_head(s: &str, max: isize) -> &str {
    if max <= 0 {
        return "";
    }
    let max = max as usize;
    if s.len() <= max {
        return s;
    }
    let mut cut = max;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    &s[..cut]
}

/// `sliceUTF8Tail`.
pub(crate) fn slice_tail(s: &str, max: isize) -> &str {
    if max <= 0 {
        return "";
    }
    let max = max as usize;
    if s.len() <= max {
        return s;
    }
    let mut start = s.len() - max;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

/// `sliceUTF8HeadSnapNewline`.
pub(crate) fn slice_head_snap_newline(s: &str, max: isize) -> &str {
    let head = slice_head(s, max);
    if head.len() == s.len() {
        return head;
    }
    match head.rfind('\n') {
        Some(nl) if nl > 0 && nl as isize >= max / 2 => &head[..nl],
        _ => head,
    }
}

/// `sliceUTF8TailSnapNewline`.
pub(crate) fn slice_tail_snap_newline(s: &str, max: isize) -> &str {
    let tail = slice_tail(s, max);
    if tail.len() == s.len() {
        return tail;
    }
    match tail.find('\n') {
        Some(nl) if (tail.len() - (nl + 1)) as isize >= max / 2 => &tail[nl + 1..],
        _ => tail,
    }
}

fn sanitize_spill_tool_name(name: &str) -> String {
    let mut b = String::new();
    for &c in name.as_bytes() {
        if b.len() >= 32 {
            break;
        }
        b.push(if c.is_ascii_alphanumeric() || c == b'_' || c == b'-' { c as char } else { '_' });
    }
    let out = b.trim_matches(|c| c == '_' || c == '-');
    if out.is_empty() { "tool".into() } else { out.into() }
}

fn is_real_dir(p: &str) -> Option<bool> {
    match std::fs::symlink_metadata(p) {
        Ok(m) => Some(m.is_dir() && !m.file_type().is_symlink()),
        Err(_) => None,
    }
}

fn now_nanos() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i64)
}

fn write_spill_file(raw: &str, spill_dir: &str, tool_name: &str) -> String {
    let spill_dir = spill_dir.trim();
    if spill_dir.is_empty() || is_real_dir(spill_dir) == Some(false) {
        return String::new();
    }
    if aide_base::gofile::mkdir_all(std::path::Path::new(spill_dir), 0o700).is_err()
        || is_real_dir(spill_dir) != Some(true)
    {
        return String::new();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(spill_dir, std::fs::Permissions::from_mode(0o700));
    }
    let payload: std::borrow::Cow<'_, str> = if raw.len() > MAX_SPILL_BYTES {
        const CAP_NOTE: &str = "\n... [spill capped at 2 MiB]\n";
        format!("{}{CAP_NOTE}", slice_head(raw, (MAX_SPILL_BYTES - CAP_NOTE.len()) as isize)).into()
    } else {
        raw.into()
    };
    let safe = sanitize_spill_tool_name(tool_name);
    let base_nano = now_nanos();
    let mut written: Option<(String, String)> = None;
    for attempt in 0..8 {
        let name = format!("tool-output-{safe}-{}.txt", base_nano + attempt);
        let full = gopath::join(&[spill_dir, &name]);
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = match o.open(&full) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return String::new(),
        };
        let werr = std::io::Write::write_all(&mut f, payload.as_bytes()).is_err();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
        }
        drop(f);
        if werr {
            let _ = std::fs::remove_file(&full);
            return String::new();
        }
        written = Some((name, full));
        break;
    }
    let Some((name, path)) = written else { return String::new() };
    rotate_spill_dir(spill_dir, &name);
    path
}

fn rotate_spill_dir(spill_dir: &str, keep: &str) {
    let Ok(entries) = std::fs::read_dir(spill_dir) else { return };
    let mut items: Vec<(String, String, i128)> = Vec::new();
    for ent in entries.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if !name.starts_with("tool-output-") || !name.ends_with(".txt") {
            continue;
        }
        let full = gopath::join(&[spill_dir, &name]);
        let Ok(st) = std::fs::symlink_metadata(&full) else { continue };
        if !st.file_type().is_file() {
            continue;
        }
        let mtime = st
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos() as i128);
        items.push((name, full, mtime));
    }
    if items.len() <= MAX_SPILL_FILES {
        return;
    }
    items.sort_by(|a, b| {
        use std::cmp::Ordering;
        match (a.0 == keep, b.0 == keep) {
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            _ => {}
        }
        b.2.cmp(&a.2).then_with(|| b.0.cmp(&a.0))
    });
    for (name, path, _) in &items[MAX_SPILL_FILES..] {
        if name != keep {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// `computeWaterFillBudgets`: total spread over items of these sizes, the
/// small ones keeping all of theirs and leaving the rest to the large.
pub(crate) fn compute_water_fill_budgets(sizes: &[usize], total: usize) -> Vec<usize> {
    let mut budgets = vec![0; sizes.len()];
    if sizes.is_empty() || total == 0 {
        return budgets;
    }
    let mut order: Vec<(usize, usize)> = sizes.iter().copied().enumerate().collect();
    order.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
    let mut rem = total;
    for i in 0..order.len() {
        let share = rem / (order.len() - i);
        if order[i].1 <= share {
            budgets[order[i].0] = order[i].1;
            rem -= order[i].1;
        } else {
            for (j, &(idx, _)) in order.iter().enumerate().skip(i) {
                let alloc = rem / (order.len() - j);
                budgets[idx] = alloc;
                rem -= alloc;
            }
            break;
        }
    }
    budgets
}

/// `fitSectionsWithSlim`: sections joined by blank lines; over
/// [`MAX_INLINE_BYTES`], each cut to its water-filled share, the whole
/// text spilled, and the footer added.
pub(crate) fn fit_sections_with_slim(sections: &[String], spill_dir: &str, tool_name: &str) -> String {
    if sections.is_empty() {
        return String::new();
    }
    const SEP: &str = "\n\n";
    let full = sections.join(SEP);
    if full.len() <= MAX_INLINE_BYTES {
        return full;
    }
    let spill_path =
        if spill_dir.trim().is_empty() { String::new() } else { write_spill_file(&full, spill_dir, tool_name) };
    let total_lines = full.matches('\n').count() + 1;
    let worst = format_slim_footer(MAX_INLINE_BYTES, full.len(), total_lines, &spill_path);
    let avail = MAX_INLINE_BYTES as isize - worst.len() as isize;
    let sep_total = (SEP.len() * (sections.len() - 1)) as isize;
    if avail <= sep_total + 64 {
        return slim_tool_output(&full, &SlimOptions { max_bytes: MAX_INLINE_BYTES, ..Default::default() }).text;
    }
    let sizes: Vec<usize> = sections.iter().map(String::len).collect();
    let budgets = compute_water_fill_budgets(&sizes, (avail - sep_total) as usize);
    let fitted: Vec<String> = sections
        .iter()
        .zip(&budgets)
        .map(|(sec, &b)| {
            if sec.len() <= b {
                return sec.clone();
            }
            const OMIT: &str = "\n... [section truncated]";
            if b <= OMIT.len() + 16 {
                slice_head(sec, b as isize).to_string()
            } else {
                format!("{}{OMIT}", slice_head_snap_newline(sec, (b - OMIT.len()) as isize))
            }
        })
        .collect();
    let mut body = fitted.join(SEP);
    if body.len() as isize > avail {
        body = slice_head_snap_newline(&body, avail).to_string();
    }
    let mut out = body.clone() + &format_slim_footer(body.len(), full.len(), total_lines, &spill_path);
    if out.len() > MAX_INLINE_BYTES {
        out = slice_head(&out, MAX_INLINE_BYTES as isize).to_string();
    }
    out
}

#[cfg(test)]
mod tests {
    //! TestSlimToolOutputNormalizationNoiseSpillAndErrorWindow.
    use super::*;

    #[test]
    fn normalization_noise_spill_and_error_window() {
        let tmp = tempfile::tempdir().unwrap();
        let spill_dir = tmp.path().join("spills").to_string_lossy().into_owned();

        let mut noisy =
            vec!["\x1b[32mStep 10%\x1b[0m\r\x1b[32mStep 60%\x1b[0m\r\x1b[1;32mCompleted setup\x1b[0m".to_string()];
        noisy.extend((1..=8).map(|i| format!("--- PASS: TestSuiteCase{i:02} (0.01s)")));
        noisy.extend((1..=16).map(|i| format!("tail line {i}")));
        let opts = SlimOptions { spill_dir: spill_dir.clone(), tool_name: "test_run".into(), ..Default::default() };
        let res = slim_tool_output(&noisy.join("\n"), &opts);
        assert!(res.slimmed && res.removed_noise_lines == 8, "{res:?}");
        assert!(!res.text.contains("Step 10%") && res.text.contains("Completed setup"), "{:?}", res.text);
        assert!(res.text.contains("[folded "), "{:?}", res.text);

        let words =
            ["alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet", "kilo"];
        let w = |i: usize| words[i % words.len()];
        let mut big: Vec<String> = (0..140)
            .map(|i| {
                let (a, b, c) = (w(i), w(i * 3 + 1), w(i * 7 + 2));
                format!("头日志段 [{a}/{b}/{c}]: 正在处理模块初始化配置与编译步骤 pkg/{a}_{c}/handler.go")
            })
            .collect();
        big.push("context before error".into());
        big.push("panic: nil pointer dereference in coordinatorLoop at worker.go:142".into());
        big.push("context after error".into());
        big.extend((0..180).map(|i| {
            let (a, b, c) = (w(i * 5 + 1), w(i * 2 + 3), w(i * 9 + 4));
            format!("尾日志段 [{a}/{b}/{c}]: 详细堆栈或后续清理记录 internal/{b}/service_{c}.go")
        }));
        let big_raw = big.join("\n");
        assert!(big_raw.len() > MAX_INLINE_BYTES);

        let opts = SlimOptions {
            max_bytes: MAX_INLINE_BYTES,
            spill_dir: spill_dir.clone(),
            tool_name: "cargo test".into(),
            ..Default::default()
        };
        let mut last = SlimResult::default();
        for _ in 0..25 {
            last = slim_tool_output(&big_raw, &opts);
        }
        assert!(last.slimmed && last.text.len() <= MAX_INLINE_BYTES);
        assert!(last.text.contains("panic: nil pointer dereference in coordinatorLoop"), "{}", last.text);
        assert!(!last.spill_path.is_empty() && last.text.contains(&last.spill_path), "{}", last.text);
        assert!(last.text.contains("[Aide slimmed output: kept "));
        assert_eq!(std::fs::read_to_string(&last.spill_path).unwrap(), big_raw);
        assert!(std::fs::read_dir(&spill_dir).unwrap().count() <= 20, "rotation keeps at most 20");

        let no_spill = slim_tool_output(&big_raw, &SlimOptions { max_bytes: MAX_INLINE_BYTES, ..Default::default() });
        assert!(no_spill.text.len() <= MAX_INLINE_BYTES && !no_spill.text.contains("Full output saved at:"));
        assert!(no_spill.text.contains("[Aide slimmed output: kept "));
    }

    #[test]
    fn water_fill() {
        assert_eq!(compute_water_fill_budgets(&[10, 1000, 20], 300), vec![10, 270, 20]);
        assert_eq!(compute_water_fill_budgets(&[500, 500], 300), vec![150, 150]);
        assert_eq!(sanitize_spill_tool_name("--cargo test!__"), "cargo_test");
        assert_eq!(sanitize_spill_tool_name("é"), "tool");
    }
}
