//! The CLI's words in the owner's language (Go's lang.go, lang_table.go).
//! What a person reads (help, progress, status lines, errors and hints) is in
//! Chinese on a Chinese system; -o json is never touched. The help is
//! replaced in place (lang_zh::HELP), and what commands print in text mode
//! passes through a [`Translator`], which rewrites each known English
//! sentence (lang_zh::CATALOG, its %-verbs matching anything) into the
//! Chinese one, the matched parts carried over. A sentence not in the
//! catalog stays as it was.

use std::sync::LazyLock;

use regex::Regex;

use crate::cobra::Cmd;
use crate::lang_zh::{CATALOG, FLAGS, HELP};

pub(crate) const ZH: &str = "zh-CN";

/// "zh-CN" or "en", from --lang's value, the environment and the system.
pub(crate) fn language(flag: &str) -> &'static str {
    let chosen = |v: &str| -> Option<&'static str> {
        let norm = v.trim().to_lowercase();
        match norm.as_str() {
            "" | "auto" => None,
            n => Some(if n.starts_with("zh") { ZH } else { "en" }),
        }
    };
    if let Some(l) = chosen(flag).or_else(|| chosen(&aide_base::brandenv::get("LANG"))) {
        return l;
    }
    let system = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
        .unwrap_or_else(system_language);
    if system.to_lowercase().starts_with("zh") { ZH } else { "en" }
}

/// The user's display language ("zh-CN") on Windows, "" elsewhere or when
/// unknown.
#[cfg(not(windows))]
fn system_language() -> String {
    String::new()
}

#[cfg(windows)]
fn system_language() -> String {
    use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
    let (mut count, mut size) = (0u32, 0u32);
    // SAFETY: the first call asks for the size only; the second gets a
    // buffer of that size.
    unsafe {
        if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, std::ptr::null_mut(), &mut size) == 0 {
            return String::new();
        }
        let mut buf = vec![0u16; size as usize];
        if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, buf.as_mut_ptr(), &mut size) == 0 {
            return String::new();
        }
        String::from_utf16_lossy(buf.split(|c| *c == 0).next().unwrap_or(&[]))
    }
}

/// --lang's value in args, read before they are parsed: help is printed
/// without running any command.
pub(crate) fn lang_arg(args: &[String]) -> &str {
    for (i, a) in args.iter().enumerate() {
        if let Some(v) = a.strip_prefix("--lang=") {
            return v;
        }
        if a == "--lang"
            && let Some(v) = args.get(i + 1)
        {
            return v;
        }
    }
    ""
}

/// Puts the help of root and its commands in Chinese.
pub(crate) fn localize(root: &mut Cmd) {
    fn walk(c: &mut Cmd, path: &str) {
        let path = if path.is_empty() { c.name().to_string() } else { format!("{path} {}", c.name()) };
        if let Some((_, short, long)) = HELP.iter().find(|h| h.0 == path) {
            c.short = short;
            if !long.is_empty() {
                c.long = long;
            }
        }
        for f in c.flags.iter_mut().chain(&mut c.persistent) {
            if let Some((_, zh)) = FLAGS.iter().find(|x| x.0 == f.usage) {
                f.usage = zh;
            }
        }
        // Go lists them to do this, which sorts them.
        c.subs.sort_by_key(|s| s.name());
        // cobra adds these two as it runs, after Go localized the others:
        // they stay in English there, so here.
        for s in c.subs.iter_mut().filter(|s| !matches!(s.name(), "help" | "completion")) {
            walk(s, &path);
        }
    }
    walk(root, "");
    root.zh = true;
}

/// Rewrites what it is given with the catalog, a line at a time.
#[derive(Default)]
pub(crate) struct Translator {
    table: TableState,
    /// A line begun and not yet ended: a sentence is read whole.
    part: String,
}

impl Translator {
    /// What to write for s, now.
    pub fn write(&mut self, s: &str) -> String {
        self.part.push_str(s);
        let Some(end) = self.part.rfind('\n') else {
            return String::new();
        };
        let rest = self.part.split_off(end + 1);
        let whole = std::mem::replace(&mut self.part, rest);
        translate_lines(&whole, &mut self.table)
    }

