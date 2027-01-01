//! A question the agent asks pauses its turn
//! (WAITING_INPUT) until someone answers it, declines it, or it times out;
//! the agent is never left with an empty answer.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{
    AnswerQuestionRequest, Question as PbQuestion, QuestionAsked, QuestionItem, QuestionOption, QuestionResolution,
    QuestionResolved, Session, SessionStatus,
};
use buffa::{EnumValue, MessageField};
use connectrpc::ErrorCode;

use crate::audit::{AuditRecord, sha};
use crate::sessions::{Live, Principal, PrincipalKind, Sessions};
use crate::store::SessionRow;
use crate::{Result, cerr};

type PbAnswer = aide_proto::aide::session::v1::Answer;

const RUNNING: SessionStatus = SessionStatus::SESSION_STATUS_RUNNING;
const WAITING_INPUT: SessionStatus = SessionStatus::SESSION_STATUS_WAITING_INPUT;

/// `DefaultQuestionTimeout`: how long a question waits for an answer when
/// the session does not say.
pub const DEFAULT_QUESTION_TIMEOUT: Duration = Duration::from_secs(30 * 60);

// What the agent is told when no answer comes. It must never get an empty
// answer: it would silently invent one.
const DECLINED_MESSAGE: &str = "The user declined to answer. Do not wait for an answer; continue with your best judgment and state the assumption you made.";
const NO_ANSWERERS_PROMPT: &str =
    "No one can answer questions in this session. Continue with your best judgment and state the assumption you made.";

/// `noAnswerMessage`.
fn no_answer_message(timeout: Duration) -> String {
    format!(
        "No one answered within {}. Do not wait for an answer; continue with your best judgment and state the assumption you made.",
        crate::sessions::go_duration(timeout)
    )
}

/// `question`: a question waiting for an answer. Clones share whether it
/// was resolved (Go's pointer).
#[derive(Clone)]
pub(crate) struct Question {
    pub(crate) q: PbQuestion,
    /// The provider's id.
    pub(crate) reference: String,
    pub(crate) ps: Arc<dyn aide_provider::Session>,
    pub(crate) since: SystemTime,
    pub(crate) resolved: Arc<AtomicBool>,
}

impl std::fmt::Debug for Question {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Question").field("id", &self.q.question_id).field("ref", &self.reference).finish()
    }
}

impl Question {
    fn is(&self, o: &Question) -> bool {
        Arc::ptr_eq(&self.resolved, &o.resolved)
    }
}

/// `turnActive`: a turn is under way (running, or paused on a question).
pub(crate) fn turn_active(st: EnumValue<SessionStatus>) -> bool {
    st == RUNNING || st == WAITING_INPUT
}

/// `questionTimeout`: the session's question timeout (0: nobody answers).
pub(crate) fn question_timeout(r: &SessionRow) -> Duration {
    if r.question_timeout < 0 {
        return DEFAULT_QUESTION_TIMEOUT;
    }
    Duration::from_secs(r.question_timeout as u64)
}

fn ts<P: buffa::ProtoBox<buffa_types::google::protobuf::Timestamp>>(
    t: SystemTime,
) -> MessageField<buffa_types::google::protobuf::Timestamp, P> {
    MessageField::some(t.into())
}

