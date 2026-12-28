//! `expand.go`: prompt expansion (docs/cli.md "Session references and
//! macros"): what a client sends to start a session or into one may name
//! earlier sessions (#s_…) and start with a macro (!plan, !implement). The
//! machine expands both before the turn, so every client means the same by
//! them; the expanded text is what the agent gets and what the timeline
//! records as the user message.
//!
//! M1.4 calls [`expand_prompt`] in `Sessions.expandPrompt` with its
//! principal's literal flag and a lookup that finds a session the
//! principal can read (a copy of its row, taken under the live session's
//! lock).

use std::sync::LazyLock;

use aide_proto::aide::session::v1::SessionStatus;
use buffa::{EnumValue, Enumeration};
use connectrpc::ErrorCode;

use crate::store::SessionRow;
use crate::{Result, cerr};

/// `macros`: the work-order macros, by name: the text that replaces the
/// "!name" at the start of a prompt, followed by the rest of the prompt.
pub(crate) const MACROS: [(&str, &str); 2] = [
    (
        "implement",
        "[Aide !implement] Implement the task below. Change the files it needs, keep the change as small as the task allows, \
run the relevant tests, and end with a short summary of what changed and how it was verified.",
    ),
    (
        "plan",
        "[Aide !plan] Plan only. Do not create, edit or delete any file and do not run commands that change the repository. \
Read what you need, then reply with a numbered plan: the steps, the files each touches, and how each will be verified. Then stop and wait.",
    ),
];

const MAX_SESSION_REFS: usize = 5;
const MAX_REF_RESULT_CHARS: usize = 4000;

/// `sessionRefRE`: #s_<id>: a session ID after "#", at the start or after a
/// space or an opening bracket. "@" stays the agents' recipient sigil.
static SESSION_REF: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?:^|[\t\n\f\r (\[])#(s_[0-9A-Za-z_]+)").unwrap());
static MACRO: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^!([a-z][a-z-]*)(?:[\t\n\f\r ]|$)").unwrap());

/// `phaseOf`: a status as a word ("running").
pub(crate) fn phase_of(st: EnumValue<SessionStatus>) -> String {
    let s = match st.as_known() {
        Some(k) => k.proto_name().to_string(),
        None => st.to_i32().to_string(),
    };
    s.strip_prefix("SESSION_STATUS_").unwrap_or(&s).to_lowercase()
}

/// `expandPrompt`: expands text: the macro it starts with, and the sessions
/// it references, which find gives if the caller can read them. literal:
/// the caller takes its text as it is.
pub(crate) fn expand_prompt(literal: bool, text: &str, find: impl Fn(&str) -> Option<SessionRow>) -> Result<String> {
    if literal {
        return Ok(text.to_string());
    }
    let mut text = text.to_string();
    let trimmed = text.trim_start_matches([' ', '\t', '\r', '\n']).to_string();
    if let Some(m) = MACRO.captures(&trimmed) {
        let name = &m[1];
        let Some((_, body)) = MACROS.iter().find(|(n, _)| *n == name) else {
            let names: Vec<String> = MACROS.iter().map(|(n, _)| format!("!{n}")).collect();
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("unknown macro !{name} (known: {})", names.join(", ")),
            ));
        };
        let rest = trimmed[m[0].len()..].trim();
        text = body.to_string();
        if !rest.is_empty() {
            text += "\n\n";
            text += rest;
        }
    }
    let mut ids: Vec<String> = Vec::new();
    for m in SESSION_REF.captures_iter(&text) {
        if !ids.iter().any(|i| i == &m[1]) {
            ids.push(m[1].to_string());
        }
    }
    if ids.is_empty() {
        return Ok(text);
    }
    if ids.len() > MAX_SESSION_REFS {
        return Err(cerr(
            ErrorCode::InvalidArgument,
            format!("{} sessions referenced; at most {MAX_SESSION_REFS} per message", ids.len()),
        ));
    }
    let mut b = text;
    for id in &ids {
        let Some(r) = find(id) else {
            return Err(cerr(
                ErrorCode::NotFound,
                format!("referenced session #{id} not found, or not visible to you"),
            ));
        };
        let chars: Vec<char> = r.result.chars().collect();
        let (res, cut) = if chars.len() > MAX_REF_RESULT_CHARS {
            (
                chars[..MAX_REF_RESULT_CHARS].iter().collect::<String>(),
                format!("\n[truncated: {MAX_REF_RESULT_CHARS} of {} characters shown]", chars.len()),
            )
        } else {
            (r.result.clone(), String::new())
        };
        b += &format!(
            "\n\n[Aide] Referenced session #{}\nTitle: {}\nAgent: {}, project: {}, status: {}\n",
            r.id,
            r.title,
            r.agent,
            r.project_id,
            phase_of(r.status)
        );
        if let Some(d) = r.progress.diff_stat.as_option()
            && d.files_changed > 0
        {
            b += &format!(
                "Changes: branch {}, {} files changed, +{} −{}\n",
                r.branch, d.files_changed, d.insertions, d.deletions
            );
        }
        if res.is_empty() {
            b += "Final result: (none yet)\n";
        } else {
            b += &format!("Final result:\n{res}{cut}\n");
        }
        b += &format!("[Aide] End of session #{}", r.id);
    }
    Ok(b)
}

#[cfg(test)]
mod tests;