    /// A line begun and not ended (a prompt, the last words of a command).
    pub fn flush(&mut self, translated: bool) -> String {
        let s = std::mem::take(&mut self.part);
        if translated { translate_lines(&s, &mut self.table) } else { s }
    }
}

struct Rule {
    re: Regex,
    zh: &'static str,
    len: usize,
}

/// The catalog as rules: each %-verb matches anything (the shortest), or to
/// the line's end when the sentence ends with one; longer sentences first,
/// so that one containing another wins.
static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let verb = Regex::new(r"%[-+# 0-9.]*[sqdvf]").unwrap();
    let mut rules: Vec<Rule> = CATALOG
        .iter()
        .map(|(en, zh)| {
            let mut re = String::new();
            let mut at = 0;
            for m in verb.find_iter(en) {
                re.push_str(&quote_meta(&en[at..m.start()]));
                at = m.end();
                re.push_str(match m.as_str() {
                    v if v.ends_with('d') => r"(-?\d+)",
                    _ if at == en.len() => "(.+)",
                    _ => "(.+?)",
                });
            }
            re.push_str(&quote_meta(&en[at..]));
            Rule { re: Regex::new(&re).unwrap(), zh, len: re.len() }
        })
        .collect();
    rules.sort_by_key(|r| std::cmp::Reverse(r.len));
    rules
});

