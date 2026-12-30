//! The parts of Go's `path/filepath` these packages use, on strings as
//! Go's are.

pub(crate) const SEP: char = if cfg!(windows) { '\\' } else { '/' };

pub(crate) fn is_sep(c: u8) -> bool {
    c == b'/' || cfg!(windows) && c == b'\\'
}

/// `filepath.Clean`.
pub(crate) fn clean(p: &str) -> String {
    aide_base::paths::clean(p)
}

/// `filepath.Join`.
pub(crate) fn join(elems: &[&str]) -> String {
    aide_base::paths::join(elems)
}

/// `filepath.IsAbs`.
pub(crate) fn is_abs(p: &str) -> bool {
    std::path::Path::new(p).is_absolute()
}

/// `filepath.Abs`: p joined to the working directory, cleaned; Err when
/// there is no working directory.
pub(crate) fn abs(p: &str) -> Result<String, String> {
    if is_abs(p) {
        return Ok(clean(p));
    }
    let wd = std::env::current_dir().map_err(|e| aide_base::gofile::errno_text(&e))?;
    Ok(join(&[&wd.to_string_lossy(), p]))
}

/// `filepath.ToSlash`.
pub(crate) fn to_slash(p: &str) -> String {
    if SEP == '/' { p.to_string() } else { p.replace(SEP, "/") }
}

/// `filepath.FromSlash`.
pub(crate) fn from_slash(p: &str) -> String {
    if SEP == '/' { p.to_string() } else { p.replace('/', &SEP.to_string()) }
}

/// `filepath.Dir`.
pub(crate) fn dir(p: &str) -> String {
    let b = p.as_bytes();
    let mut i = b.len();
    while i > 0 && !is_sep(b[i - 1]) {
        i -= 1;
    }
    clean(&p[..i])
}

/// `filepath.Base`.
pub(crate) fn base(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let b = p.as_bytes();
    let mut end = b.len();
    while end > 0 && is_sep(b[end - 1]) {
        end -= 1;
    }
    if end == 0 {
        return SEP.to_string();
    }
    let mut start = end;
    while start > 0 && !is_sep(b[start - 1]) {
        start -= 1;
    }
    p[start..end].to_string()
}

/// `filepath.Ext`.
pub(crate) fn ext(p: &str) -> &str {
    let b = p.as_bytes();
    let mut i = b.len();
    while i > 0 && !is_sep(b[i - 1]) {
        i -= 1;
        if b[i] == b'.' {
            return &p[i..];
        }
    }
    ""
}

/// `sameWord`: whether two names are one: on Windows in any case.
fn same_word(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
    } else {
        a == b
    }
}

/// `filepath.VolumeName`: "C:" or "\\host\share"; "" elsewhere.
fn volume_name(p: &str) -> String {
    if cfg!(windows) { aide_base::winpath::volume_name(p) } else { String::new() }
}

/// `filepath.Rel`.
pub(crate) fn rel(basepath: &str, targpath: &str) -> Result<String, String> {
    let (base, targ) = (clean(basepath), clean(targpath));
    if same_word(&targ, &base) {
        return Ok(".".into());
    }
    let fail = || Err(format!("Rel: can't make {targpath} relative to {basepath}"));
    // Two drives have no path between them; within one, its name is no part
    // of it.
    let (bv, tv) = (volume_name(&base), volume_name(&targ));
    if !same_word(&bv, &tv) {
        return fail();
    }
    let (base, targ) = (&base[bv.len()..], &targ[tv.len()..]);
    let base = if base == "." { "" } else { base };
    let bs = base.as_bytes();
    let ts = targ.as_bytes();
    if (!bs.is_empty() && is_sep(bs[0])) != (!ts.is_empty() && is_sep(ts[0])) {
        return fail();
    }
    let (bl, tl) = (bs.len(), ts.len());
    let (mut b0, mut bi, mut t0, mut ti) = (0, 0, 0, 0);
    loop {
        while bi < bl && !is_sep(bs[bi]) {
            bi += 1;
        }
        while ti < tl && !is_sep(ts[ti]) {
            ti += 1;
        }
        if !same_word(&targ[t0..ti], &base[b0..bi]) {
            break;
        }
        if bi < bl {
            bi += 1;
        }
        if ti < tl {
            ti += 1;
        }
        b0 = bi;
        t0 = ti;
    }
    if &base[b0..bi] == ".." {
        return fail();
    }
    if b0 != bl {
        let seps = base[b0..bl].bytes().filter(|&c| is_sep(c)).count();
        let mut out = String::from("..");
        for _ in 0..seps {
            out.push(SEP);
            out.push_str("..");
        }
        if t0 != tl {
            out.push(SEP);
            out.push_str(&targ[t0..]);
        }
        return Ok(out);
    }
    Ok(targ[t0..].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rel_like_go() {
        for (b, t, want) in [
            ("/a/b", "/a/b/c", Ok("c")),
            ("/a/b", "/a", Ok("..")),
            ("/a/b", "/a/x/y", Ok("../x/y")),
            ("/a", "/a", Ok(".")),
            ("/", "/a", Ok("a")),
            ("a", "/a", Err(())),
            ("/a/..b", "/a/c", Ok("../c")),
        ] {
            assert_eq!(rel(b, t).map_err(|_| ()), want.map(from_slash), "{b} {t}");
        }
        #[cfg(windows)]
        for (b, t, want) in [
            (r"C:\Work", r"c:\work\Sub\a.go", Ok(r"Sub\a.go")),
            (r"C:\work", r"C:\WORK", Ok(".")),
            (r"C:\work", r"C:\other", Ok(r"..\other")),
            (r"C:\work", r"D:\work", Err(())),
            (r"C:\", r"C:\a", Ok("a")),
            (r"\\host\share\a", r"\\HOST\share\b", Ok(r"..\b")),
            (r"\\host\share\a", r"C:\a", Err(())),
        ] {
            assert_eq!(rel(b, t).map_err(|_| ()), want.map(String::from), "{b} {t}");
        }
        assert_eq!(base("/a/b/"), "b");
        assert_eq!(ext("x/y.tar.gz"), ".gz");
        assert_eq!(ext("x.d/y"), "");
        assert_eq!(dir("/a/b"), from_slash("/a"));
        assert_eq!(dir("b"), ".");
    }
}
