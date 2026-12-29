//! `receipts277.go`: receipts their dispatcher gets, and a turn that ended
//! not being taken for work done (工单 #277).
//!
//! A receipt goes to the client that took the place of the one it was for
//! (Grant.replaces_client_ids, as the rooms do), and what became of it is
//! kept with the session (Session.receipt): sent, waiting on the machine,
//! or dropped and why. A turn that ended with its work not done has a
//! receipt of its own kind, "turn_unfinished", saying why, and the session
//! keeps why (Session.unfinished); work in the background that stops with
//! its process is written to its dispatcher too ("background_stopped").

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::SystemTime;

use aide_proto::aide::inbox::v1::{Address, Message};
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::receipt_recipient::State;
use aide_proto::aide::session::v1::unfinished_reason::Kind as Why;
use aide_proto::aide::session::v1::{
    OutputCheck, ReceiptDelivery, ReceiptRecipient, SessionEvent, SessionStatus, TurnUnfinished, UnfinishedReason,
    output_check,
};
use buffa::{EnumValue, MessageField};
use regex::Regex;

use crate::feed::as_time;
use crate::news::ReceiptFacts;
use crate::sessionmeta::{GoTime, ReceiptMeta, UnfinishedMeta, UnfinishedWhy};
use crate::sessions::{NoticeSession, Sessions};
use crate::{Machine, checks::timestamp};

/// `unfinishedMeta.toProto`.
fn unfinished_to_proto(u: Option<&UnfinishedMeta>) -> Option<TurnUnfinished> {
    let u = u?;
    if u.reasons.is_empty() {
        return None;
    }
    Some(TurnUnfinished {
        turn: u.turn,
        at: u.at.0.map(timestamp).into(),
        reasons: u
            .reasons
            .iter()
            .map(|r| UnfinishedReason { kind: EnumValue::from(r.kind), detail: r.detail.clone(), ..Default::default() })
            .collect(),
        ..Default::default()
    })
}

/// `unfinishedOf`.
fn unfinished_of(p: Option<&TurnUnfinished>) -> Option<UnfinishedMeta> {
    let p = p?;
    if p.reasons.is_empty() {
        return None;
    }
    Some(UnfinishedMeta {
        turn: p.turn,
        at: GoTime(Some(p.at.as_option().map(as_time).unwrap_or(SystemTime::UNIX_EPOCH))),
        reasons: p.reasons.iter().map(|r| UnfinishedWhy { kind: r.kind.to_i32(), detail: r.detail.clone() }).collect(),
    })
}

/// `unfinishedProto`: what the session shows: nothing while a turn runs,
/// which is the work going on.
pub(crate) fn unfinished_proto(st: EnumValue<SessionStatus>, u: Option<&UnfinishedMeta>) -> Option<TurnUnfinished> {
    if crate::sessions::turn_busy(st) {
        return None;
    }
    unfinished_to_proto(u)
}

