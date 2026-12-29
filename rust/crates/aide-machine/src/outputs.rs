//! `outputs.go`: a session's expected outputs (工单 #274): files its
//! starter says it leaves in its workspace. At each turn's end the machine
//! checks they are there and keeps what it found with the session
//! (Session.output_check), and the turn's receipt carries it (news). Only
//! whether each exists is checked, never what it says; a missing one
//! changes nothing else.

use std::time::SystemTime;

use aide_proto::aide::session::v1::OutputCheck;
use aide_proto::aide::session::v1::output_check::State;
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::sessionmeta::{GoTime, OutputCheckMeta};
use crate::sessions::Sessions;
use crate::{Result, cerr};

/// `maxExpectedOutputs`, `maxExpectedOutputLen` (outputs.go).
const MAX_EXPECTED_OUTPUTS: usize = 50;
const MAX_EXPECTED_OUTPUT_LEN: usize = 1024;

/// `expectedOutputs` (outputs.go): the paths a start declares, relative to
/// the workspace, within it, at most 50; cleaned (slash-separated), in
/// order, without repeats.
pub(crate) fn expected_outputs(raw: &[String]) -> Result<Vec<String>> {
    let q = aide_base::goquote::quote;
    let mut out: Vec<String> = Vec::new();
    for p in raw {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        if p.len() > MAX_EXPECTED_OUTPUT_LEN {
            let head: String = p.chars().take(40).collect();
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("expected output {}… is longer than {MAX_EXPECTED_OUTPUT_LEN} bytes", q(&head)),
            ));
        }
        if p.starts_with('/') {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("expected output {} must be a path relative to the session's workspace", q(p)),
            ));
        }
        let s = clean_path(p);
        if s == "." || s == ".." || s.starts_with("../") {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("expected output {} must be a file inside the session's workspace", q(p)),
            ));
        }
        if !out.contains(&s) {
            out.push(s);
        }
    }
    if out.len() > MAX_EXPECTED_OUTPUTS {
        return Err(cerr(
            ErrorCode::InvalidArgument,
            format!("at most {MAX_EXPECTED_OUTPUTS} expected outputs (got {})", out.len()),
        ));
    }
    Ok(out)
}

/// Go's `path.Clean` of a relative path.
fn clean_path(p: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|l| *l != "..") {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            _ => out.push(part),
        }
    }
    if out.is_empty() { ".".into() } else { out.join("/") }
}

/// `missingOutputs`: those of expected not in dir; all of them when there
/// is no dir (the session never got a workspace).
pub(crate) fn missing_outputs(dir: &str, expected: &[String]) -> Vec<String> {
    expected
        .iter()
        .filter(|p| dir.is_empty() || std::fs::metadata(std::path::Path::new(dir).join(p)).is_err())
        .cloned()
        .collect()
}

/// `outputCheckProto`: a kept check as the API shows it; none for none.
pub(crate) fn output_check_proto(expected: &[String], c: Option<&OutputCheckMeta>) -> Option<OutputCheck> {
    let c = c.filter(|_| !expected.is_empty())?;
    let mut oc = OutputCheck {
        state: State::STATE_COMPLETE.into(),
        expected: expected.to_vec(),
        missing: c.missing.clone(),
        turn: c.turn,
        ..Default::default()
    };
    if let Some(at) = c.at.0 {
        oc.checked_at = MessageField::some(at.into());
    }
    if !c.missing.is_empty() {
        oc.state = State::STATE_MISSING.into();
    }
    Some(oc)
}

impl Sessions {
    /// `checkOutputs`: session id's expected outputs are checked at the end
    /// of turn, the result kept with it and said; none when it expects
    /// none.
    pub(crate) fn check_outputs(&self, id: &str, turn: u32) -> Option<OutputCheck> {
        let l = self.live(id)?;
        let (expected, dir) = {
            let mut st = l.mu.lock().unwrap();
            if !st.row.meta_loaded {
                st.row.meta = self.load_session_meta(id);
                st.row.meta_loaded = true;
            }
            (st.row.meta.expected_outputs.clone(), st.row.worktree.clone())
        };
        if expected.is_empty() {
            return None;
        }
        let c =
            OutputCheckMeta { missing: missing_outputs(&dir, &expected), turn, at: GoTime(Some(SystemTime::now())) };
        {
            let mut st = l.mu.lock().unwrap();
            st.row.meta.output_check = Some(c.clone());
            self.save_session_meta(id, &st.row.meta);
        }
        crate::pending_m37::changed(self, id);
        output_check_proto(&expected, Some(&c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expected_outputs_are_checked() {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(expected_outputs(&v(&[" a/./b.md ", "a/b.md", "c/../d"])).unwrap(), ["a/b.md", "d"]);
        let e = expected_outputs(&v(&["/etc/x"])).unwrap_err();
        assert_eq!(crate::text(&e), r#"expected output "/etc/x" must be a path relative to the session's workspace"#);
        let e = expected_outputs(&v(&["a/../../x"])).unwrap_err();
        assert_eq!(crate::text(&e), r#"expected output "a/../../x" must be a file inside the session's workspace"#);
    }
}
