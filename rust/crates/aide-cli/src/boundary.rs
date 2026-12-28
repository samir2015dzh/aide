//! The owner's information boundary, as messages are checked against it
//! (internal/boundary).

use aide_identity::Trust;
use aide_identity::pb::BoundaryPolicy;
use aide_proto::aide::relay::v1::Boundary;

/// A boundary policy, its patterns compiled.
pub(crate) struct Checker {
    rules: Vec<Rule>,
}

struct Rule {
    category: String,
    res: Vec<regex::Regex>,
    kinds: Vec<String>,
}

/// Compile: the rules with a pattern that compiles; a pattern that does not
/// matches nothing.
pub(crate) fn compile(p: &BoundaryPolicy) -> Checker {
    let mut rules = Vec::new();
    for r in &p.rules {
        let kinds = r.recipient_kinds.iter().map(|k| k.trim().to_lowercase()).collect();
        let res: Vec<regex::Regex> =
            r.patterns.iter().filter_map(|pat| regex::Regex::new(&rust_pattern(pat)).ok()).collect();
        if !res.is_empty() {
            rules.push(Rule { category: r.category.clone(), res, kinds });
        }
    }
    Checker { rules }
}

/// FromContacts: the policy the contacts list carried, verified; None when
/// it carried none.
pub(crate) fn from_contacts(t: &Trust, b: Option<&Boundary>) -> Result<Option<Checker>, aide_identity::Error> {
    let Some(b) = b else { return Ok(None) };
    let Some(policy) = b.policy.as_option() else { return Ok(None) };
    let p = t.verify_boundary(policy, &b.device_cert.as_option().cloned().unwrap_or_default())?;
    Ok(Some(compile(&p)))
}

/// Check: the category of the first rule text falls under for a recipient
/// of kind, or "".
pub(crate) fn check(c: Option<&Checker>, text: &str, kind: &str) -> String {
    let Some(c) = c else { return String::new() };
    let kind = kind.to_lowercase();
    for r in &c.rules {
        if !r.kinds.is_empty() && (kind.is_empty() || !r.kinds.contains(&kind)) {
            continue;
        }
        if r.res.iter().any(|re| re.is_match(text)) {
            return r.category.clone();
        }
    }
    String::new()
}

/// A Go (RE2) pattern in the regex crate's syntax: Go's \d, \w, \s and \b
/// are ASCII, a [ inside a class is a [, && and ~~ there are no set
/// operations, and \Q…\E quotes.
pub(crate) fn rust_pattern(go: &str) -> String {
    let cs: Vec<char> = go.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut class = false;
    while i < cs.len() {
        let c = cs[i];
        if c == '\\' && i + 1 < cs.len() {
            let e = cs[i + 1];
            i += 2;
            if e == 'Q' {
                let mut lit = String::new();
                while i < cs.len() && !(cs[i] == '\\' && cs.get(i + 1) == Some(&'E')) {
                    lit.push(cs[i]);
                    i += 1;
                }
                i += 2;
                if class {
                    lit.chars().for_each(|c| out.push_str(&format!("\\x{{{:x}}}", c as u32)));
                } else {
                    out.push_str(&regex::escape(&lit));
                }
                continue;
            }
            let ascii = match (e, class) {
                ('d', false) => "[0-9]",
                ('D', false) => "[^0-9]",
                ('w', false) => "[0-9A-Za-z_]",
                ('W', false) => "[^0-9A-Za-z_]",
                ('s', false) => "[\\t\\n\\f\\r ]",
                ('S', false) => "[^\\t\\n\\f\\r ]",
                ('b', false) => "(?-u:\\b)",
                ('B', false) => "(?-u:\\B)",
                ('d', true) => "0-9",
                ('D', true) => "[^0-9]",
                ('w', true) => "0-9A-Za-z_",
                ('W', true) => "[^0-9A-Za-z_]",
                ('s', true) => "\\t\\n\\f\\r ",
                ('S', true) => "[^\\t\\n\\f\\r ]",
                _ => "",
            };
            if ascii.is_empty() {
                out.push('\\');
                out.push(e);
            } else {
                out.push_str(ascii);
            }
            continue;
        }
        if !class {
            out.push(c);
            i += 1;
            if c == '[' {
                class = true;
                // A ] (after a ^) first in a class is one.
                if cs.get(i) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
                if cs.get(i) == Some(&']') {
                    out.push_str("\\]");
                    i += 1;
                }
            }
            continue;
        }
        match c {
            ']' => {
                class = false;
                out.push(']');
            }
            '[' if cs.get(i + 1) == Some(&':') => {
                // [:alpha:]
                let end = (i + 2..cs.len().saturating_sub(1)).find(|&k| cs[k] == ':' && cs[k + 1] == ']');
                match end {
                    Some(k) => {
                        out.extend(&cs[i..k + 2]);
                        i = k + 1;
                    }
                    None => out.push_str("\\["),
                }
            }
            '[' | '&' | '~' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::rust_pattern;

    #[test]
    fn go_patterns() {
        for (go, yes, no) in [
            (r"\d{6}", "code 123456", "code ١٢٣٤٥٦"),
            (r"\bsecret\b", "a secret here", "asecrets"),
            (r"(?i)password\s*=", "PassWord = x", "password: x"),
            (r"[a&&b]", "&", "c"),
            (r"[[:digit:]x]", "7", "y"),
            (r"\Q1+1\E", "1+1", "11"),
            (r"[]a]", "]", "b"),
            (r"项目代号", "关于项目代号的事", "项目"),
        ] {
            let re = regex::Regex::new(&rust_pattern(go)).unwrap_or_else(|e| panic!("{go}: {e}"));
            assert!(re.is_match(yes), "{go} should match {yes}");
            assert!(!re.is_match(no), "{go} should not match {no}");
        }
    }
}