/// `receiptMeta.proto`.
pub(crate) fn receipt_proto(r: Option<&ReceiptMeta>) -> Option<ReceiptDelivery> {
    let r = r?;
    if r.to.is_empty() {
        return None;
    }
    Some(ReceiptDelivery {
        turn: r.turn,
        kind: r.kind.clone(),
        recipients: r
            .to
            .iter()
            .map(|t| ReceiptRecipient {
                inbox: t.inbox.clone(),
                name: t.name.clone(),
                state: EnumValue::from(t.state),
                reason: t.reason.clone(),
                message_id: t.message_id.clone(),
                redirected_from: t.redirected_from.clone(),
                at: t.at.0.map(timestamp).into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    })
}

impl Sessions {
    /// `expectsPullRequest`: session id was started expecting a pull
    /// request.
    pub(crate) fn expects_pull_request(&self, id: &str) -> bool {
        let mut expect = false;
        self.edit_meta(id, |m| {
            expect = m.expect_pull_request;
            false
        });
        expect
    }

    /// `keepUnfinished`: keeps why the session's last turn is not the end
    /// of its work; None: it is (or it failed, which its receipt says).
    pub(crate) fn keep_unfinished(&self, id: &str, u: Option<&TurnUnfinished>) {
        self.edit_meta(id, |m| {
            if m.unfinished.is_none() && u.is_none() {
                return false;
            }
            m.unfinished = unfinished_of(u);
            true
        });
    }

    /// `noteReceipt`: keeps where a turn's receipt goes, each recipient
    /// waiting until the post office has it; None: the turn had no agent
    /// to write to.
    pub(crate) fn note_receipt(&self, id: &str, r: Option<&ReceiptMeta>) {
        self.edit_meta(id, |m| {
            if m.receipt.is_none() && r.is_none() {
                return false;
            }
            m.receipt = r.cloned();
            true
        });
    }

    /// `receiptDelivered`: keeps what became of the receipt message msg_id
    /// of session id; nothing when it is not the session's last receipt.
    pub(crate) fn receipt_delivered(
        &self,
        id: &str,
        msg_id: &str,
        state: State,
        reason: &str,
        inbox: &str,
        from: &str,
    ) {
        self.edit_meta(id, |m| {
            let Some(r) = m.receipt.as_mut() else { return false };
            let Some(t) = r.to.iter_mut().find(|t| t.message_id == msg_id) else { return false };
            if t.state == state as i32 && t.reason == reason && (inbox.is_empty() || t.inbox == inbox) {
                return false;
            }
            t.state = state as i32;
            t.reason = reason.into();
            t.at = GoTime::now();
            if !inbox.is_empty() && inbox != t.inbox {
                t.inbox = inbox.into();
                t.redirected_from = from.into();
            }
            true
        });
    }

    /// `turnOf`: the session's last turn's number, 0 when it is not live.
    pub(crate) fn turn_of(&self, id: &str) -> u32 {
        self.live(id).map_or(0, |l| l.mu.lock().unwrap().turn)
    }
}

/// `newsRecipient`: an agent a session's news goes to.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct NewsRecipient {
    pub(crate) addr: Address,
    /// The client it was for, which this one took the place of (the agent
    /// connected again).
    pub(crate) redirected_from: String,
    /// The agent that asked for the turn.
    pub(crate) asker: bool,
}

/// `newsRecipients`: whom news of s goes to: the turn's asker and the
/// session's creator, agents only (an inbox of a client, c_), each where
/// it is now (next: Machine.successors), once.
pub(crate) fn news_recipients(s: &NoticeSession, next: &HashMap<String, String>) -> Vec<NewsRecipient> {
    let mut to = vec![Address { inbox: s.asker.clone(), session: s.asker_conv.clone(), ..Default::default() }];
    if s.created_by != s.asker {
        to.push(Address { inbox: s.created_by.clone(), session: s.creator_conv.clone(), ..Default::default() });
    }
    let mut out: Vec<NewsRecipient> = Vec::new();
    for (i, mut a) in to.into_iter().enumerate() {
        if !a.inbox.starts_with("c_") {
            continue;
        }
        let mut r = NewsRecipient { asker: i == 0, ..Default::default() };
        if let Some(nx) = next.get(&a.inbox)
            && !nx.is_empty()
            && *nx != a.inbox
        {
            r.redirected_from = std::mem::replace(&mut a.inbox, nx.clone());
        }
        if out.iter().any(|o| o.addr.inbox == a.inbox && o.addr.session == a.session) {
            continue;
        }
        r.addr = a;
        out.push(r);
    }
    out
}

/// `isReceiptKind`: news of kind k is a turn's receipt.
pub(crate) fn is_receipt_kind(k: &str) -> bool {
    matches!(k, "turn_done" | "turn_unfinished" | "failure" | "interrupted")
}

impl Machine {
    /// `newsDelivered`: keeps with its session what became of news m, when
    /// m is a turn's receipt.
    pub(crate) fn news_delivered(&self, m: &Message, state: State, reason: &str, redirected_from: &str) {
        let Some(news) = m.session_news.as_option() else { return };
        if !is_receipt_kind(&news.kind) {
            return;
        }
        let inbox = if redirected_from.is_empty() {
            String::new()
        } else {
            m.to.as_option().map(|a| a.inbox.clone()).unwrap_or_default()
        };
        self.sessions.receipt_delivered(&news.session_id, &m.message_id, state, reason, &inbox, redirected_from);
    }

    /// `redirect`: points m, refused as not a contact, at the client that
    /// took the place of its recipient: the one it was for, "" for none.
    pub(crate) fn redirect(&self, m: &mut Message) -> String {
        let was = m.to.as_option().map(|a| a.inbox.clone()).unwrap_or_default();
        let nx = self.successors().get(&was).cloned().unwrap_or_default();
        if nx.is_empty() || nx == was {
            return String::new();
        }
        m.to.get_or_insert_default().inbox = nx;
        was
    }

    /// `successors` (roommove.go, M3.1's): the client each one that
    /// connected again is now, by the grants' replaces_client_ids; the
    /// newest of a chain.
    pub(crate) fn successors(&self) -> HashMap<String, String> {
        let mut next: HashMap<String, String> = HashMap::new();
        for g in self.grants() {
            for old in &g.replaces_client_ids {
                if !old.is_empty() && *old != g.client_id {
                    next.insert(old.clone(), g.client_id.clone());
                }
            }
        }
        // A client that took the place of one, then had its own place
        // taken: the newest.
        let olds: Vec<String> = next.keys().cloned().collect();
        for old in olds {
            let mut to = next[&old].clone();
            let mut seen = std::collections::HashSet::from([old.clone()]);
            while let Some(n) = next.get(&to).filter(|n| !n.is_empty()).cloned() {
                if !seen.insert(to.clone()) {
                    break;
                }
                to = n;
            }
            next.insert(old, to);
        }
        next
    }
}

/// `turnUnfinished`: why the turn e ended is not the end of the session's
/// work, None when it is; only a turn that ended as done is looked at (a
/// failed or interrupted one says so in its own receipt). oc is the check
/// of its expected outputs, rc what it left, expect_pr whether it was
/// started expecting a pull request.
pub(crate) fn turn_unfinished(
    s: &NoticeSession,
    e: &SessionEvent,
    oc: Option<&OutputCheck>,
    rc: Option<&ReceiptFacts>,
    expect_pr: bool,
) -> Option<TurnUnfinished> {
    let Some(Kind::TurnCompleted(tc)) = &e.kind else { return None };
    if tc.failure.is_set() {
        return None;
    }
    let mut why = Vec::new();
    let mut add = |k: Why, detail: String| {
        why.push(UnfinishedReason { kind: EnumValue::from(k), detail, ..Default::default() });
    };
    if !s.background.is_empty() {
        add(Why::KIND_BACKGROUND, s.background.join("; "));
    }
    let said = says_unfinished(&tc.result);
    if !said.is_empty() {
        add(Why::KIND_SAYS_UNFINISHED, said);
    }
    if let Some(oc) = oc
        && oc.state == output_check::State::STATE_MISSING
    {
        add(Why::KIND_OUTPUTS_MISSING, oc.missing.join(", "));
    }
    if expect_pr
        && let Some(rc) = rc
        && rc.pull_request.is_empty()
    {
        // No branch of its own (unfinished_text).
        let detail = if rc.in_place { String::new() } else { rc.branch.clone() };
        add(Why::KIND_NO_PULL_REQUEST, detail);
    }
    if why.is_empty() {
        return None;
    }
    let at = if e.ts.is_set() { e.ts.clone() } else { MessageField::some(timestamp(SystemTime::now())) };
    Some(TurnUnfinished { turn: tc.turn, reasons: why, at, ..Default::default() })
}

/// What a reply says when the work it reports on goes on, or is not done
/// (the agent's own words, Chinese or English). A guess from words, so it
/// is only said, with the words: nothing is stopped or run again for it.
static UNFINISHED_WORDS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"(还|仍|都还|都仍)(在|正在)(跑|运行|执行|进行|处理|等)",
        r"正在后台|后台(还|仍)|在后台(跑|运行|执行)",
        r"(待|等|等到|等待)[^。！？!?\n]{0,24}(跑完|完成|结束|收拢|返回|合并|就绪)(后|之后|再|以后)",
        r"稍后(再|会|继续|回报|汇报|补上|跟进)",
        r"(尚未|还没有?|仍未|暂未)(完成|做完|跑完|结束|收拢|开始|开成?|提交|推送|验证)",
        r"(?i)\bstill (running|in progress|working|going|pending|executing|waiting)\b",
        r"(?i)\b(running|continues|continuing|working) in the background\b",
        r"(?i)\bonce (it|they|those|these|both|each|the \w+( \w+)?) (finish|finishes|complete|completes|is done|are done|return|returns|land|lands)\b",
        r"(?i)\bwaiting (for|on) [^.!?\n]{0,60}\b(to (finish|complete|return)|before)\b",
        r"(?i)\bI('ll| will) (check back|report back|follow up|continue once|pick (it|this) up|open the (pr|pull request)s? (once|when|after))",
        r"(?i)\b(is|are|work is|task is|tasks are) not (yet )?(finished|done|complete)\b",
        r"(?i)\bhaven't (yet )?(finished|completed|opened|pushed)\b",
    ]
    .iter()
    .map(|r| go_regex(r))
    .collect()
});

