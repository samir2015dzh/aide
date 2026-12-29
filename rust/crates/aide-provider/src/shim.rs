//! `shim_windows.go`: what runs a program on Windows. cmd.exe reads the
//! command line of a .cmd or .bat file by rules no quoting of arguments
//! can satisfy, so such a file never runs: an npm shim gives way to the
//! program it starts (node and its script, or a native program), a Volta
//! shim to Volta itself, which resolves the program the shim is named for,
//! and anything else is refused. Built on Windows (and in tests, which
//! read shims as files anywhere); elsewhere what runs is bin itself.

use std::sync::LazyLock;

use regex::bytes::Regex;

use crate::Error;

/// `npmTarget`: what an npm shim starts: its last "%dp0%\…", relative to
/// the shim's folder.
static NPM_TARGET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""%dp0%\\([^"]+)""#).expect("npm shim regexp"));

/// `voltaRun`: all a Volta shim does: Volta runs the program the shim is
/// named for. Volta 2.0.2's format is the only one besides npm's tested;
/// pnpm's and yarn's shims are their own, refused as batch files.
static VOLTA_RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^volta run %~n0 %\*\r?$").expect("volta shim regexp"));

/// Path separators: Windows takes both.
fn is_sep(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

/// `filepath.Base` (for a path that is not empty or all separators).
fn base(p: &str) -> &str {
    let p = p.trim_end_matches(is_sep);
    p.rfind(is_sep).map_or(p, |i| &p[i + 1..])
}

/// `filepath.Ext`: from the last dot of the last element; "" for none.
pub(crate) fn ext(p: &str) -> &str {
    let b = p.rfind(is_sep).map_or(p, |i| &p[i + 1..]);
    b.rfind('.').map_or("", |i| &b[i..])
}

/// `filepath.Dir`.
fn dir(p: &str) -> String {
    let i = p.rfind(is_sep).map_or(0, |i| i + 1);
    let d = aide_base::paths::clean(&p[..i]);
    if d.is_empty() { ".".into() } else { d }
}

fn is_file(p: &str) -> bool {
    std::fs::metadata(p).is_ok_and(|st| !st.is_dir())
}

/// `executable` on Windows: the program p names: p itself when it ends in
/// .exe, .com or .cmd, else p.exe, else p.cmd (an npm shim, which
/// startable follows); "" for none.
pub(crate) fn executable(p: &str) -> String {
    match ext(p).to_ascii_lowercase().as_str() {
        ".exe" | ".com" | ".cmd" => return if is_file(p) { p.to_string() } else { String::new() },
        _ => {}
    }
    for e in [".exe", ".cmd"] {
        let q = format!("{p}{e}");
        if is_file(&q) {
            return q;
        }
    }
    String::new()
}

/// `startable`: what runs bin with args: bin found on the login shell's
/// PATH when it names no folder (or with the extension it was named
/// without), and an npm or Volta shim followed to what it starts.
#[cfg(windows)]
pub(crate) fn startable(bin: &str, args: &[String]) -> Result<(String, Vec<String>), Error> {
    let look = |name: &str| crate::look_path(name, &aide_proc::shellenv::path(), &[]);
    let bin = if !bin.contains(['\\', '/']) {
        Some(look(bin)).filter(|p| !p.is_empty()).unwrap_or_else(|| bin.to_string())
    } else {
        Some(executable(bin)).filter(|p| !p.is_empty()).unwrap_or_else(|| bin.to_string()) // named without its extension
    };
    follow(&bin, args, || look("volta"), || look("node"))
}

/// The rest of `startable` once bin is the file that runs: an npm or Volta
/// shim gives way, other batch files are refused, any other program runs
/// itself. volta and node find those programs on the PATH ("" for none).
pub(crate) fn follow(
    bin: &str,
    args: &[String],
    volta: impl FnOnce() -> String,
    node: impl FnOnce() -> String,
) -> Result<(String, Vec<String>), Error> {
    match ext(bin).to_ascii_lowercase().as_str() {
        ".cmd" | ".bat" => {}
        _ => return Ok((bin.to_string(), args.to_vec())),
    }
    let b = std::fs::read(bin).map_err(|e| Error::new(format!("open {bin}: {}", aide_base::gofile::errno_text(&e))))?;
    if VOLTA_RUN.is_match(&b) {
        let v = volta();
        if v.is_empty() {
            return Err(Error::new(format!("{bin} is a Volta shim, and volta is not on the PATH")));
        }
        let name = base(bin);
        let name = &name[..name.len() - ext(name).len()];
        let mut out = vec!["run".to_string(), name.to_string()];
        out.extend(args.iter().cloned());
        return Ok((v, out));
    }
    let Some(m) = NPM_TARGET.captures_iter(&b).last() else {
        return Err(Error::new(format!(
            "{bin} is a batch file, which Aide does not run (it follows npm's and Volta's shims only)"
        )));
    };
    let folder = dir(bin);
    let target = aide_base::paths::join(&[&folder, &String::from_utf8_lossy(&m[1])]);
    if ext(&target).eq_ignore_ascii_case(".exe") {
        return Ok((target, args.to_vec()));
    }
    let mut n = aide_base::paths::join(&[&folder, "node.exe"]);
    if !is_file(&n) {
        n = node();
        if n.is_empty() {
            return Err(Error::new(format!("{bin} runs a node script, and node is not on the PATH")));
        }
    }
    let mut out = vec![target];
    out.extend(args.iter().cloned());
    Ok((n, out))
}

#[cfg(test)]
mod tests;
