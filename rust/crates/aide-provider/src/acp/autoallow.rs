//! `autoallow.go`: ACPAutoAllow (工单 #210): in workspace-write mode a
//! session's read-only calls confined to its folder are allowed without
//! asking, the owner is asked about the rest, and what they allow for the
//! session is remembered by a key; destructive calls are never.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use serde_json::{Map, Value};

use super::{base_name, has_windows_drive_prefix, is_abs};
use crate::gitreadonly::validate_read_only_git;
use crate::{ToolAction, ToolKind, batch_tool_name, clean_workspace, inside_dir, parse_file_uri, resolve_path};

/// Owner permission choices of the question asked in workspace-write mode
/// when ACPAutoAllow is "once" or "session" (工单 #210).
pub const PERM_ALLOW_ONCE: &str = "Allow once";
pub const PERM_ALLOW_SESSION: &str = "Allow similar in this session";
pub const PERM_DENY: &str = "Deny";

/// `ClassifyAutoAllow`: act against Aide's deterministic read-only
/// whitelist, and the session-memory key of a non-destructive owner
/// approval: (category, read-only safe, session key).
///
/// Whitelisted read-only categories (all strictly confined to work_dir):
/// "read_workspace" and "search_workspace" (read and search calls whose
/// paths stay inside it), "git_readonly" (one git read-only subcommand,
/// not chained) and "shell_readonly" (one read-only shell utility, not
/// chained).
pub fn classify_auto_allow(act: &ToolAction, raw_kind: &str, work_dir: &str) -> (String, bool, String) {
    let clean_work = clean_workspace(work_dir);
    let rk = raw_kind.trim().to_lowercase();
    let is_apply_edits = batch_tool_name(&act.name) == "apply_edits";
    let safe = |c: &str| (c.to_string(), true, c.to_string());
    let key = |k: String| (String::new(), false, k);

    // 1 & 2: workspace-confined reads and searches.
    if !is_apply_edits && !matches!(rk.as_str(), "edit" | "delete" | "move" | "execute" | "fetch") {
        if (rk == "read" || act.kind == ToolKind::Read)
            && !clean_work.is_empty()
            && paths_within_workspace(&clean_work, &action_paths(act))
        {
            return safe("read_workspace");
        }
        if (rk == "search" || act.kind == ToolKind::Search)
            && !clean_work.is_empty()
            && paths_within_workspace(&clean_work, &action_paths(act))
        {
            return safe("search_workspace");
        }
    }

    // 3 & 4: workspace-confined read-only git and shell commands.
    // apply_edits always writes files, so it is never read-only safe even
    // when paired with a read-only verify command.
    if !is_apply_edits
        && (act.kind == ToolKind::Shell || rk == "execute")
        && let Some(base_dir) = shell_effective_cwd(&clean_work, &act.raw)
        && let Some(tokens) = parse_simple_command(&act.command)
    {
        if is_git_read_only(&clean_work, &base_dir, &tokens) {
            return safe("git_readonly");
        }
        if is_shell_read_only(&clean_work, &base_dir, &tokens) {
            return safe("shell_readonly");
        }
    }

    // Other calls: a session key only when not destructive.
    if is_destructive(act, &rk, work_dir) {
        return key(String::new());
    }
    let command_key = |prefix: &str| -> String {
        if let Some(tokens) = parse_simple_command(&act.command) {
            let base = base_name(&tokens[0]);
            if !base.is_empty() && base != "." && base != "/" && base != "\\" {
                return format!("{prefix}{base}");
            }
        }
        String::new()
    };
    if is_apply_edits {
        if !act.command.trim().is_empty() {
            return key(command_key("apply_edits_verify:"));
        }
        return key("edit_workspace".into());
    }
    if rk == "edit" || rk == "move" || act.kind == ToolKind::Edit {
        return key("edit_workspace".into());
    }
    if act.kind == ToolKind::Shell || rk == "execute" {
        return key(command_key("shell:"));
    }
    if act.kind == ToolKind::Network || rk == "fetch" {
        return key("network".into());
    }
    if act.kind == ToolKind::Mcp && !act.name.is_empty() {
        return key(format!("mcp:{}", act.name));
    }
    key(String::new())
}

