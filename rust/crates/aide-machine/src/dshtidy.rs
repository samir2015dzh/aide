//! DSH sessions tidied after their work (工单 #317). A DSH
//! session an agent dispatched is archived once that agent read its
//! result back; and a DSH session Aide made that never got a message (its
//! start failed before the first prompt) is deleted from DSH Desktop's
//! list, through the plugin's discard.

use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aide_proto::aide::session::v1::receipt_recipient::State;
use aide_proto::aide::session::v1::{Session, SessionStatus};

use crate::Machine;
use crate::audit::AuditRecord;
use crate::defaults::DSH_AGENT;
use crate::dshattach::{DSH_ATTACH_RETRY, DshAttacher, dsh_attached_key, later_than};
use crate::dshbridge::{Bridge, BridgeErr};
use crate::projectname::AIDE_BRIDGE_PROJECT;
use crate::sessionmeta::{ReceiptMeta, ResultRead};
use crate::sessions::{Live, LiveState, Principal, PrincipalKind, Sessions, turn_busy};
use crate::store::SessionRow;

/// `dshArchiveAfter`: how long after the asker acknowledged the receipt a
/// read-back DSH session waits to be archived.
pub(crate) const DSH_ARCHIVE_AFTER: Duration = Duration::from_secs(10 * 60);

fn archive_after() -> Duration {
    std::env::var("AIDE_DSH_ARCHIVE_AFTER")
        .ok()
        .and_then(|v| crate::notify::parse_go_duration(&v))
        .unwrap_or(DSH_ARCHIVE_AFTER)
}

/// `newsResultChars`.
pub(crate) const NEWS_RESULT_CHARS: usize = 2000;

/// `dshDispatched`: r is a DSH session an agent dispatched.
pub(crate) fn dsh_dispatched(r: &SessionRow) -> bool {
    r.agent == DSH_AGENT && r.created_by.starts_with("c_") && r.project_id != AIDE_BRIDGE_PROJECT
}

/// `receiptCut`: the receipt of a result this long carries only its start.
fn receipt_cut(result: &str) -> bool {
    aide_provider::truncate(result, NEWS_RESULT_CHARS).1
}

/// `live.awaitsReadBack`: the session waits for its receipt's agent to read
/// its result back, to be archived (its mu held).
pub(crate) fn awaits_read_back(st: &LiveState, rc: &ReceiptMeta) -> bool {
    dsh_dispatched(&st.row) && !rc.kept && (rc.kind == "turn_done" || rc.kind == "interrupted")
}

/// `resultRead.by`: inbox (or the agent that took its place) read the
/// result of turn.
fn read_by(r: Option<&ResultRead>, inbox: &str, turn: u32, next: &HashMap<String, String>) -> bool {
    let Some(r) = r else { return false };
    let by = r.by.as_deref().unwrap_or_default();
    r.turn == turn
        && (by.iter().any(|b| b == inbox) || next.get(inbox).is_some_and(|n| !n.is_empty() && by.contains(n)))
}

/// `dshShellPrefix`: the note that DSH session <ref> was made by Aide and
/// may never get a message; `dshShellsNoted`: the sessions made before were
/// noted too.
pub(crate) const DSH_SHELL_PREFIX: &str = "dsh-shell/";
pub(crate) const DSH_SHELLS_NOTED: &str = "dsh-shells-noted";
/// `dshShellStart`: how long a new one may take to get its first message.
const DSH_SHELL_START: Duration = Duration::from_secs(10 * 60);
/// `dshShellsAtOnce`: at most this many asked of the plugin each round.
const DSH_SHELLS_AT_ONCE: usize = 20;

impl Sessions {
    /// `noteResultRead`: p read sess's result (Get): an agent that read all
    /// of a result the receipt carried only the start of.
    pub(crate) fn note_result_read(&self, p: &Principal, sess: &Session) {
        if p.kind != PrincipalKind::Client
            || sess.agent != DSH_AGENT
            || turn_busy(sess.status)
            || !receipt_cut(&sess.result)
        {
            return;
        }
        let turn = sess.progress.as_option().map_or(0, |g| g.turn_count);
        self.edit_meta(&sess.session_id, |m| {
            let by: Vec<String> = match &m.result_read {
                Some(r) if r.turn == turn => r.by.clone().unwrap_or_default(),
                _ => Vec::new(),
            };
            if by.contains(&p.client_id) {
                return false;
            }
            let mut by = by;
            by.push(p.client_id.clone());
            m.result_read = Some(ResultRead { turn, by: Some(by) });
            true
        });
    }