/// Said just before, the words say the opposite ("no task is still
/// running", 「没有还在跑的」).
static UNFINISHED_NEGATED: LazyLock<Regex> = LazyLock::new(|| {
    go_regex(
        r"(?i)(没有|无|不再|都已|均已|已全部|已经全部|\bno\b|\bnone\b|\bnothing\b|\bno longer\b|\bneither\b)[^。！？!?\n]{0,12}$",
    )
});
static SENTENCE_END: LazyLock<Regex> = LazyLock::new(|| go_regex(r"[。！？!?\n]|\.(\s|$)"));

/// A Go RE2 pattern in Rust's regex: `\b`, `\w` and `\s` are ASCII in RE2.
fn go_regex(p: &str) -> Regex {
    let p = p.replace(r"\b", r"(?-u:\b)").replace(r"\w", r"[0-9A-Za-z_]").replace(r"\s", r"[\t\n\f\r ]");
    Regex::new(&p).expect("a valid pattern")
}

/// `saysUnfinished`: the sentence of an agent's reply saying its work
/// goes on or is not done, "" for none; at most 200 characters. The
/// reply's end counts most: its last 4000 bytes are read.
pub(crate) fn says_unfinished(reply: &str) -> String {
    let mut reply = reply;
    if reply.len() > 4000 {
        let mut cut = reply.len() - 4000;
        while cut < reply.len() && !reply.is_char_boundary(cut) {
            cut += 1;
        }
        reply = &reply[cut..];
    }
    for re in UNFINISHED_WORDS.iter() {
        for m in re.find_iter(reply) {
            let (start, end) = sentence_around(reply, m.start(), m.end());
            if UNFINISHED_NEGATED.is_match(&reply[start..m.start()]) {
                continue;
            }
            return clip_runes(reply[start..end].trim(), 200);
        }
    }
    String::new()
}