/// `isDestructive`: act is destructive or escapes work_dir, so session-wide
/// approval memory must never be offered or applied to it.
pub(crate) fn is_destructive(act: &ToolAction, raw_kind: &str, work_dir: &str) -> bool {
    let rk = raw_kind.trim().to_lowercase();
    if rk == "delete" {
        return true;
    }
    let clean_work = clean_workspace(work_dir);
    if batch_tool_name(&act.name) == "apply_edits" {
        if clean_work.is_empty() {
            return true;
        }
        let paths = action_paths(act);
        if paths.is_empty() || !paths_within_workspace(&clean_work, &paths) {
            return true;
        }
        if !act.command.trim().is_empty() && is_destructive_command(&act.command) {
            return true;
        }
    }
    if rk == "edit" || rk == "move" || act.kind == ToolKind::Edit {
        if clean_work.is_empty() {
            return true;
        }
        let paths = action_paths(act);
        if paths.is_empty() || !paths_within_workspace(&clean_work, &paths) {
            return true;
        }
        return patch_has_delete(&act.raw);
    }
    if rk == "read" || act.kind == ToolKind::Read || rk == "search" || act.kind == ToolKind::Search {
        if clean_work.is_empty() {
            return true;
        }
        return !paths_within_workspace(&clean_work, &action_paths(act));
    }
    if act.kind == ToolKind::Shell || rk == "execute" {
        if !clean_work.is_empty() && shell_effective_cwd(&clean_work, &act.raw).is_none() {
            return true;
        }
        return is_destructive_command(&act.command);
    }
    false
}

fn strip_win_exe_suffix(name: &str) -> &str {
    for ext in [".exe", ".cmd", ".bat", ".com"] {
        if let Some(n) = name.strip_suffix(ext) {
            return n;
        }
    }
    name
}

pub(crate) fn is_destructive_command(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return true;
    }
    let low = trimmed.to_lowercase();
    for sub in [
        "reset --hard",
        "push --force",
        "push -f",
        "checkout --",
        "clean -f",
        "clean -fd",
        "clean -fx",
        "clean -df",
        "clean --force",
    ] {
        if low.contains(sub) {
            return true;
        }
    }
    // Split on shell separators as well as white space, so that chained
    // commands like "echo ok && rm -rf build" are recognized.
    let fields: Vec<&str> =
        low.split([' ', '\t', '\n', '\r', ';', '|', '&', '(', ')', '`', '<', '>']).filter(|f| !f.is_empty()).collect();
    for (i, f) in fields.iter().enumerate() {
        let b = base_name(f.trim_matches(['"', '\'']));
        match strip_win_exe_suffix(&b) {
            "rm" | "rmdir" | "rd" | "ri" | "unlink" | "shred" | "del" | "erase" | "remove-item" | "mkfs" | "fdisk"
            | "dd" | "format" | "wipe" | "drop" | "truncate" | "sudo" | "su" => return true,
            "git" if git_tokens_destructive(&fields[i + 1..]) => return true,
            _ => {}
        }
    }
    false
}

fn git_tokens_destructive(args: &[&str]) -> bool {
    for (i, a) in args.iter().enumerate() {
        let rest = &args[i + 1..];
        match *a {
            "clean" => {
                if rest
                    .iter()
                    .any(|x| *x == "--force" || (x.starts_with('-') && !x.starts_with("--") && x.contains('f')))
                {
                    return true;
                }
            }
            "reset" if rest.contains(&"--hard") => return true,
            "push" => {
                if rest.iter().any(|x| *x == "-f" || x.starts_with("--force")) {
                    return true;
                }
            }
            "branch" if rest.iter().any(|x| matches!(*x, "-d" | "-D" | "--delete")) => return true,
            _ => {}
        }
    }
    false
}

fn patch_has_delete(raw: &[u8]) -> bool {
    let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(raw) else { return false };
    let s = |k: &str| match m.get(k) {
        Some(Value::String(v)) => Some(v.as_str()),
        None | Some(Value::Null) => Some(""),
        _ => None,
    };
    let (Some(patch), Some(action)) = (s("patch"), s("action")) else { return false };
    if action.trim().eq_ignore_ascii_case("delete") {
        return true;
    }
    patch.split(";;").any(|op| op.trim().to_lowercase().starts_with("delete "))
}