    /// `readBack`: the DSH sessions an agent dispatched whose last turn's
    /// asker acknowledged its receipt a while ago and read its result
    /// (all of it, when the receipt carried only its start), and that wait
    /// for nothing.
    pub(crate) fn read_back(&self, now: SystemTime, next: &HashMap<String, String>) -> Vec<String> {
        let after = archive_after();
        let mut out = Vec::new();
        for l in self.all_live() {
            let mut st = l.mu.lock().unwrap();
            if dsh_dispatched(&st.row) && !st.row.meta_loaded {
                st.row.meta = self.load_session_meta(&l.id);
                st.row.meta_loaded = true;
            }
            let r = &st.row;
            let m = &r.meta;
            let Some(rc) = m.receipt.as_ref() else { continue };
            let turn = r.progress.turn_count;
            let quiet = r.status.as_known() == Some(SessionStatus::SESSION_STATUS_IDLE)
                && awaits_read_back(&st, rc)
                && rc.turn == turn
                && r.background.is_empty()
                && st.asked.is_empty()
                && st.follow_ups.is_empty()
                && !st.restarting
                && st.pending.text.is_empty()
                && st.pending.files.is_empty()
                && m.unfinished.is_none()
                && !m.pinned
                && m.draft.is_none()
                && m.put_off.is_none();
            if quiet
                && rc.to.iter().any(|t| {
                    t.asker
                        && t.state == State::STATE_HANDLED as i32
                        && t.at.0.is_some_and(|at| now.duration_since(at).unwrap_or_default() >= after)
                        && (!receipt_cut(&r.result) || read_by(m.result_read.as_ref(), &t.inbox, rc.turn, next))
                })
            {
                out.push(l.id.clone());
            }
        }
        out
    }

    /// `noteDSHShell`: a DSH session Aide made (made: a new one), noted
    /// until it gets its first message.
    pub(crate) fn note_dsh_shell(&self, agent: &str, r#ref: &str, made: bool) {
        if agent != DSH_AGENT || !made {
            return;
        }
        let at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs().to_string();
        if let Err(e) = self.st.set(&format!("{DSH_SHELL_PREFIX}{}", r#ref), at.as_bytes()) {
            self.warn(
                "a new DSH session not noted: left in DSH Desktop's list if it never gets a message",
                &[("session", r#ref.to_string()), ("err", crate::text(&e))],
            );
        }
    }

    /// `withDSHRef`: calls f with the live session (its mu held) that works
    /// in DSH session ref; false when none does.
    fn with_dsh_ref(&self, r#ref: &str, f: impl FnOnce(&Live, &mut LiveState)) -> bool {
        for l in self.all_live() {
            let mut st = l.mu.lock().unwrap();
            if st.row.agent == DSH_AGENT && st.row.provider_ref == r#ref {
                f(&l, &mut st);
                return true;
            }
        }
        false
    }

    /// `dshRefInUse`: an Aide session works in DSH session ref now, or waits to.
    pub(crate) fn dsh_ref_in_use(&self, r#ref: &str) -> bool {
        let mut in_use = false;
        self.with_dsh_ref(r#ref, |_, st| {
            in_use = st.sess.is_some() || turn_busy(st.row.status) || !st.asked.is_empty() || !st.follow_ups.is_empty();
        });
        in_use
    }

    /// `forgetDSHRef`: the Aide session of DSH session ref (deleted there)
    /// starts a new one at its next turn.
    pub(crate) fn forget_dsh_ref(&self, r#ref: &str) {
        let mut had = None;
        self.with_dsh_ref(r#ref, |l, st| {
            if st.sess.is_none() {
                st.row.provider_ref.clear();
                had = Some(l.id.clone());
            }
        });
        if let Some(id) = had
            && let Some(l) = self.all_live().into_iter().find(|l| l.id == id)
        {
            self.store_row(&l, false);
        }
    }
}