/// regexp.QuoteMeta: the rules are sorted by the length it gives.
fn quote_meta(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if r"\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// zh with ${n} for what the rule's n-th verb matched.
fn expand(zh: &str, groups: &regex::Captures<'_>) -> String {
    let mut out = String::new();
    let mut rest = zh;
    while let Some(i) = rest.find("${") {
        let (n, tail) = match rest[i + 2..].split_once('}') {
            Some((n, tail)) if n.parse::<usize>().is_ok() => (n.parse().unwrap(), tail),
            _ => {
                out.push_str(&rest[..i + 2]);
                rest = &rest[i + 2..];
                continue;
            }
        };
        out.push_str(&rest[..i]);
        out.push_str(groups.get(n).map(|m: regex::Match<'_>| m.as_str()).unwrap_or(""));
        rest = tail;
    }
    out + rest
}

fn translate_lines(s: &str, table: &mut TableState) -> String {
    let mut out = String::new();
    for l in s.split_inclusive('\n') {
        table.see(l);
        let mut l = translate_cells(translate_header(l.into()), &table.cols);
        for r in RULES.iter() {
            if r.re.is_match(&l) {
                l = r.re.replace_all(&l, |c: &regex::Captures<'_>| expand(r.zh, c)).into_owned();
            }
        }
        out.push_str(&l);
    }
    out
}

// ---------------------------------------------------------------------------
// Tables. They are aligned by characters, and a Chinese character takes two
// columns, so a table is translated after it is aligned: a header line (all
// capitals) word by word, and in the rows only a cell that is, whole, one of
// the words below; never a title, a name or anything a person wrote. Each
// keeps the column its English took: padded with spaces when narrower,
// taking from the spaces after it when wider, left in English when there is
// no room.

/// The column names, the longer phrases first.
const HEADERS: &[(&str, &str)] = &[
    ("DSH NATIVE SESSION (READ-ONLY)", "DSH 原生会话（只读）"),
    ("LAST ACTIVITY", "最近活动"),
    ("LAST EVENT", "最近事件"),
    ("NOW / LAST", "现在/最近"),
    ("SENT BY", "派活方"),
    ("DESCRIPTION", "说明"),
    ("WORKSPACE", "工作区"),
    ("SESSIONS", "会话数"),
    ("ADDRESS", "地址"),
    ("DEFAULT", "默认"),
    ("MACHINE", "机器"),
    ("PROJECT", "项目"),
    ("SESSION", "会话"),
    ("AGENTS", "Agent"),
    ("FAILED", "失败"),
    ("FOLDER", "目录"),
    ("MODELS", "模型"),
    ("RESETS", "重置"),
    ("WINDOW", "窗口"),
    ("AGENT", "Agent"),
    ("STATE", "状态"),
    ("TITLE", "标题"),
    ("TURNS", "回合"),
    ("DONE", "完成"),
    ("KIND", "类型"),
    ("NAME", "名字"),
    ("NOTE", "备注"),
    ("TIER", "档位"),
    ("USED", "已用"),
    ("OS", "系统"),
];

/// The words a whole cell may be.
const CELLS: &[(&str, &str)] = &[
    ("queued", "排队中"),
    ("running", "运行中"),
    ("waiting input", "等你回答"),
    ("waiting approval", "等你审批"),
    ("done unseen", "已完成未看"),
    ("done", "已完成"),
    ("failed", "出错"),
    ("interrupted", "已中断"),
    ("archived", "已归档"),
    ("unknown", "未知"),
    ("idle", "空闲"),
    ("ended", "已结束"),
    ("online", "在线"),
    ("offline", "离线"),
    ("due", "已到"),
    ("(not mailable)", "（不可寄信）"),
];

/// The cells made of such words (docs/session-states.md's lines, a reset
/// time); ${n} is translated too when it is one.
static CELL_RULES: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    [
        (r"^lost · last known (.+) · (\S+) ago$", "失联 · 最后已知 ${1} · ${2}前"),
        (r"^lost · last known (.+)$", "失联 · 最后已知 ${1}"),
        (r"^(.+)\? · machine not answering$", "${1}？· 机器未应答"),
        (r"^(.+) · quiet (\S+)$", "${1} · ${2} 无新事件"),
        (r"^(.+) · catching up$", "${1} · 正在同步"),
        (r"^(.+) \(not mailable\)$", "${1}（不可寄信）"),
        (r"^in (\d+[hm][\dm]*)$", "${1}后"),
        (r"^(\S+) ago$", "${1}前"),
    ]
    .into_iter()
    .map(|(re, zh)| (Regex::new(re).unwrap(), zh))
    .collect()
});

/// How many columns s takes on a terminal.
fn width(s: &str) -> usize {
    s.chars()
        .map(|c| match c as u32 {
            0x1100..=0x115f
            | 0x2e80..=0xa4cf
            | 0xac00..=0xd7a3
            | 0xf900..=0xfaff
            | 0xfe30..=0xfe4f
            | 0xff00..=0xff60
            | 0xffe0..=0xffe6 => 2,
            _ => 1,
        })
        .sum()
}

/// Puts zh where en was in line at i, keeping the columns after it where
/// they were; None when there is no room.
fn fit(line: &str, i: usize, en: &str, zh: &str) -> Option<String> {
    let (before, rest) = (&line[..i], &line[i + en.len()..]);
    let (was, is) = (width(en), width(zh));
    if was >= is {
        return Some(format!("{before}{zh}{}{rest}", " ".repeat(was - is)));
    }
    let over = is - was;
    let trimmed = rest.trim_start_matches(' ');
    let spaces = rest.len() - trimmed.len();
    if trimmed.is_empty() || trimmed == "\n" {
        return Some(format!("{before}{zh}{rest}")); // the last column: nothing after it to keep
    }
    // Still two spaces between the columns.
    (spaces >= over + 2).then(|| format!("{before}{zh}{}", &rest[over..]))
}

/// The columns whose cells may be state words.
const STATE_COLUMNS: &[&str] = &["STATE", "LAST ACTIVITY", "LAST EVENT", "RESETS"];

static HEADER_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][A-Z0-9 /()_-]*[A-Z)]\s*$").unwrap());
static CELL_GAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\t\n\f\r ](?:[\t\n\f\r ]?[^\t\n\f\r ])*").unwrap());

/// What a writer saw of the table it is printing: the columns its state
/// cells start at (from its header), until a blank line.
#[derive(Default)]
struct TableState {
    cols: Vec<usize>,
}

/// Where word stands by itself in line, from from.
fn find_word(line: &str, word: &str, mut from: usize) -> Option<usize> {
    let b = line.as_bytes();
    while let Some(i) = line[from..].find(word) {
        let (i, end) = (from + i, from + i + word.len());
        if (i == 0 || b[i - 1] == b' ') && (end == b.len() || b[end] == b' ' || b[end] == b'\n') {
            return Some(i);
        }
        from = end;
    }
    None
}