/// `parseSimpleCommand`: one command line's words; None for any shell
/// chaining, redirection, subshell, command substitution, parameter
/// expansion, unquoted escape or glob, brace expansion, Windows cmd.exe
/// expansion or escape (% ^ !), new line, or unclosed quote.
pub(crate) fn parse_simple_command(cmd: &str) -> Option<Vec<String>> {
    let s = cmd.trim();
    if s.is_empty()
        || s.contains([';', '&', '|', '>', '<', '`', '\n', '\r', '\0', '%', '^', '!'])
        || s.contains("$(")
        || s.contains("${")
    {
        return None;
    }
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let runes: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < runes.len() {
        let r = runes[i];
        match quote {
            Some('\'') => {
                if r == '\'' {
                    quote = None;
                } else {
                    cur.push(r);
                }
            }
            Some(_) => {
                if r == '"' {
                    quote = None;
                } else if r == '\\' && i + 1 < runes.len() && (runes[i + 1] == '"' || runes[i + 1] == '\\') {
                    i += 1;
                    cur.push(runes[i]);
                } else if r == '$' {
                    return None;
                } else {
                    cur.push(r);
                }
            }
            None => match r {
                '\'' | '"' => {
                    quote = Some(r);
                    in_token = true;
                }
                ' ' | '\t' => {
                    if in_token {
                        tokens.push(std::mem::take(&mut cur));
                        in_token = false;
                    }
                }
                '$' | '(' | ')' | '\\' | '{' | '}' | '*' | '?' | '[' | ']' => return None,
                _ => {
                    cur.push(r);
                    in_token = true;
                }
            },
        }
        i += 1;
    }
    if quote.is_some() {
        return None;
    }
    if in_token {
        tokens.push(cur);
    }
    (!tokens.is_empty()).then_some(tokens)
}

fn resolve_within_work(clean_work: &str, base_dir: &str, p: &str) -> Option<String> {
    if clean_work.is_empty() {
        return None;
    }
    let mut p = p.trim().to_string();
    if p.is_empty() || p.contains('\0') || p.starts_with('~') {
        return None;
    }
    if p.to_lowercase().starts_with("file:") {
        p = parse_file_uri(&p)?;
    }
    if has_windows_drive_prefix(&p) && !is_abs(&p) {
        return None;
    }
    if !is_abs(&p) && (p.starts_with('/') || p.starts_with('\\')) {
        return None;
    }
    let root = if base_dir.is_empty() { clean_work } else { base_dir };
    let resolved = resolve_path(root, &p)?;
    inside_dir(clean_work, &resolved).then_some(resolved)
}

fn is_git_read_only(clean_work: &str, base_dir: &str, tokens: &[String]) -> bool {
    if tokens.len() < 2 || tokens[0] != "git" {
        return false;
    }
    let mut cur_dir = if base_dir.is_empty() { clean_work.to_string() } else { base_dir.to_string() };
    let mut i = 1;
    while i < tokens.len() && tokens[i].starts_with('-') {
        let f = tokens[i].as_str();
        match f {
            "--no-pager" | "-p" | "--paginate" | "--no-optional-locks" => i += 1,
            "-C" => {
                let Some(next) = tokens.get(i + 1) else { return false };
                let Some(d) = resolve_within_work(clean_work, &cur_dir, next) else { return false };
                cur_dir = d;
                i += 2;
            }
            _ if f.starts_with("-C") && f.len() > 2 => {
                let Some(d) = resolve_within_work(clean_work, &cur_dir, &f[2..]) else { return false };
                cur_dir = d;
                i += 1;
            }
            // -c, --config-env, --exec-path, --git-dir, --work-tree,
            // --output, --ext-diff and any unknown global flag.
            _ => return false,
        }
    }
    if i >= tokens.len() {
        return false;
    }
    validate_read_only_git(clean_work, &cur_dir, &tokens[i], &tokens[i + 1..], true).is_ok()
}

struct ShellCmdSpec {
    bool_long: HashSet<&'static str>,
    val_long: HashSet<&'static str>,
    opt_val_long: HashSet<&'static str>,
    bool_short: &'static str,
    val_short: &'static str,
    /// Legacy -<digits> (head, tail).
    allow_num: bool,
}