impl Machine {
    /// `archiveReadBackDSH`: archives the DSH sessions an agent dispatched
    /// and read back (archive_watch calls it after each sync).
    pub(crate) async fn archive_read_back_dsh(&self, now: SystemTime) {
        for id in self.sessions.read_back(now, &self.successors()) {
            if let Err(e) = self
                .sessions
                .archive_why(
                    &Principal::owner(),
                    &id,
                    "archived by Aide: the agent that asked for its last turn read the result",
                )
                .await
            {
                self.info(
                    "a DSH session whose result was read back is not archived yet",
                    &[("session", id.clone()), ("err", crate::text(&e))],
                );
                continue;
            }
            self.info(
                "DSH session archived: the agent that asked for its last turn read the result",
                &[("session", id)],
            );
        }
    }

    /// `noteOldDSHShells`: once, the DSH sessions Aide made before it noted
    /// them, as made long ago.
    fn note_old_dsh_shells(&self) -> crate::Result<()> {
        if self.st.get(DSH_SHELLS_NOTED)?.is_some() {
            return Ok(());
        }
        let rows = self.st.sessions("agent = ? AND provider_ref != ''", &[&DSH_AGENT])?;
        for r in rows {
            self.st.set(&format!("{DSH_SHELL_PREFIX}{}", r.provider_ref), b"0")?;
        }
        self.st.set(DSH_SHELLS_NOTED, b"1")
    }

    /// `discardDSHShells`: deletes from DSH Desktop's list the DSH sessions
    /// Aide made that never got a message; DSH refuses ("used") any that did.
    pub(crate) async fn discard_dsh_shells(&self, b: &mut Bridge, a: &mut DshAttacher) {
        if !b.hello.has("discard") {
            return;
        }
        let notes = match self.note_old_dsh_shells().and_then(|()| self.st.with_prefix(DSH_SHELL_PREFIX)) {
            Ok(n) => n,
            Err(e) => {
                self.warn("DSH sessions that may never have got a message not read", &[("err", crate::text(&e))]);
                return;
            }
        };
        let (now, mut asked) = (Instant::now(), 0);
        for (key, v) in notes {
            let r = key.strip_prefix(DSH_SHELL_PREFIX).unwrap_or(&key).to_string();
            if later_than(&a.discard_later, &r, now) || self.sessions.dsh_ref_in_use(&r) {
                continue;
            }
            asked += 1;
            if asked > DSH_SHELLS_AT_ONCE {
                return;
            }
            let res = b.discard(Duration::from_secs(15), &r).await;
            let made: u64 = String::from_utf8_lossy(&v).parse().unwrap_or(0);
            let old = SystemTime::now().duration_since(UNIX_EPOCH + Duration::from_secs(made)).unwrap_or_default()
                > DSH_SHELL_START;
            let code = match &res {
                Ok(()) => None,
                Err(BridgeErr::Refused { code, .. }) => Some(code.as_str()),
                Err(_) => return, // the plugin stopped answering: the next connection goes on
            };
            let gone = match code {
                None => {
                    self.info("DSH session deleted: it never got a message", &[("session", r.clone())]);
                    self.audit_log(AuditRecord {
                        kind: "dsh.discard".into(),
                        subject: "aide".into(),
                        session: r.clone(),
                        decision: "allow".into(),
                        detail: "never got a message".into(),
                        ..Default::default()
                    });
                    true
                }
                Some("not-found") if old => true,
                _ => false,
            };
            if gone {
                self.sessions.forget_dsh_ref(&r);
                let _ = self.st.set(&dsh_attached_key(&r), b"gone"); // no place in the sidebar to give it
            }
            match code {
                _ if gone => {
                    let _ = self.st.delete_if(&key, &v);
                    a.discard_later.remove(&r);
                }
                Some("used" | "bad-request") => {
                    let _ = self.st.delete_if(&key, &v);
                    a.discard_later.remove(&r);
                }
                Some("unavailable") => return,
                Some(c) => {
                    if c != "busy" && c != "not-found" && !a.discard_later.contains_key(&r) {
                        let msg = match &res {
                            Err(BridgeErr::Refused { message, .. }) => message.clone(),
                            _ => String::new(),
                        };
                        self.warn(
                            "DSH session that may never have got a message not deleted",
                            &[("session", r.clone()), ("code", c.to_string()), ("err", msg)],
                        );
                    }
                    a.discard_later.insert(r, now + DSH_ATTACH_RETRY);
                }
                None => unreachable!(),
            }
        }
    }
}