impl Sessions {
    /// `ask`: records the agent's question and pauses the turn on it.
    pub(crate) async fn ask(&self, l: &Arc<Live>, ps: &Arc<dyn aide_provider::Session>, pq: aide_provider::Question) {
        let now = SystemTime::now();
        let (w, timeout, by, id, q) = {
            let mut st = l.mu.lock().unwrap();
            let same = st.sess.as_ref().is_some_and(|s| crate::sessions::same_sess(s, ps));
            if !same || !turn_active(st.row.status) || st.finishing {
                // Of a process or turn that ended since its event was read:
                // it pauses nothing (工单 #239 S-L05).
                return;
            }
            st.question_seq += 1;
            let mut q = PbQuestion {
                question_id: format!("q_{}_{}", st.turn, st.question_seq),
                turn: st.turn,
                asked_at: ts(now),
                ..Default::default()
            };
            for it in &pq.items {
                let mut pi = QuestionItem {
                    id: it.id.clone(),
                    header: it.header.clone(),
                    text: it.text.clone(),
                    multi_select: it.multi_select,
                    allow_other: it.allow_other || it.options.is_empty(),
                    secret: it.secret,
                    optional: it.optional,
                    ..Default::default()
                };
                for o in &it.options {
                    pi.options.push(QuestionOption {
                        label: o.label.clone(),
                        description: o.description.clone(),
                        ..Default::default()
                    });
                }
                q.items.push(pi);
            }
            let timeout = question_timeout(&st.row);
            if !timeout.is_zero() {
                q.expires_at = ts(now + timeout);
            }
            let w = Question {
                q: q.clone(),
                reference: pq.id.clone(),
                ps: ps.clone(),
                since: now,
                resolved: Arc::new(AtomicBool::new(false)),
            };
            if !timeout.is_zero() {
                st.questions.push(w.clone());
                st.row.progress.pending_question = MessageField::some(st.questions[0].q.clone());
                // Put off or not, it waits on the owner now (later.rs).
                self.set_later_locked(&mut st, None);
            }
            (w, timeout, st.row.created_by.clone(), st.row.id.clone(), q)
        };
        let qid = q.question_id.clone();
        let detail = question_detail(&q);
        let asked = QuestionAsked { question: MessageField::some(q), ..Default::default() };
        self.emit(l, crate::sessions::event(Kind::QuestionAsked(Box::new(asked))));
        self.audit_log(AuditRecord {
            kind: "session.question".into(),
            subject: by,
            session: id,
            action: qid,
            decision: "ask".into(),
            detail,
            ..Default::default()
        });
        if timeout.is_zero() {
            let r = aide_provider::Reply { declined: true, message: NO_ANSWERERS_PROMPT.into(), ..Default::default() };
            self.reply(l, &w, r, QuestionResolution::QUESTION_RESOLUTION_TIMED_OUT, "aide", Vec::new(), Vec::new())
                .await;
            return;
        }
        let changed = {
            let mut st = l.mu.lock().unwrap();
            // Not answered, nor gone with its turn, meanwhile (工单 #239 S-L05).
            !w.resolved.load(Ordering::SeqCst) && self.set_status_locked(&mut st, WAITING_INPUT)
        };
        if changed {
            self.status_changed(l, WAITING_INPUT, "waiting for an answer");
        }
    }

