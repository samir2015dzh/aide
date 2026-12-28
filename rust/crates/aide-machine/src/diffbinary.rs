//! `diffbinary.go` (M3.3): a diff without the bytes of big binary files.
//! A changed 200 MiB model weighs 270 MiB of base85 in `git diff
//! --binary`, page after page that no viewer shows (工单 #297 #3).

use std::sync::LazyLock;

use crate::Result;
use crate::workspace::{Ctx, git};

/// `bigBinary`: how big a binary file may be, before or after, for its
/// diff to carry the file itself; a bigger one gets git's one line "Binary
/// files … differ", and the diff's stat still counts it.
pub(crate) const BIG_BINARY: i64 = 1 << 20;

/// `maxBigBinaryArgs`: bounds the pathspecs the big binaries add to a git
/// command line (Windows takes 32 KiB); past it, no binary file's bytes
/// are in the diff.
const MAX_BIG_BINARY_ARGS: usize = 16 << 10;

static STAT_BIN: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\| *Bin (\d+) -> (\d+) bytes$").unwrap());

/// `diffCommands`: the git commands whose output, one after the other, is
/// the diff between revs (two commits, or one and dir's files): `git diff
/// --binary`, but with each binary file bigger than BIG_BINARY left out of
/// it and shown at the end, without its bytes.
pub(crate) async fn diff_commands(ctx: &Ctx, dir: &str, revs: &[&str]) -> Result<Vec<Vec<String>>> {
    let diff = |args: &[&str]| -> Vec<String> {
        std::iter::once("diff").chain(args.iter().copied()).map(String::from).collect()
    };
    let mut bin = vec!["--binary"];
    bin.extend_from_slice(revs);
    let whole = diff(&bin);
    let big = big_binaries(ctx, dir, revs).await?;
    if big.is_empty() {
        return Ok(vec![whole]);
    }
    let n: usize = big.iter().map(|p| p.len() + ":(exclude,top,literal)".len() + 1).sum();
    if n > MAX_BIG_BINARY_ARGS {
        return Ok(vec![diff(revs)]);
    }
    let mut rest = whole;
    rest.extend(["--".into(), ":(top)".into()]);
    let mut only = diff(revs);
    only.push("--".into());
    for p in &big {
        rest.push(format!(":(exclude,top,literal){p}"));
        only.push(format!(":(top,literal){p}"));
    }
    Ok(vec![rest, only])
}

/// `bigBinaries`: the paths, from the top of the repository, of the binary
/// files that differ between revs and that are bigger than BIG_BINARY on
/// either side. `git diff --numstat` names the binary files exactly (its
/// "-" counts), and --stat, which lists the same files in the same order,
/// gives their sizes.
pub(crate) async fn big_binaries(ctx: &Ctx, dir: &str, revs: &[&str]) -> Result<Vec<String>> {
    let mut args = vec!["diff", "--no-renames", "--numstat", "-z"];
    args.extend_from_slice(revs);
    let num = git(ctx, dir, &args).await?;
    let mut paths = Vec::new();
    let mut binary = Vec::new();
    for rec in num.strip_suffix('\0').unwrap_or(&num).split('\0') {
        if rec.is_empty() {
            continue;
        }
        let f: Vec<&str> = rec.splitn(3, '\t').collect();
        if f.len() != 3 {
            continue;
        }
        paths.push(f[2].to_string());
        binary.push(f[0] == "-" && f[1] == "-");
    }
    if !binary.iter().any(|b| *b) {
        return Ok(Vec::new());
    }
    let mut args = vec!["diff", "--no-renames", "--stat=100000,100000", "--stat-count=1000000"];
    args.extend_from_slice(revs);
    let st = git(ctx, dir, &args).await?;
    let lines: Vec<&str> = st.split('\n').collect();
    let mut big = Vec::new();
    for (i, p) in paths.into_iter().enumerate() {
        if !binary[i] || i >= lines.len() {
            continue;
        }
        let Some(m) = STAT_BIN.captures(lines[i].trim_end_matches(' ')) else { continue };
        let a: i64 = m[1].parse().unwrap_or(0);
        let b: i64 = m[2].parse().unwrap_or(0);
        if a.max(b) > BIG_BINARY {
            big.push(p);
        }
    }
    Ok(big)
}
