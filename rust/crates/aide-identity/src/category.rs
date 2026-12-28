//! The two kinds of agent (pkg/identity category.go): a personal agent is
//! the owner's and follows the account; a coding agent on a machine follows
//! that machine. Go's regular expressions, by hand: `\s` and `\b` are
//! ASCII's, as RE2's are.

use crate::pb::Grant;

pub const CATEGORY_PERSONAL: &str = "personal";
pub const CATEGORY_LOCAL: &str = "local";

const AIDE_CLIENT_PREFIX: &str = "client@";

/// The personal agents the apps know by name (@aide/ui personalAgents).
const PERSONAL_NAMES: &[&str] = &["grok bot", "muse", "chatgpt", "claude", "openclaw", "cursor"];

const CODING_AGENTS: &[&str] = &[
    "dsh",
    "deepseek",
    "claude code",
    "codex",
    "workbuddy",
    "codebuddy",
    "gemini cli",
    "copilot cli",
    "opencode",
    "qwen code",
    "kimi cli",
    "aide cli",
];

fn space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ')
}

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `IsAideClient`: Aide's own command line on a machine.
pub fn is_aide_client(label: &str) -> bool {
    label.trim().to_lowercase().starts_with(AIDE_CLIENT_PREFIX)
}

/// `(?i)^(.+?)\s+on\s+(.+)$`: the second group.
fn on_machine(name: &str) -> Option<String> {
    let cs: Vec<char> = name.chars().collect();
    for i in 1..cs.len() {
        if cs[i - 1] == '\n' {
            return None; // (.+?) does not cross a line
        }
        if !space(cs[i]) {
            continue;
        }
        let mut j = i;
        while j < cs.len() && space(cs[j]) {
            j += 1;
        }
        // \s+ ends where "on" begins, so it is the whole run.
        if j + 2 > cs.len() || !cs[j].eq_ignore_ascii_case(&'o') || !cs[j + 1].eq_ignore_ascii_case(&'n') {
            continue;
        }
        let mut k = j + 2;
        if k >= cs.len() || !space(cs[k]) {
            continue;
        }
        while k < cs.len() && space(cs[k]) {
            k += 1;
        }
        let rest: String = cs[k..].iter().collect();
        if !rest.is_empty() {
            if !rest.contains('\n') {
                return Some(rest);
            }
            continue;
        }
        // (.+) takes the last of the spaces, if \s+ can give it up.
        if k - 1 > j + 2 && cs[k - 1] != '\n' {
            return Some(cs[k - 1].to_string());
        }
    }
    None
}

/// `^[^@\s]+@(\S+)$`: the group.
fn at_machine(name: &str) -> Option<String> {
    let (user, host) = name.split_once('@')?;
    if user.is_empty() || user.chars().any(space) || host.is_empty() || host.chars().any(space) {
        return None;
    }
    Some(host.to_string())
}

/// `(?i)\b(dsh|...)\b`.
fn coding_agent(name: &str) -> bool {
    // Go's simple case folding takes K (Kelvin) for k and ſ for s.
    let folded: String = name
        .chars()
        .map(|c| match c {
            '\u{212A}' => 'k',
            '\u{017F}' => 's',
            c => c.to_ascii_lowercase(),
        })
        .collect();
    let cs: Vec<char> = folded.chars().collect();
    for a in CODING_AGENTS {
        let ac: Vec<char> = a.chars().collect();
        for i in 0..cs.len() {
            if cs.len() - i < ac.len() || cs[i..i + ac.len()] != ac[..] {
                continue;
            }
            let before = i == 0 || !word(cs[i - 1]);
            let after = i + ac.len() == cs.len() || !word(cs[i + ac.len()]);
            if before && after {
                return true;
            }
        }
    }
    false
}

/// `\s*\([^()]*\)$` removed.
fn strip_trailing(name: &str) -> &str {
    let Some(body) = name.strip_suffix(')') else { return name };
    let Some(open) = body.rfind('(') else { return name };
    if body[open + 1..].contains(')') {
        return name;
    }
    name[..open].trim_end_matches(space)
}

/// `AgentCategory`: the kind of agent named name, and the machine (of
/// machines) it runs on when the name says.
pub fn agent_category(name: &str, machines: &[String]) -> (&'static str, String) {
    let tail = on_machine(name).or_else(|| at_machine(name)).unwrap_or_default();
    for n in machines {
        if !tail.is_empty() && tail.trim_matches(space).to_lowercase() == n.to_lowercase() {
            return (CATEGORY_LOCAL, n.clone());
        }
    }
    let base = strip_trailing(name).trim().to_lowercase();
    if PERSONAL_NAMES.contains(&base.as_str()) {
        return (CATEGORY_PERSONAL, String::new());
    }
    if coding_agent(name) || name.to_lowercase().starts_with("client@") {
        return (CATEGORY_LOCAL, tail.trim().to_string());
    }
    (CATEGORY_PERSONAL, String::new())
}

/// `IsPersonalAgent`: whether the client a grant is for is a personal agent
/// of the owner's: what the owner filed it as, else what its name tells.
pub fn is_personal_agent(label: &str, category: &str) -> bool {
    if is_aide_client(label) {
        return false;
    }
    match category {
        CATEGORY_PERSONAL => return true,
        CATEGORY_LOCAL => return false,
        _ => {}
    }
    if label.trim().is_empty() || on_machine(label).is_some() || at_machine(label).is_some() {
        return false;
    }
    agent_category(label, &[]).0 == CATEGORY_PERSONAL
}

/// `PersonalAgent`: IsPersonalAgent for g's client.
pub fn personal_agent(g: &Grant) -> bool {
    is_personal_agent(&g.client_label, &g.client_category)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_go() {
        assert_eq!(on_machine("DSH on work-pc").as_deref(), Some("work-pc"));
        assert_eq!(on_machine("a ON  b c").as_deref(), Some("b c"));
        assert_eq!(on_machine("on b"), None);
        assert_eq!(at_machine("client@work-pc").as_deref(), Some("work-pc"));
        assert_eq!(at_machine("a b@c"), None);
        assert!(coding_agent("My Codex") && coding_agent("claude code (2)") && !coding_agent("codexy"));
        assert_eq!(strip_trailing("Muse (beta)"), "Muse");
        assert_eq!(agent_category("Muse (beta)", &[]).0, CATEGORY_PERSONAL);
        assert_eq!(agent_category("Codex", &[]).0, CATEGORY_LOCAL);
        assert_eq!(agent_category("DSH on work-pc", &["Work-PC".into()]), (CATEGORY_LOCAL, "Work-PC".into()));
        assert!(is_personal_agent("Grok Bot", ""));
        assert!(!is_personal_agent("Codex", ""));
        assert!(!is_personal_agent("x on y", ""));
        assert!(is_personal_agent("x on y", "personal"));
        assert!(!is_personal_agent("client@pc", "personal"));
    }
}