/// `sentenceAround`: the sentence of text that holds [from, to).
fn sentence_around(text: &str, from: usize, to: usize) -> (usize, usize) {
    let start = SENTENCE_END.find_iter(&text[..from]).last().map_or(0, |m| m.end());
    let end = SENTENCE_END.find(&text[to..]).map_or(text.len(), |m| to + m.end());
    (start, end)
}

/// `clipRunes`.
pub(crate) fn clip_runes(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n).collect();
    out.push('…');
    out
}

/// `unfinishedText`: says why, for the receipt's text.
pub(crate) fn unfinished_text(b: &mut String, u: Option<&TurnUnfinished>) {
    let Some(u) = u else { return };
    for r in &u.reasons {
        b.push_str("\n- ");
        match r.kind.as_known() {
            Some(Why::KIND_BACKGROUND) => b.push_str(&format!(
                "Work it left running in the background goes on: {}. The session goes on by itself when it ends; its next turn writes another receipt.",
                r.detail
            )),
            Some(Why::KIND_SAYS_UNFINISHED) => {
                b.push_str(&format!("Its reply says the work is not done: \"{}\"", r.detail))
            }
            Some(Why::KIND_OUTPUTS_MISSING) => b.push_str(&format!("Expected outputs missing: {}.", r.detail)),
            Some(Why::KIND_NO_PULL_REQUEST) => {
                if r.detail.is_empty() {
                    b.push_str(
                        "It was started expecting a pull request, but works in its project's folder, with no branch of its own.",
                    );
                } else {
                    b.push_str(&format!(
                        "It was started expecting a pull request, and its branch {} has none.",
                        r.detail
                    ));
                }
            }
            Some(Why::KIND_BACKGROUND_STOPPED) => b.push_str(&format!(
                "The work it left in the background stopped with its process and will not wake it: {}.",
                r.detail
            )),
            _ => {}
        }
    }
}