    /// `reply`: sends a question's resolution to the agent; the turn goes
    /// on. False if the question was already resolved.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn reply(
        &self,
        l: &Arc<Live>,
        w: &Question,
        r: aide_provider::Reply,
        res: QuestionResolution,
        by: &str,
        answers: Vec<PbAnswer>,
        client_ids: Vec<String>,
    ) -> bool {
        let now = SystemTime::now();
        let (changed, session_id) = {
            let mut st = l.mu.lock().unwrap();
            if w.resolved.swap(true, Ordering::SeqCst) {
                return false;
            }
            // The wait does not count against the turn's time or liveness:
            // the time any question waited, once however many waited
            // together (工单 #239 S-L11).
            let mut from = w.since;
            for x in &st.questions {
                if x.since < from {
                    from = x.since;
                }
            }
            if from < st.waited_to {
                from = st.waited_to;
            }
            if let Ok(d) = now.duration_since(from)
                && !d.is_zero()
            {
                st.turn_started += d;
                st.waited_to = now;
            }
            if let Some(i) = st.questions.iter().position(|x| x.is(w)) {
                st.questions.remove(i);
            }
            st.row.progress.pending_question = MessageField::none();
            if let Some(first) = st.questions.first() {
                st.row.progress.pending_question = MessageField::some(first.q.clone());
            }
            st.last_progress = now;
            let mut changed = false;
            if st.questions.is_empty() && st.row.status == WAITING_INPUT {
                // Before the agent goes on: its turn may end right after.
                changed = self.set_status_locked(&mut st, RUNNING);
            }
            (changed, st.row.id.clone())
        };
        if changed {
            self.status_changed(l, RUNNING, "");
        }
        match tokio::time::timeout(Duration::from_secs(30), w.ps.answer(&w.reference, r)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => self.warn(
                "could not answer the agent's question",
                &[("session", session_id.clone()), ("question", w.q.question_id.clone()), ("err", e.to_string())],
            ),
            Err(_) => self.warn(
                "could not answer the agent's question",
                &[
                    ("session", session_id.clone()),
                    ("question", w.q.question_id.clone()),
                    ("err", "context deadline exceeded".into()),
                ],
            ),
        }
        let detail = answers_detail(&answers);
        let resolved = QuestionResolved {
            question_id: w.q.question_id.clone(),
            resolution: res.into(),
            by: by.into(),
            answers: redact_answers(&w.q, &answers),
            client_message_ids: client_ids,
            ..Default::default()
        };
        self.emit(l, crate::sessions::event(Kind::QuestionResolved(Box::new(resolved))));
        let name = format!("{res:?}");
        self.audit_log(AuditRecord {
            kind: "session.question".into(),
            subject: by.into(),
            session: session_id,
            action: w.q.question_id.clone(),
            decision: name.trim_start_matches("QUESTION_RESOLUTION_").to_lowercase(),
            detail,
            ..Default::default()
        });
        true
    }

    /// `dropQuestions`: forgets the questions of a turn that ended or
    /// stopped.
    pub(crate) fn drop_questions(&self, l: &Arc<Live>) {
        let qs = {
            let mut st = l.mu.lock().unwrap();
            let qs = std::mem::take(&mut st.questions);
            for w in &qs {
                w.resolved.store(true, Ordering::SeqCst);
            }
            st.row.progress.pending_question = MessageField::none();
            qs
        };
        for w in qs {
            let r = QuestionResolved {
                question_id: w.q.question_id.clone(),
                resolution: QuestionResolution::QUESTION_RESOLUTION_CANCELLED.into(),
                ..Default::default()
            };
            self.emit(l, crate::sessions::event(Kind::QuestionResolved(Box::new(r))));
        }
    }

    /// `expireQuestions`: tells the agent to go on when nobody answered in
    /// time.
    pub(crate) async fn expire_questions(&self, l: &Arc<Live>, now: SystemTime) {
        let (due, timeout) = {
            let st = l.mu.lock().unwrap();
            let due: Vec<Question> = st
                .questions
                .iter()
                .filter(|w| {
                    w.q.expires_at
                        .as_option()
                        .and_then(|e| SystemTime::try_from(e.clone()).ok())
                        .is_some_and(|e| now > e)
                })
                .cloned()
                .collect();
            (due, question_timeout(&st.row))
        };
        for w in due {
            let r = aide_provider::Reply { declined: true, message: no_answer_message(timeout), ..Default::default() };
            self.reply(l, &w, r, QuestionResolution::QUESTION_RESOLUTION_TIMED_OUT, "aide", Vec::new(), Vec::new())
                .await;
        }
    }

    /// `AnswerQuestion`: answers (or declines) the agent's pending question.
    pub(crate) async fn answer_question(&self, p: &Principal, req: &AnswerQuestionRequest) -> Result<Session> {
        let (l, r) = self.find(p, &req.session_id, false)?;
        // The owner, the session's creator, or whoever asked for the turn.
        if p.kind != PrincipalKind::Owner
            && !self.can_write(p, &r)
            && !l.as_ref().is_some_and(|l| Sessions::asked_by(l, &p.id()))
        {
            return Err(cerr(ErrorCode::PermissionDenied, "only who asked for the turn may answer its question"));
        }
        let Some(l) = l else {
            return Err(cerr(ErrorCode::FailedPrecondition, "session has ended"));
        };
        let w = {
            let st = l.mu.lock().unwrap();
            st.questions.iter().find(|x| req.question_id.is_empty() || x.q.question_id == req.question_id).cloned()
        };
        let Some(w) = w else {
            if !req.question_id.is_empty() {
                return Err(cerr(
                    ErrorCode::FailedPrecondition,
                    format!(
                        "question {} is not waiting for an answer (answered, timed out, or its turn ended)",
                        req.question_id
                    ),
                ));
            }
            return Err(cerr(ErrorCode::FailedPrecondition, "the agent is not waiting for an answer"));
        };
        if req.decline {
            let r = aide_provider::Reply { declined: true, message: DECLINED_MESSAGE.into(), ..Default::default() };
            self.reply(&l, &w, r, QuestionResolution::QUESTION_RESOLUTION_DECLINED, &p.id(), Vec::new(), Vec::new())
                .await;
        } else {
            let answers = check_answers(&w.q, &req.answers)?;
            let r = aide_provider::Reply { answers: provider_answers(&answers), ..Default::default() };
            self.reply(&l, &w, r, QuestionResolution::QUESTION_RESOLUTION_ANSWERED, &p.id(), answers, Vec::new()).await;
        }
        if p.kind == PrincipalKind::Owner {
            self.opened_later(&l); // answering is coming back to it
        }
        let st = l.mu.lock().unwrap();
        Ok(self.to_proto(&st.row))
    }

    /// `answerWithText`: answers the pending question with a message's text
    /// (a message sent while the agent waits is its answer). False: no
    /// question.
    pub(crate) async fn answer_with_text(&self, l: &Arc<Live>, by: &str, text: String, client_ids: &[String]) -> bool {
        let w = {
            let st = l.mu.lock().unwrap();
            match st.questions.first() {
                Some(w) => w.clone(),
                None => return false,
            }
        };
        let answers = text_answers(&w.q, &text);
        let r = aide_provider::Reply { answers: provider_answers(&answers), ..Default::default() };
        self.reply(l, &w, r, QuestionResolution::QUESTION_RESOLUTION_ANSWERED, by, answers, client_ids.to_vec()).await
    }
}