impl TableState {
    /// Notes a header line's state columns, or forgets them at a blank one.
    fn see(&mut self, line: &str) {
        if line.trim().is_empty() {
            self.cols.clear();
        } else if HEADER_LINE.is_match(line) && line.contains("  ") {
            self.cols.clear();
            for c in STATE_COLUMNS {
                let mut from = 0;
                while let Some(i) = find_word(line, c, from) {
                    self.cols.push(width(&line[..i]));
                    from = i + c.len();
                }
            }
        }
    }
}

/// A table's header line in Chinese.
fn translate_header(mut line: String) -> String {
    if !HEADER_LINE.is_match(&line) || !line.contains("  ") {
        return line;
    }
    for (en, zh) in HEADERS {
        let mut from = 0;
        while let Some(i) = find_word(&line, en, from) {
            match fit(&line, i, en, zh) {
                Some(next) => {
                    from = i + zh.len();
                    line = next;
                }
                None => from = i + en.len(),
            }
        }
    }
    line
}

/// A row's state words in Chinese: whole cells, in the state columns of the
/// table's header only.
fn translate_cells(mut line: String, cols: &[usize]) -> String {
    if cols.is_empty() || !line.contains("  ") {
        return line;
    }
    let cells: Vec<(usize, usize)> = CELL_GAP.find_iter(&line).map(|m| (m.start(), m.end())).collect();
    for (a, b) in cells.into_iter().rev() {
        // From the right: the earlier positions stay.
        if !cols.contains(&width(&line[..a])) {
            continue;
        }
        let cell = line[a..b].to_string();
        let zh = translate_cell(&cell);
        if zh != cell
            && let Some(l) = fit(&line, a, &cell, &zh)
        {
            line = l;
        }
    }
    line
}

fn translate_cell(cell: &str) -> String {
    if let Some((_, zh)) = CELLS.iter().find(|c| c.0 == cell) {
        return zh.to_string();
    }
    for (re, zh) in CELL_RULES.iter() {
        let Some(m) = re.captures(cell) else { continue };
        let mut out = zh.to_string();
        for g in (1..m.len()).rev() {
            out = out.replace(&format!("${{{g}}}"), &translate_cell(&m[g]));
        }
        return out;
    }
    cell.into()
}

/// text/tabwriter's output for text, its columns ended by tabs, padding
/// spaces apart (NewWriter(w, 0, 0, padding, ' ', 0)).
pub(crate) fn tabulate(text: &str, padding: usize) -> String {
    let lines: Vec<Vec<&str>> =
        text.split_inclusive('\n').map(|l| l.trim_end_matches('\n').split('\t').collect()).collect();
    let mut out = String::new();
    columns(&lines, padding, &mut Vec::new(), &mut out);
    out
}

/// Lays out lines, the widths of the columns before known: a column is a run
/// of lines that have a cell ended by a tab there.
fn columns(lines: &[Vec<&str>], padding: usize, widths: &mut Vec<usize>, out: &mut String) {
    let column = widths.len();
    let has = |l: &Vec<&str>| column + 1 < l.len();
    let mut rest = lines;
    while let Some(first) = rest.iter().position(has) {
        write_lines(&rest[..first], widths, out);
        rest = &rest[first..];
        let n = rest.iter().position(|l| !has(l)).unwrap_or(rest.len());
        let w = rest[..n].iter().map(|l| l[column].chars().count()).max().unwrap_or(0);
        widths.push(w + padding);
        columns(&rest[..n], padding, widths, out);
        widths.pop();
        rest = &rest[n..];
    }
    write_lines(rest, widths, out);
}

