//! Go's path/filepath on Windows, byte for byte as internal/filepathlite
//! and path/filepath's path_windows.go have it: volume names (drive
//! letters, UNC shares, `\\.\` and `\\?\` and `\??\` device paths), Clean
//! (with postClean's `.\` and `\.` guards) and Join (a drive's relative
//! path kept relative, leading slashes after a slash dropped). It is built
//! on every platform so that Go's own tables test it everywhere; `paths`
//! uses it on Windows.

fn is_sep(c: u8) -> bool {
    c == b'\\' || c == b'/'
}

fn to_upper(c: u8) -> u8 {
    c.to_ascii_uppercase()
}

/// `cutPath`.
fn cut_path(p: &[u8]) -> (&[u8], &[u8], bool) {
    match p.iter().position(|&c| is_sep(c)) {
        Some(i) => (&p[..i], &p[i + 1..], true),
        None => (p, &[], false),
    }
}

/// `pathHasPrefixFold`.
fn has_prefix_fold(s: &[u8], prefix: &[u8]) -> bool {
    if s.len() < prefix.len() {
        return false;
    }
    for (i, &p) in prefix.iter().enumerate() {
        if is_sep(p) {
            if !is_sep(s[i]) {
                return false;
            }
        } else if to_upper(p) != to_upper(s[i]) {
            return false;
        }
    }
    !(s.len() > prefix.len() && !is_sep(s[prefix.len()]))
}

/// `uncLen`.
fn unc_len(p: &[u8], prefix_len: usize) -> usize {
    let mut count = 0;
    for (i, &c) in p.iter().enumerate().skip(prefix_len) {
        if is_sep(c) {
            count += 1;
            if count == 2 {
                return i;
            }
        }
    }
    p.len()
}

/// `validVolumeNameLen`.
fn valid_volume_len(p: &[u8], n: usize) -> usize {
    let mut rest = &p[..n];
    while !rest.is_empty() {
        let (part, after, _) = cut_path(rest);
        if part == b".." {
            return 0;
        }
        rest = after;
    }
    n
}

