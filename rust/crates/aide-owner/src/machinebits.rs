//! What the owner needs of `internal/machine` even without a machine of its
//! own (a phone's): pure helpers, here until the Rust machine (工单 #320 M)
//! takes them.

/// `SanitizeName`: a machine's name as it keeps it: lowercase letters,
/// digits and `-`, "machine" when nothing is left.
pub fn sanitize_name(s: &str) -> String {
    let s = clean_name(s);
    if s.is_empty() { "machine".to_string() } else { s }
}

/// `CleanName`: `sanitize_name` without the fallback: "" when nothing is
/// left (a name all Chinese, say), which a rename refuses.
pub fn clean_name(s: &str) -> String {
    let lower: String = s.trim().chars().map(aide_base::unicode::to_lower).collect();
    let lower = lower.strip_suffix(".local").unwrap_or(&lower);
    // nameRE, `[^a-z0-9-]+`, replaced by "-".
    let mut out = String::with_capacity(lower.len());
    let mut run = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' {
            out.push(c);
            run = false;
        } else if !run {
            out.push('-');
            run = true;
        }
    }
    let mut s = out.trim_matches('-').to_string();
    if s.len() > 63 {
        s = s[..63].trim_matches('-').to_string();
    }
    s
}

/// `Version`: what this build says it is (set at build time, as Go's
/// ldflags set machine.Version).
pub const VERSION: &str = aide_cli::VERSION;
