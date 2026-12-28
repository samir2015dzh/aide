//! `update.go`: agent CLI updates (工单 #178), after paseo's
//! release-check.ts and update-command.ts (<https://github.com/getpaseo/paseo>,
//! Apache License 2.0): an agent whose CLI updates itself says the newest
//! release its channel offers and the command that updates it; Aide
//! compares the two versions, never saying "current" when it cannot tell,
//! and runs that command, never replacing the program itself.
//!
//! `NPMLatest` (asking npm's registry over HTTPS) comes with the first
//! provider that uses it (M2.1, Claude Code), with the HTTP client.

use std::sync::LazyLock;

use async_trait::async_trait;
use regex::Regex;

use crate::Error;

/// `Updater`: an agent whose CLI updates itself.
#[async_trait]
pub trait Updater: Send + Sync {
    /// `LatestRelease`: the newest version its release channel offers.
    async fn latest_release(&self) -> Result<String, Error>;
    /// `UpdateCommand`: its CLI's own updater: bin and its arguments.
    fn update_command(&self) -> (String, Vec<String>);
}

/// `UpdateState`: what a release channel says against the version here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UpdateState {
    /// It cannot tell (UpdateCheck::message says why).
    #[default]
    Unknown,
    /// The version here is the newest, or newer.
    Current,
    /// A newer release is out.
    Available,
}

/// `UpdateCheck`: compare_release's answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateCheck {
    pub state: UpdateState,
    pub message: String,
}

impl UpdateCheck {
    fn state(state: UpdateState) -> UpdateCheck {
        UpdateCheck { state, message: String::new() }
    }

    fn unknown(message: String) -> UpdateCheck {
        UpdateCheck { state: UpdateState::Unknown, message }
    }
}

static RELEASE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?-u:\b)([0-9]+)\.([0-9]+)\.([0-9]+)(-[0-9A-Za-z.-]+)?").unwrap());

struct Release {
    text: String,
    numbers: [i64; 3],
    prerelease: bool,
}

fn parse_release(v: &str) -> Option<Release> {
    let m = RELEASE_RE.captures(v)?;
    let mut numbers = [0i64; 3];
    for (i, n) in numbers.iter_mut().enumerate() {
        *n = m[i + 1].parse().unwrap_or(0);
    }
    Some(Release { text: m[0].to_string(), numbers, prerelease: m.get(4).is_some() })
}

/// `CompareRelease`: compares major.minor.patch releases, the scheme
/// Claude Code and Codex publish: a prerelease comes before the release
/// with the same numbers, and two prereleases of one release do not
/// compare.
pub fn compare_release(installed: &str, latest: &str) -> UpdateCheck {
    let Some(r#in) = parse_release(installed) else {
        return UpdateCheck::unknown("the installed version is not readable".into());
    };
    let Some(out) = parse_release(latest) else {
        return UpdateCheck::unknown(format!("unrecognized release {}", go_quote(latest)));
    };
    for i in 0..3 {
        match out.numbers[i].cmp(&r#in.numbers[i]) {
            std::cmp::Ordering::Greater => return UpdateCheck::state(UpdateState::Available),
            std::cmp::Ordering::Less => return UpdateCheck::state(UpdateState::Current),
            std::cmp::Ordering::Equal => {}
        }
    }
    if out.prerelease && r#in.prerelease && out.text != r#in.text {
        return UpdateCheck::unknown(format!("cannot compare {} with {}", r#in.text, out.text));
    }
    if r#in.prerelease && !out.prerelease {
        return UpdateCheck::state(UpdateState::Available);
    }
    UpdateCheck::state(UpdateState::Current)
}

/// Go's %q of a string (strconv.Quote).
pub(crate) fn go_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\x0b' => out.push_str("\\v"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Release versions compare as paseo's release check does (工单 #178;
    /// provider-update-checks.test.ts, Apache License 2.0): never
    /// "current" when it cannot tell.
    #[test]
    fn compare_release_as_go() {
        use UpdateState::*;
        for (installed, latest, want, message) in [
            ("codex-cli 0.165.0", "0.168.0", Available, ""),
            ("2.1.323 (Claude Code)", "2.1.323", Current, ""),
            ("2.1.323 (Claude Code)", "2.1.311", Current, ""),
            ("2.1.323", "<html>", Unknown, r#"unrecognized release "<html>""#),
            ("0.200.0-alpha.1", "0.200.0", Available, ""),
            ("0.200.0", "0.200.0-alpha.1", Current, ""),
            ("0.200.0-alpha.1", "0.200.0-alpha.2", Unknown, "cannot compare 0.200.0-alpha.1 with 0.200.0-alpha.2"),
            ("", "2.1.330", Unknown, "the installed version is not readable"),
        ] {
            let got = compare_release(installed, latest);
            assert!(got.state == want && got.message == message, "{installed:?} against {latest:?}: {got:?}");
        }
    }
}