/// `volumeNameLen`.
pub(crate) fn volume_len(p: &str) -> usize {
    let p = p.as_bytes();
    if p.len() >= 2 && p[1] == b':' {
        return 2;
    }
    if p.is_empty() || !is_sep(p[0]) {
        return 0;
    }
    if has_prefix_fold(p, br"\\.") || has_prefix_fold(p, br"\\?") || has_prefix_fold(p, br"\??") {
        if p.len() == 3 {
            return 3;
        }
        if has_prefix_fold(&p[4..], b"UNC") {
            return valid_volume_len(p, unc_len(p, br"\\.\UNC\".len()));
        }
        let (_, rest, ok) = cut_path(&p[4..]);
        if !ok {
            return valid_volume_len(p, p.len());
        }
        return valid_volume_len(p, p.len() - rest.len() - 1);
    }
    if p.len() >= 2 && is_sep(p[1]) {
        return valid_volume_len(p, unc_len(p, 2));
    }
    0
}

/// `FromSlash`.
fn from_slash(p: &str) -> String {
    p.replace('/', "\\")
}

/// `VolumeName`.
pub fn volume_name(p: &str) -> String {
    from_slash(&p[..volume_len(p)])
}

/// `IsAbs`.
pub fn is_abs(p: &str) -> bool {
    let l = volume_len(p);
    if l == 0 {
        return false;
    }
    let b = p.as_bytes();
    if is_sep(b[0]) && is_sep(b[1]) {
        return true;
    }
    b.get(l).is_some_and(|&c| is_sep(c))
}

/// `Clean`.
pub fn clean(original: &str) -> String {
    let vol_len = volume_len(original);
    let ob = original.as_bytes();
    let path = &ob[vol_len..];
    if path.is_empty() {
        if vol_len > 1 && is_sep(ob[0]) && is_sep(ob[1]) {
            return from_slash(original);
        }
        return format!("{original}.");
    }
    let rooted = is_sep(path[0]);
    let n = path.len();
    // Go's lazybuf: out[..w] is the cleaned path after the volume, and
    // `changed` whether it ever differed from the path as it was (Go's buf
    // being made), which postClean asks.
    let mut out: Vec<u8> = Vec::with_capacity(n + 2);
    let mut w = 0usize;
    let mut changed = false;
    let put = |out: &mut Vec<u8>, w: &mut usize, changed: &mut bool, c: u8| {
        if !*changed && !(*w < n && path[*w] == c) {
            *changed = true;
        }
        out.truncate(*w);
        out.push(c);
        *w += 1;
    };
    let (mut r, mut dotdot) = (0usize, 0usize);
    if rooted {
        put(&mut out, &mut w, &mut changed, b'\\');
        r = 1;
        dotdot = 1;
    }
    while r < n {
        if is_sep(path[r]) || path[r] == b'.' && (r + 1 == n || is_sep(path[r + 1])) {
            r += 1;
        } else if path[r] == b'.' && path[r + 1] == b'.' && (r + 2 == n || is_sep(path[r + 2])) {
            r += 2;
            if w > dotdot {
                w -= 1;
                while w > dotdot && !is_sep(out[w]) {
                    w -= 1;
                }
            } else if !rooted {
                if w > 0 {
                    put(&mut out, &mut w, &mut changed, b'\\');
                }
                put(&mut out, &mut w, &mut changed, b'.');
                put(&mut out, &mut w, &mut changed, b'.');
                dotdot = w;
            }
        } else {
            if rooted && w != 1 || !rooted && w != 0 {
                put(&mut out, &mut w, &mut changed, b'\\');
            }
            while r < n && !is_sep(path[r]) {
                put(&mut out, &mut w, &mut changed, path[r]);
                r += 1;
            }
        }
    }
    if w == 0 {
        put(&mut out, &mut w, &mut changed, b'.');
    }
    out.truncate(w);
    // postClean: no element with a colon moved to the start, and no Root
    // Local Device path (\??\) made.
    if vol_len == 0 && changed {
        let colon = out.iter().take_while(|&&c| !is_sep(c)).any(|&c| c == b':');
        if colon {
            out.splice(0..0, *b".\\");
        } else if out.len() >= 3 && is_sep(out[0]) && out[1] == b'?' && out[2] == b'?' {
            out.splice(0..0, *b"\\.");
        }
    }
    let mut s = original[..vol_len].to_string();
    s.push_str(&String::from_utf8_lossy(&out));
    from_slash(&s)
}

/// `Join`.
pub fn join(elems: &[&str]) -> String {
    let mut b = String::new();
    let mut last: u8 = 0;
    for e in elems {
        let mut e: &str = e;
        if b.is_empty() {
            // The first element that is not empty, as it is.
        } else if is_sep(last) {
            // No UNC path made from elements that are not one.
            e = e.trim_start_matches(['\\', '/']);
            // \ and ?? make \.\??, not \??\ (a Root Local Device path).
            if b.len() == 1 && e.starts_with("??") && (e.len() == 2 || is_sep(e.as_bytes()[2])) {
                b.push_str(".\\");
            }
        } else if last == b':' {
            // A drive's relative path stays relative: Join(`C:`, `f`) = `C:f`.
        } else {
            b.push('\\');
            last = b'\\';
        }
        if let Some(&c) = e.as_bytes().last() {
            b.push_str(e);
            last = c;
        }
    }
    if b.is_empty() {
        return String::new();
    }
    clean(&b)
}

/// `stripWindowsDevicePrefix`: a path without its \??\ or \\?\ prefix,
/// UNC ones as \\host\share.
pub fn strip_device_prefix(p: &str) -> String {
    for unc in [r"\??\UNC\", r"\\?\UNC\"] {
        if let Some(rest) = p.strip_prefix(unc) {
            return format!(r"\\{rest}");
        }
    }
    let p = p.strip_prefix(r"\??\").unwrap_or(p);
    p.strip_prefix(r"\\?\").unwrap_or(p).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    // path/filepath's path_test.go: cleantests (with FromSlash'd results)
    // and wincleantests.
    #[test]
    fn clean_as_go() {
        let common = [
            ("abc", "abc"),
            ("abc/def", "abc/def"),
            ("a/b/c", "a/b/c"),
            (".", "."),
            ("..", ".."),
            ("../..", "../.."),
            ("../../abc", "../../abc"),
            ("/abc", "/abc"),
            ("/", "/"),
            ("", "."),
            ("abc/", "abc"),
            ("abc/def/", "abc/def"),
            ("a/b/c/", "a/b/c"),
            ("./", "."),
            ("../", ".."),
            ("../../", "../.."),
            ("/abc/", "/abc"),
            ("abc//def//ghi", "abc/def/ghi"),
            ("abc//", "abc"),
            ("abc/./def", "abc/def"),
            ("/./abc/def", "/abc/def"),
            ("abc/.", "abc"),
            ("abc/def/ghi/../jkl", "abc/def/jkl"),
            ("abc/def/../ghi/../jkl", "abc/jkl"),
            ("abc/def/..", "abc"),
            ("abc/def/../..", "."),
            ("/abc/def/../..", "/"),
            ("abc/def/../../..", ".."),
            ("/abc/def/../../..", "/"),
            ("abc/def/../../../ghi/jkl/../../../mno", "../../mno"),
            ("/../abc", "/abc"),
            ("a/../b:/../../c", "../c"),
            ("abc/./../def", "def"),
            ("abc//./../def", "def"),
            ("abc/../../././../def", "../../def"),
        ];
        let win = [
            (r"c:", r"c:."),
            (r"c:\", r"c:\"),
            (r"c:\abc", r"c:\abc"),
            (r"c:abc\..\..\.\.\..\def", r"c:..\..\def"),
            (r"c:\abc\def\..\..", r"c:\"),
            (r"c:\..\abc", r"c:\abc"),
            (r"c:..\abc", r"c:..\abc"),
            (r"c:\b:\..\..\..\d", r"c:\d"),
            (r"\", r"\"),
            (r"/", r"\"),
            (r"\\i\..\c$", r"\c$"),
            (r"\\i\..\i\c$", r"\i\c$"),
            (r"\\i\..\I\c$", r"\I\c$"),
            (r"\\..\..\a", r"\a"),
            (r"//../../a", r"\a"),
            (r"\\host\share\foo\..\bar", r"\\host\share\bar"),
            (r"//host/share/foo/../baz", r"\\host\share\baz"),
            (r"\\host\share\foo\..\..\..\..\bar", r"\\host\share\bar"),
            (r"\\?\UNC\host\share\foo\..\..\..\..\bar", r"\\?\UNC\host\share\bar"),
            (r"\??\UNC\host\share\foo\..\..\..\..\bar", r"\??\UNC\host\share\bar"),
            (r"\\.\C:\a\..\..\..\..\bar", r"\\.\C:\bar"),
            (r"\\.\C:\\\\a", r"\\.\C:\a"),
            (r"\\a\b\..\c", r"\\a\b\c"),
            (r"\\a\b", r"\\a\b"),
            (r".\c:", r".\c:"),
            (r".\c:\foo", r".\c:\foo"),
            (r".\c:foo", r".\c:foo"),
            (r"//abc", r"\\abc"),
            (r"///abc", r"\\\abc"),
            (r"//abc//", r"\\abc\\"),
            (r"\\?\C:\", r"\\?\C:\"),
            (r"\\?\C:\a", r"\\?\C:\a"),
            (r"a/../c:", r".\c:"),
            (r"a\..\c:", r".\c:"),
            (r"a/../c:/a", r".\c:\a"),
            (r"a/../../c:", r"..\c:"),
            (r"foo:bar", r"foo:bar"),
            (r"/a/../??/a", r"\.\??\a"),
        ];
        for (p, want) in
            common.iter().map(|&(p, w)| (p, from_slash(w))).chain(win.iter().map(|&(p, w)| (p, w.to_string())))
        {
            assert_eq!(clean(p), want, "Clean({p:?})");
        }
    }

    // jointests and winjointests.
    #[test]
    fn join_as_go() {
        let cases: &[(&[&str], &str)] = &[
            (&[], ""),
            (&[""], ""),
            (&["/"], "/"),
            (&["a"], "a"),
            (&["a", "b"], "a/b"),
            (&["a", ""], "a"),
            (&["", "b"], "b"),
            (&["/", "a"], "/a"),
            (&["/", "a/b"], "/a/b"),
            (&["/", ""], "/"),
            (&["/a", "b"], "/a/b"),
            (&["a", "/b"], "a/b"),
            (&["/a", "/b"], "/a/b"),
            (&["a/", "b"], "a/b"),
            (&["a/", ""], "a"),
            (&["", ""], ""),
            (&["/", "a", "b"], "/a/b"),
            (&[r"directory", r"file"], r"directory\file"),
            (&[r"C:\Windows\", r"System32"], r"C:\Windows\System32"),
            (&[r"C:\Windows\", r""], r"C:\Windows"),
            (&[r"C:\", r"Windows"], r"C:\Windows"),
            (&[r"C:", r"a"], r"C:a"),
            (&[r"C:", r"a\b"], r"C:a\b"),
            (&[r"C:", r"a", r"b"], r"C:a\b"),
            (&[r"C:", r"", r"b"], r"C:b"),
            (&[r"C:", r"", r"", r"b"], r"C:b"),
            (&[r"C:", r""], r"C:."),
            (&[r"C:", r"", r""], r"C:."),
            (&[r"C:", r"\a"], r"C:\a"),
            (&[r"C:", r"", r"\a"], r"C:\a"),
            (&[r"C:.", r"a"], r"C:a"),
            (&[r"C:a", r"b"], r"C:a\b"),
            (&[r"C:a", r"b", r"d"], r"C:a\b\d"),
            (&[r"\\host\share", r"foo"], r"\\host\share\foo"),
            (&[r"\\host\share\foo"], r"\\host\share\foo"),
            (&[r"//host/share", r"foo/bar"], r"\\host\share\foo\bar"),
            (&[r"\"], r"\"),
            (&[r"\", r""], r"\"),
            (&[r"\", r"a"], r"\a"),
            (&[r"\\", r"a"], r"\\a"),
            (&[r"\", r"a", r"b"], r"\a\b"),
            (&[r"\\", r"a", r"b"], r"\\a\b"),
            (&[r"\", r"\\a\b", r"c"], r"\a\b\c"),
            (&[r"\\a", r"b", r"c"], r"\\a\b\c"),
            (&[r"\\a\", r"b", r"c"], r"\\a\b\c"),
            (&[r"//", r"a"], r"\\a"),
            (&[r"a:\b\c", r"x\..\y:\..\..\z"], r"a:\b\z"),
            (&[r"\", r"??\a"], r"\.\??\a"),
        ];
        for (elems, want) in cases {
            assert_eq!(join(elems), from_slash(want), "Join({elems:?})");
        }
    }

    // volumenametests.
    #[test]
    fn volume_name_as_go() {
        let cases = [
            (r"c:/foo/bar", r"c:"),
            (r"c:", r"c:"),
            (r"c:\", r"c:"),
            (r"2:", r"2:"),
            (r"", r""),
            (r"\\\host", r"\\\host"),
            (r"\\\host\", r"\\\host"),
            (r"\\\host\share", r"\\\host"),
            (r"\\\host\\share", r"\\\host"),
            (r"\\host", r"\\host"),
            (r"//host", r"\\host"),
            (r"\\host\", r"\\host\"),
            (r"//host/", r"\\host\"),
            (r"\\host\share", r"\\host\share"),
            (r"//host/share", r"\\host\share"),
            (r"\\host\share\", r"\\host\share"),
            (r"//host/share/", r"\\host\share"),
            (r"\\host\share\foo", r"\\host\share"),
            (r"//host/share/foo", r"\\host\share"),
            (r"\\host\share\\foo\\\bar\\\\baz", r"\\host\share"),
            (r"//host/share//foo///bar////baz", r"\\host\share"),
            (r"\\host\share\foo\..\bar", r"\\host\share"),
            (r"//host/share/foo/../bar", r"\\host\share"),
            (r"\\..\..\a", r""),
            (r"//../../a", r""),
            (r"\\i\..\c$", r""),
            (r"//./UNC/../share", r""),
            (r"//?/../x", r""),
            (r"//./../x", r""),
            (r"//.../share", r"\\...\share"),
            (r"//host/...", r"\\host\..."),
            (r"//?/..x", r"\\?\..x"),
            (r"//.", r"\\."),
            (r"//./", r"\\.\"),
            (r"//./NUL", r"\\.\NUL"),
            (r"//?", r"\\?"),
            (r"//?/", r"\\?\"),
            (r"//?/NUL", r"\\?\NUL"),
            (r"/??", r"\??"),
            (r"/??/", r"\??\"),
            (r"/??/NUL", r"\??\NUL"),
            (r"//./a/b", r"\\.\a"),
            (r"//./C:", r"\\.\C:"),
            (r"//./C:/", r"\\.\C:"),
            (r"//./C:/a/b/c", r"\\.\C:"),
            (r"//./UNC/host/share/a/b/c", r"\\.\UNC\host\share"),
            (r"//?/UNC/host/share/a/b/c", r"\\?\UNC\host\share"),
            (r"/??/UNC/host/share/a/b/c", r"\??\UNC\host\share"),
            (r"//./UNC/host", r"\\.\UNC\host"),
            (r"//./UNC/host\", r"\\.\UNC\host\"),
            (r"//./UNC", r"\\.\UNC"),
            (r"//./UNC/", r"\\.\UNC\"),
            (r"\\?\x", r"\\?\x"),
            (r"\??\x", r"\??\x"),
        ];
        for (p, want) in cases {
            assert_eq!(volume_name(p), want, "VolumeName({p:?})");
        }
    }

    // winisabstests.
    #[test]
    fn is_abs_as_go() {
        for (p, want) in [
            (r"C:\", true),
            (r"c\", false),
            (r"c::", false),
            (r"c:", false),
            (r"/", false),
            (r"\", false),
            (r"\Windows", false),
            (r"c:a\b", false),
            (r"c:\a\b", true),
            (r"c:/a/b", true),
            (r"\\host\share", true),
            (r"\\host\share\", true),
            (r"\\host\share\foo", true),
            (r"//host/share/foo/bar", true),
            (r"\\..\..\a", false),
            (r"//../../a", false),
            (r"\\i\..\c$", false),
            (r"//?/../x", false),
            (r"//./../x", false),
            (r"\\?\a\b\c", true),
            (r"\??\a\b\c", true),
        ] {
            assert_eq!(is_abs(p), want, "IsAbs({p:?})");
        }
    }
}