fn spec(
    bool_long: &[&'static str],
    val_long: &[&'static str],
    opt_val_long: &[&'static str],
    bool_short: &'static str,
    val_short: &'static str,
    allow_num: bool,
) -> ShellCmdSpec {
    ShellCmdSpec {
        bool_long: bool_long.iter().copied().collect(),
        val_long: val_long.iter().copied().collect(),
        opt_val_long: opt_val_long.iter().copied().collect(),
        bool_short,
        val_short,
        allow_num,
    }
}

static READONLY_SHELL_SPECS: LazyLock<HashMap<&'static str, ShellCmdSpec>> = LazyLock::new(|| {
    let head_tail = || {
        spec(
            &["--quiet", "--silent", "--verbose", "--zero-terminated"],
            &["--lines", "--bytes"],
            &[],
            "qvz",
            "nc",
            true,
        )
    };
    HashMap::from([
        ("pwd", spec(&[], &[], &[], "LP", "", false)),
        (
            "ls",
            spec(
                &[
                    "--all",
                    "--almost-all",
                    "--human-readable",
                    "--recursive",
                    "--reverse",
                    "--classify",
                    "--directory",
                    "--inode",
                    "--numeric-uid-gid",
                    "--no-group",
                    "--size",
                    "--full-time",
                    "--group-directories-first",
                    "--color",
                    "--no-color",
                ],
                &[
                    "--ignore",
                    "--hide",
                    "--width",
                    "--tabsize",
                    "--sort",
                    "--time",
                    "--time-style",
                    "--quoting-style",
                    "--format",
                    "--indicator-style",
                    "--block-size",
                ],
                &[
                    "--color",
                    "--classify",
                    "--sort",
                    "--time",
                    "--time-style",
                    "--quoting-style",
                    "--format",
                    "--indicator-style",
                    "--block-size",
                ],
                // Without -L / --dereference: recursive listings never
                // follow links out of the folder.
                "laAhRrtS1dFipqCGkmnosuvx",
                "IwT",
                false,
            ),
        ),
        ("stat", spec(&["--terse", "--file-system"], &["--format", "--printf"], &[], "tfx", "c", false)),
        ("wc", spec(&["--bytes", "--chars", "--lines", "--max-line-length", "--words"], &[], &[], "clmwL", "", false)),
        ("head", head_tail()),
        ("tail", head_tail()),
        (
            "cat",
            spec(
                &[
                    "--show-all",
                    "--number-nonblank",
                    "--show-ends",
                    "--number",
                    "--squeeze-blank",
                    "--show-tabs",
                    "--show-nonprinting",
                ],
                &[],
                &[],
                "AbEenstTuv",
                "",
                false,
            ),
        ),
        (
            "rg",
            spec(
                &[
                    "--ignore-case",
                    "--smart-case",
                    "--case-sensitive",
                    "--line-number",
                    "--no-line-number",
                    "--files-with-matches",
                    "--files-without-match",
                    "--count",
                    "--count-matches",
                    "--word-regexp",
                    "--line-regexp",
                    "--invert-match",
                    "--fixed-strings",
                    "--quiet",
                    "--hidden",
                    "--no-ignore",
                    "--no-ignore-vcs",
                    "--no-ignore-dot",
                    "--no-heading",
                    "--heading",
                    "--with-filename",
                    "--no-filename",
                    "--only-matching",
                    "--files",
                    "--stats",
                    "--json",
                    "--vimgrep",
                    "--column",
                    "--multiline",
                    "--multiline-dotall",
                    "--pcre2",
                    "--trim",
                    "--passthrough",
                    "--null",
                    "--null-data",
                    "--text",
                    "--binary",
                    "--one-file-system",
                    "--no-messages",
                    "--sort-files",
                    "--type-list",
                    "--version",
                ],
                &[
                    "--regexp",
                    "--glob",
                    "--iglob",
                    "--type",
                    "--type-not",
                    "--type-add",
                    "--after-context",
                    "--before-context",
                    "--context",
                    "--max-count",
                    "--max-depth",
                    "--max-filesize",
                    "--encoding",
                    "--threads",
                    "--color",
                    "--colors",
                    "--path-separator",
                    "--field-match-separator",
                    "--context-separator",
                    "--sort",
                    "--sortr",
                    "--max-columns",
                    "--engine",
                    "--replace",
                ],
                &[],
                // Without -f/--file, -L/--follow, --pre, --pre-glob,
                // --ignore-file.
                "inlcwvFQSsuUHhNo0pa.",
                "egtTABCmEjMd",
                false,
            ),
        ),
        (
            "grep",
            spec(
                &[
                    "--extended-regexp",
                    "--fixed-strings",
                    "--basic-regexp",
                    "--perl-regexp",
                    "--ignore-case",
                    "--no-ignore-case",
                    "--invert-match",
                    "--word-regexp",
                    "--line-regexp",
                    "--count",
                    "--files-without-match",
                    "--files-with-matches",
                    "--with-filename",
                    "--no-filename",
                    "--line-number",
                    "--quiet",
                    "--silent",
                    "--no-messages",
                    "--recursive",
                    "--only-matching",
                    "--byte-offset",
                    "--null",
                    "--text",
                    "--binary",
                    "--color",
                ],
                &[
                    "--regexp",
                    "--after-context",
                    "--before-context",
                    "--context",
                    "--max-count",
                    "--include",
                    "--exclude",
                    "--exclude-dir",
                    "--label",
                    "--binary-files",
                ],
                &["--color", "--binary-files"],
                // Without -f/--file, -R/--dereference-recursive,
                // --exclude-from.
                "EFGPivwxcLlHhnqsrIobZ",
                "eABCm",
                false,
            ),
        ),
    ])
});

fn is_ascii_uint(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_shell_read_only(clean_work: &str, base_dir: &str, tokens: &[String]) -> bool {
    let base = tokens[0].as_str();
    let args = &tokens[1..];
    let Some(spec) = READONLY_SHELL_SPECS.get(base) else { return false };
    let mut saw: HashSet<String> = HashSet::new();
    let mut pos: Vec<&str> = Vec::new();
    let mut after_dash_dash = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if after_dash_dash {
            pos.push(a);
            i += 1;
            continue;
        }
        if a == "--" {
            after_dash_dash = true;
            i += 1;
            continue;
        }
        if a == "-" || a.starts_with('~') {
            return false;
        }
        if a.starts_with("--") {
            let (name, has_eq) = match a.find('=') {
                Some(eq) => (&a[..eq], true),
                None => (a, false),
            };
            if !has_eq && spec.bool_long.contains(name) || spec.opt_val_long.contains(name) {
                saw.insert(name.to_string());
            } else if spec.val_long.contains(name) {
                saw.insert(name.to_string());
                if !has_eq {
                    if i + 1 >= args.len() {
                        return false;
                    }
                    i += 1;
                }
            } else {
                return false;
            }
            i += 1;
            continue;
        }
        if a.starts_with('-') && a.len() > 1 {
            if spec.allow_num && is_ascii_uint(&a[1..]) {
                i += 1;
                continue;
            }
            let b = a.as_bytes();
            let mut j = 1;
            while j < b.len() {
                let ch = b[j];
                if spec.bool_short.as_bytes().contains(&ch) {
                    saw.insert(format!("-{}", ch as char));
                    j += 1;
                    continue;
                }
                if spec.val_short.as_bytes().contains(&ch) {
                    saw.insert(format!("-{}", ch as char));
                    if j == b.len() - 1 {
                        if i + 1 >= args.len() {
                            return false;
                        }
                        i += 1;
                    }
                    // Any bytes after it in this word are its value (-Tmake,
                    // -n20), never more short flags.
                    break;
                }
                return false;
            }
            i += 1;
            continue;
        }
        pos.push(a);
        i += 1;
    }
    if base == "pwd" {
        return pos.is_empty();
    }
    let mut path_args = &pos[..];
    if base == "rg" || base == "grep" {
        let explicit_pattern = saw.contains("-e") || saw.contains("--regexp");
        let files_flag = base == "rg" && (saw.contains("--files") || saw.contains("--type-list"));
        if !explicit_pattern && !files_flag {
            if pos.is_empty() {
                return false;
            }
            path_args = &pos[1..];
        }
    } else if base != "ls" && path_args.is_empty() {
        // stat, wc, head, tail and cat take at least one file of the folder.
        return false;
    }
    path_args.iter().all(|p| resolve_within_work(clean_work, base_dir, p).is_some())
}

/// `shellEffectiveCwd`: the folder a shell call runs in, from its input's
/// cwd (any of the names agents give it), inside clean_work; None when it
/// is outside, or the input is no JSON object.
pub(super) fn shell_effective_cwd(clean_work: &str, raw: &[u8]) -> Option<String> {
    if clean_work.is_empty() {
        return None;
    }
    if raw.is_empty() {
        return Some(clean_work.to_string());
    }
    let in_ = match serde_json::from_slice::<Value>(raw).ok()? {
        Value::Object(m) => m,
        Value::Null => Map::new(),
        _ => return None,
    };
    let mut effective = clean_work.to_string();
    let mut set = false;
    for k in ["cwd", "Cwd", "working_directory", "workingDirectory", "dir", "directory"] {
        let d = match in_.get(k) {
            Some(Value::String(s)) => s.trim(),
            None | Some(Value::Null) => "",
            _ => return None,
        };
        if d.is_empty() {
            continue;
        }
        let res = resolve_within_work(clean_work, clean_work, d)?;
        if !set {
            effective = res;
            set = true;
        }
    }
    Some(effective)
}

/// `actionPaths`: the paths act names, and those its input names (made
/// absolute by its cwd), each once.
pub(crate) fn action_paths(act: &ToolAction) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |p: String| {
        let p = normalize_input_path(&p);
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    };
    for p in &act.paths {
        add(p.clone());
    }
    let Ok(Value::Object(in_)) = serde_json::from_slice::<Value>(&act.raw) else { return out };
    let base_cwd = ["cwd", "Cwd", "working_directory", "workingDirectory"]
        .iter()
        .find_map(|k| in_.get(*k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("")
        .to_string();
    let resolve_rel = |p: &str| -> String {
        let p = normalize_input_path(p);
        if !p.is_empty()
            && !base_cwd.is_empty()
            && !p.to_lowercase().starts_with("file:")
            && !is_abs(&p)
            && !p.starts_with('/')
            && !p.starts_with('\\')
            && !p.starts_with('~')
            && !has_windows_drive_prefix(&p)
        {
            return format!("{base_cwd}{}{p}", std::path::MAIN_SEPARATOR);
        }
        p
    };
    for k in [
        "path",
        "file_path",
        "filePath",
        "TargetFile",
        "target_file",
        "AbsolutePath",
        "absolute_path",
        "source",
        "destination",
        "new_path",
        "dir",
        "directory",
        "file",
        "filename",
    ] {
        if let Some(v) = in_.get(k).and_then(Value::as_str) {
            add(resolve_rel(v));
        }
    }
    if !base_cwd.is_empty() {
        add(base_cwd.clone());
    }
    for k in ["paths", "files"] {
        for item in raw_list(in_.get(k)) {
            if let Some(s) = item.as_str() {
                add(resolve_rel(s));
            }
        }
    }
    for item in raw_list(in_.get("edits")) {
        if let Value::Object(m) = &item {
            for k in [
                "path",
                "file_path",
                "filePath",
                "file",
                "TargetFile",
                "target_file",
                "source",
                "destination",
                "new_path",
            ] {
                if let Some(s) = m.get(k).and_then(Value::as_str)
                    && !s.trim().is_empty()
                {
                    add(resolve_rel(s));
                }
            }
        }
    }
    for item in raw_list(in_.get("queries")) {
        if let Value::Object(m) = &item {
            for k in ["path", "dir", "directory"] {
                if let Some(s) = m.get(k).and_then(Value::as_str)
                    && !s.trim().is_empty()
                {
                    add(resolve_rel(s));
                }
            }
            for p in raw_list(m.get("paths")) {
                if let Some(s) = p.as_str() {
                    add(resolve_rel(s));
                }
            }
        }
    }
    out
}

/// `rawList`: v as a list, or a string that holds one in JSON.
pub(crate) fn raw_list(v: Option<&Value>) -> Vec<Value> {
    match v {
        Some(Value::Array(a)) => a.clone(),
        Some(Value::String(s)) => serde_json::from_str::<Vec<Value>>(s.trim()).unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn normalize_input_path(p: &str) -> String {
    let p = p.trim();
    if p.to_lowercase().starts_with("file:")
        && let Some(parsed) = parse_file_uri(p)
    {
        return parsed;
    }
    p.to_string()
}

fn paths_within_workspace(clean_work: &str, paths: &[String]) -> bool {
    !paths.is_empty() && paths.iter().all(|p| inside_dir(clean_work, p))
}