/// The answers a message's text gives each item of q (answerWithText).
fn text_answers(q: &PbQuestion, text: &str) -> Vec<PbAnswer> {
    let mut answers = Vec::new();
    for it in &q.items {
        let mut a = PbAnswer { item_id: it.id.clone(), text: text.to_string(), ..Default::default() };
        for o in &it.options {
            // The reply names an option.
            if eq_fold(text.trim(), &o.label) {
                a.selected = vec![o.label.clone()];
                a.text = String::new();
            }
        }
        if it.multi_select && a.selected.is_empty() {
            // Several, then any typed text (工单 #179).
            let labels: Vec<String> = it.options.iter().map(|o| o.label.clone()).collect();
            let (sel, rest) = aide_provider::split_answer(text.trim(), &labels);
            if !sel.is_empty() {
                a.selected = sel;
                a.text = rest;
            }
        }
        answers.push(a);
    }
    answers
}

/// `strings.EqualFold`: equal under Unicode simple case folding.
pub(crate) fn eq_fold(a: &str, b: &str) -> bool {
    let mut x = a.chars();
    let mut y = b.chars();
    loop {
        match (x.next(), y.next()) {
            (None, None) => return true,
            (Some(c), Some(d)) => {
                if c != d && !c.to_lowercase().eq(d.to_lowercase()) && !c.to_uppercase().eq(d.to_uppercase()) {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

/// `checkAnswers`: validates answers against the question: every item is
/// answered, options are named as offered (any case), free text only where
/// accepted.
pub(crate) fn check_answers(q: &PbQuestion, given: &[PbAnswer]) -> Result<Vec<PbAnswer>> {
    let mut by_id: std::collections::HashMap<&str, &PbAnswer> = std::collections::HashMap::new();
    for a in given {
        by_id.insert(a.item_id.as_str(), a);
    }
    if q.items.len() == 1 && given.len() == 1 && given[0].item_id.is_empty() {
        by_id.insert(q.items[0].id.as_str(), &given[0]);
    }
    let mut out = Vec::new();
    for it in &q.items {
        let mut a = by_id.get(it.id.as_str()).copied();
        if a.is_none() {
            // By header, as the CLI lets people name them.
            for x in given {
                if !x.item_id.is_empty() && eq_fold(&x.item_id, &it.header) {
                    a = Some(x);
                }
            }
        }
        let a = match a {
            Some(a) if !(a.selected.is_empty() && a.text.trim().is_empty()) => a,
            _ => {
                if it.optional {
                    continue;
                }
                return Err(cerr(ErrorCode::InvalidArgument, format!("no answer for {} ({})", goq(&it.header), it.id)));
            }
        };
        if a.selected.len() > 1 && !it.multi_select {
            return Err(cerr(ErrorCode::InvalidArgument, format!("{} takes one option", goq(&it.header))));
        }
        if !a.text.is_empty() && !it.allow_other {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("{} takes one of its options, not free text", goq(&it.header)),
            ));
        }
        let mut ans = PbAnswer { item_id: it.id.clone(), text: a.text.trim().to_string(), ..Default::default() };
        for sel in &a.selected {
            let mut label = String::new();
            for o in &it.options {
                if eq_fold(sel.trim(), &o.label) {
                    label = o.label.clone();
                }
            }
            if label.is_empty() {
                return Err(cerr(
                    ErrorCode::InvalidArgument,
                    format!("{} has no option {} (options: {})", goq(&it.header), goq(sel), option_labels(it)),
                ));
            }
            ans.selected.push(label);
        }
        out.push(ans);
    }
    Ok(out)
}

use aide_base::goquote::quote as goq;

fn option_labels(it: &QuestionItem) -> String {
    it.options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>().join(", ")
}

fn provider_answers(r#as: &[PbAnswer]) -> Vec<aide_provider::Answer> {
    r#as.iter()
        .map(|a| aide_provider::Answer {
            item_id: a.item_id.clone(),
            selected: a.selected.clone(),
            text: a.text.clone(),
        })
        .collect()
}

/// `redactAnswers`: hides the answers to secret items.
pub(crate) fn redact_answers(q: &PbQuestion, r#as: &[PbAnswer]) -> Vec<PbAnswer> {
    let secret: std::collections::HashMap<&str, bool> = q.items.iter().map(|it| (it.id.as_str(), it.secret)).collect();
    r#as.iter()
        .map(|a| {
            if secret.get(a.item_id.as_str()).copied().unwrap_or(false) {
                PbAnswer { item_id: a.item_id.clone(), text: "[secret]".into(), ..Default::default() }
            } else {
                a.clone()
            }
        })
        .collect()
}

fn question_detail(q: &PbQuestion) -> String {
    q.items.iter().map(|it| format!("item={}:{}", it.id, sha(&it.text))).collect::<Vec<_>>().join(" ")
}

fn answers_detail(r#as: &[PbAnswer]) -> String {
    r#as.iter()
        .map(|a| format!("answer={}:{}", a.item_id, sha(&format!("{}\x00{}", a.selected.join("\x00"), a.text))))
        .collect::<Vec<_>>()
        .join(" ")
}