fn write_lines(lines: &[Vec<&str>], widths: &[usize], out: &mut String) {
    for l in lines {
        for (j, c) in l.iter().enumerate() {
            out.push_str(c);
            if let Some(w) = widths.get(j) {
                out.push_str(&" ".repeat(w.saturating_sub(c.chars().count())));
            }
        }
        out.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn translate(s: &str) -> String {
        translate_lines(s, &mut TableState::default())
    }

    #[test]
    fn lang_of_the_arguments() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(lang_arg(&v(&["auth", "--lang", "zh-CN", "status"])), "zh-CN");
        assert_eq!(lang_arg(&v(&["--lang=en"])), "en");
        assert_eq!(language("zh-CN"), "zh-CN");
        assert_eq!(language("en"), "en");
    }

    #[test]
    fn sentences_in_chinese() {
        for (en, zh) in [
            (
                "Logged in to owner as \"client@box\". Run `aide project list` to see where it can work.\n",
                "已登录到 owner，名字为 \"client@box\"。运行 `aide project list` 查看它可以在哪里工作。\n",
            ),
            (
                "error: which server? give your server's address (relay.example.com) or a connection address (relay.example.com/o_…), or set $AIDE_SERVER\n",
                "错误：哪台服务器？请给出服务器地址（relay.example.com）或连接地址（relay.example.com/o_…），或设置 $AIDE_SERVER\n",
            ),
            (
                "3 message(s) wait in your inbox: aide message list\n",
                "收件箱里有 3 条消息等你处理：aide message list\n",
            ),
            (
                "✓ grant       v1 · all machines, all projects · all agents · sees own sessions · doesn't expire\n",
                "✓ 授权        v1 · 全部机器、全部项目 · 全部 agent · 只看自己的会话 · 不过期\n",
            ),
            ("something nobody translated\n", "something nobody translated\n"),
        ] {
            assert_eq!(translate(en), zh);
        }
        assert!(CATALOG.iter().all(|(en, zh)| !en.is_empty() && !zh.is_empty()));
    }

    /// Tables keep their columns in Chinese: the header and the state cells
    /// are translated where they stand; a title that happens to say
    /// "running" is not.
    #[test]
    fn tables_keep_their_columns() {
        let en = tabulate(
            "SESSION\tTITLE\tSTATE\tPROJECT\tAGENT\tTURNS\tNOW / LAST\n\
             s_1\trunning\trunning · quiet 12m\tweb\tclaude\t2\tBash\n\
             s_22\tfix the page\tlost · last known running · 7m ago\tweb\tcodex\t1\t-\n\
             s_3\tdone\tdone\tapi\tgemini\t1\tok\n",
            3,
        );
        let zh = translate(&en);
        let (en, zh): (Vec<&str>, Vec<&str>) = (en.lines().collect(), zh.lines().collect());
        assert!(zh[0].starts_with("会话") && zh[0].contains("状态") && zh[0].contains("现在/最近"), "{}", zh[0]);
        let col = |l: &str, n: usize| width(&l[..CELL_GAP.find_iter(l).nth(n).unwrap().start()]);
        for i in 0..zh.len() {
            for n in 1..7 {
                assert_eq!(col(zh[i], n), col(en[i], n), "line {i} cell {n}:\n{}\n{}", en[i], zh[i]);
            }
        }
        assert!(zh[1].contains("s_1       running ") && zh[1].contains("运行中 · 12m 无新事件"), "{}", zh[1]);
        assert!(zh[2].contains("失联 · 最后已知 运行中 · 7m前"), "{}", zh[2]);
        assert!(zh[3].contains("s_3       done           已完成"), "{}", zh[3]);
    }

    /// A table printed in pieces through the writer, and a prompt after it.
    #[test]
    fn a_line_is_read_whole() {
        let mut t = Translator::default();
        let mut out = String::new();
        for p in ["SESSION   TITLE  ", "   STATE         NOW / LAST\n", "s_1       running   done un", "seen   hi\n"] {
            out.push_str(&t.write(p));
        }
        out.push_str(&t.write("Password: "));
        assert!(!out.is_empty() && !out.contains("密码"), "{out}");
        out.push_str(&t.flush(true));
        for want in ["会话", "状态", "s_1       running   已完成未看", "密码："] {
            assert!(out.contains(want), "lacks {want:?}:\n{out}");
        }
    }

    #[test]
    fn columns_as_tabwriter_has_them() {
        assert_eq!(tabulate("a\tbb\tc\nxxx\t\ty\n", 3), "a     bb   c\nxxx        y\n");
        // A line without the column ends it.
        assert_eq!(tabulate("aaaa\tb\nplain\nc\td\n", 2), "aaaa  b\nplain\nc  d\n");
        assert_eq!(tabulate("m\t-\t\n", 3), "m   -   \n");
    }
}
