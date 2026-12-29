//! The session commands (session.go, native.go).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_peer::{Client, Machine};
use aide_proto::aide::machine::v1::{
    DSHSession, DSHSessionOptionsRequest, ListDSHSessionsRequest, ReadDSHSessionRequest, ReadDSHSessionResponse,
};
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{
    Answer, AnswerQuestionRequest, ArchiveSessionRequest, Attachment, Failure as PbFailure, FailureKind,
    ForkSessionRequest, GetDiffRequest, GetSessionInsightsRequest, GetSessionRequest, InterruptSessionRequest,
    ListEventsRequest, ListSessionsRequest, PreviewRollbackRequest, PushSessionRequest, Question, QuestionItem,
    RollbackSessionRequest, SendMessageRequest, Session, SessionEvent, SessionStatus, StartSessionRequest,
    StreamEventsRequest, TurnCompleted, UnarchiveSessionRequest,
};
use buffa::{EnumValue, Enumeration, MessageField};
use connectrpc::ErrorCode;
use tokio::time::Instant;

use crate::app::{
    App, MachineRef, OfflineMachine, Stop, find_machine, ids, offline_json, offline_of, resolve_machine,
    target_machines, warm_targets,
};
use crate::cmd_projects::list_places;
use crate::errors::{
    EXIT_FAILED, EXIT_NEEDS_INPUT, EXIT_RETRYABLE, EXIT_TIMEOUT, EXIT_UNAVAILABLE, EXIT_USAGE, Failure, Result,
    canceled, deadline_exceeded,
};
use crate::flags::{Parsed, go_quote};
use crate::godur::{Nanos, SECOND};
use crate::gotime;
use crate::json::Json;
use crate::obj;
use crate::sessionstate;
use crate::term;
use crate::text::{self, ago_of, js, one_line, plural, short};
use crate::views::{
    diff_stat_view, dsh_id, event_view, failure_name, held_view, insights_view, is, is_native, native_shown,
    native_view, session_view, status_name,
};

pub(crate) type Deadline = Option<Instant>;

pub(crate) fn deadline_of(timeout: Nanos) -> Deadline {
    (timeout > 0).then(|| Instant::now() + Duration::from_nanos(timeout as u64))
}

pub(crate) fn expired(d: Deadline) -> bool {
    d.is_some_and(|d| Instant::now() >= d)
}

/// f, ended with context.DeadlineExceeded at d.
pub(crate) async fn within<T>(d: Deadline, f: impl Future<Output = Result<T>>) -> Result<T> {
    match d {
        None => f.await,
        Some(d) => tokio::time::timeout_at(d, f).await.unwrap_or_else(|_| Err(deadline_exceeded())),
    }
}

/// f, ended at d as within ends it, or once the command is told to stop.
pub(crate) async fn until<T>(d: Deadline, stop: &Stop, f: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::select! {
        r = within(d, f) => r,
        _ = stop.token.cancelled() => Err(canceled()),
    }
}

pub(crate) fn first_non_empty<'a>(ss: &[&'a str]) -> &'a str {
    ss.iter().find(|s| !s.is_empty()).copied().unwrap_or("")
}

const WAIT_HINT_ANSWER: &str =
    "`aide session answer {id} --choose <option>` or `--text <answer>` (or reply with `aide session send`)";

fn needs_input(id: &str) -> Failure {
    Failure::exit(EXIT_NEEDS_INPUT, "needs_input", format!("session {id} is waiting for an answer"))
        .hint(WAIT_HINT_ANSWER.replace("{id}", id))
}

/// A machine's error to FanOut.
pub(crate) fn fan_err(e: connectrpc::ConnectError) -> aide_peer::Error {
    aide_peer::Error::other(e.to_string())
}

/// The relay connection, and the machine a session belongs to
/// (sessionMachine): the connection is closed when this fails.
pub(crate) async fn session_machine(a: &mut App, id: &str) -> Result<(Client, MachineRef, Machine)> {
    let (c, machines) = a.connect(|seen| resolve_machine(seen, "", id).map(|m| vec![m]).unwrap_or_default()).await?;
    let r = async {
        let r = resolve_machine(&machines, "", id)?;
        let n = a.on_machine(&c, &r).await?;
        Ok((r, n))
    }
    .await;
    match r {
        Ok((r, n)) => Ok((c, r, n)),
        Err(e) => {
            c.close();
            Err(e)
        }
    }
}

pub(crate) fn read_only(id: &str) -> Failure {
    Failure::exit(
        EXIT_USAGE,
        "invalid_state",
        format!("{id} is a DeepSeek Harness session Aide did not start: agents read it, and send it messages only once the owner took it over; it can't be interrupted, archived or taken over from here"),
    )
    .hint(format!(
        "read it with `aide session get {id}` and `aide session events {id}`; taken over, `aide message send --to {id}`; for work of your own, `aide session start`"
    ))
}

/// withMachine: not on a DSH session, which agents only read.
async fn with_machine(a: &mut App, id: &str) -> Result<(Client, MachineRef, Machine)> {
    if is_native(id) {
        return Err(read_only(id));
    }
    session_machine(a, id).await
}

/// Closes c once r is known.
pub(crate) fn closing<T>(c: &Client, r: Result<T>) -> Result<T> {
    c.close();
    r
}

/// showSession prints a session: in JSON the document, in text a summary
/// (and with full, its question or result).
fn show_session(a: &mut App, s: &Session, machine: &str, full: bool) -> Result<()> {
    a.home.keep_seen(&s.machine_id, SystemTime::now(), std::slice::from_ref(s));
    if a.text() {
        a.print(text::session(s, machine, full));
        return Ok(());
    }
    a.report(None, vec![("session".into(), session_view(s, machine))])
}

/// started reports a message accepted without waiting: the session, and on
/// stderr how to see what becomes of it.
fn started(a: &mut App, s: &Session, machine: &str) -> Result<()> {
    a.note(format!(
        "→ it runs on; check it with `aide session get {}` (status, then the full result once idle)",
        s.session_id
    ));
    show_session(a, s, machine, false)
}

/// readPrompt reads the message text from --<flag> or --<flag>-file; it may
/// be empty only with files. Stdin is read only when asked for (-): an
/// agent's stdin is often a pipe nobody writes to or closes, and reading it
/// unasked would hang.
pub(crate) async fn read_prompt(flag: &str, text: String, file: &str, files: usize) -> Result<String> {
    if !text.is_empty() {
        return Ok(text);
    }
    if !file.is_empty() {
        let b = if file == "-" {
            term::stdin().await.map_err(|e| Failure::plain(path_error("read", "/dev/stdin", &e)))?
        } else {
            read_file(file).map_err(Failure::plain)?
        };
        // A proto string holds only UTF-8: Go's Marshal refuses other bytes.
        return String::from_utf8(b).map_err(|_| Failure::plain("the text is not UTF-8"));
    }
    if files > 0 {
        return Ok(text);
    }
    Err(Failure::fail(
        EXIT_USAGE,
        format!("give the {flag} with --{flag}, or --{flag}-file (- reads stdin), or attach --file"),
    ))
}

const MAX_FILES: usize = 20;
const MAX_FILE_BYTES: u64 = 32 << 20;

/// An *os.PathError's text: "stat <path>: no such file or directory".
pub(crate) fn path_error(op: &str, path: &str, e: &std::io::Error) -> String {
    let why = match e.raw_os_error() {
        Some(2) => "no such file or directory".to_string(),
        Some(13) => "permission denied".to_string(),
        Some(20) => "not a directory".to_string(),
        Some(21) => "is a directory".to_string(),
        _ => {
            let s = e.to_string();
            let s = s.split(" (os error").next().unwrap_or(&s).to_string();
            let mut c = s.chars();
            match c.next() {
                Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
                None => s,
            }
        }
    };
    format!("{op} {path}: {why}")
}

/// os.ReadFile, with its error's text.
pub(crate) fn read_file(p: &str) -> Result<Vec<u8>, String> {
    std::fs::read(p).map_err(|e| path_error(if e.raw_os_error() == Some(21) { "read" } else { "open" }, p, &e))
}

/// readFiles reads --file arguments as attachments.
pub(crate) fn read_files(paths: &[String]) -> Result<Vec<Attachment>> {
    if paths.len() > MAX_FILES {
        return Err(Failure::fail(EXIT_USAGE, format!("{} files; at most {MAX_FILES} per message", paths.len())));
    }
    let mut out = Vec::new();
    let mut total = 0u64;
    for p in paths {
        let fi = std::fs::metadata(p).map_err(|e| Failure::fail(EXIT_USAGE, path_error("stat", p, &e)))?;
        if fi.is_dir() {
            return Err(Failure::fail(EXIT_USAGE, format!("{p} is a directory; attach files (or an archive)")));
        }
        total += fi.len();
        if total > MAX_FILE_BYTES {
            return Err(Failure::fail(
                EXIT_USAGE,
                format!("files are larger than {} MiB in total", MAX_FILE_BYTES >> 20),
            ));
        }
        let data = read_file(p).map_err(|e| Failure::fail(EXIT_USAGE, e))?;
        let name =
            std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.clone());
        out.push(Attachment { name, data, ..Default::default() });
    }
    Ok(out)
}

/// A ULID's text, lowercase (ulid.ULID.String).
pub(crate) fn ulid_text(b: &[u8; 16]) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let v = u128::from_be_bytes(*b);
    (0..26).map(|i| ALPHABET[((v >> (5 * (25 - i))) & 31) as usize] as char).collect()
}

/// A new ULID, lowercase, from the system's randomness.
pub(crate) fn new_ulid() -> String {
    use rand_core::RngCore;
    let ms = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    let mut b = [0u8; 16];
    b[..6].copy_from_slice(&ms.to_be_bytes()[2..]);
    rand_core::OsRng.fill_bytes(&mut b[6..]);
    ulid_text(&b)
}

/// newIdempotencyKey.
pub(crate) fn new_idempotency_key() -> String {
    new_ulid()
}

async fn get_session(c: &Client, r: &MachineRef, id: &str) -> Result<Session> {
    let n = c.machine(&r.id, Duration::from_secs(30)).await?;
    let req = GetSessionRequest { session_id: id.into(), ..Default::default() };
    Ok(n.session().get_session(req).await?.into_owned())
}

/// outcome ends a wait with the session as session get shows it (its
/// question, or the agent's full result) and, when the wait fails, the
/// error: in JSON one document, in text the session on stdout and the error
/// on stderr.
fn outcome(a: &mut App, machine: &str, s: Option<&Session>, err: Option<Failure>) -> Result<()> {
    if a.text() {
        if let Some(s) = s {
            a.print(text::session(s, machine, true));
        }
        return err.map_or(Ok(()), Err);
    }
    match s {
        None => a.report(err, vec![]),
        Some(s) => a.report(err, vec![("session".into(), session_view(s, machine))]),
    }
}

/// turnError: the error a finished wait exits with, if any.
fn turn_error(s: &Session, result: Option<&TurnCompleted>, fin: i32) -> Option<Failure> {
    use SessionStatus::*;
    let id = &s.session_id;
    let last_failure = || s.progress.as_option().and_then(|p| p.last_failure.as_option()).cloned();
    let f: Option<PbFailure> = if result.is_some_and(|r| r.is_error) {
        result.and_then(|r| r.failure.as_option().cloned())
    } else if fin == SESSION_STATUS_CRASHED as i32 {
        Some(last_failure().unwrap_or_else(|| PbFailure {
            kind: EnumValue::from(FailureKind::FAILURE_KIND_AGENT_CRASHED),
            retryable: true,
            message: "the turn did not finish".into(),
            hint: "send the message again to resume the session".into(),
            ..Default::default()
        }))
    } else if fin == SESSION_STATUS_IDLE as i32 && result.is_none() {
        last_failure()
    } else if fin == SESSION_STATUS_ARCHIVED as i32 {
        return Some(
            Failure::exit(EXIT_FAILED, "archived", format!("session {id} was archived"))
                .hint(format!("`aide session unarchive {id}` to go on with it")),
        );
    } else {
        None
    };
    let f = f?;
    let code = if f.retryable { EXIT_RETRYABLE } else { EXIT_FAILED };
    let kind_name = failure_name(&f.kind);
    let kind = first_non_empty(&[&kind_name, "unknown"]).to_string();
    let result_text = result.map(|r| r.result.as_str()).unwrap_or("");
    let msg = first_non_empty(&[&f.message, &s.error, result_text, "turn failed"]);
    let mut e = Failure::exit(code, &kind, format!("session {id}: {kind}: {msg}")).hint(&f.hint);
    if f.retryable {
        e = e.retryable();
    }
    Some(e)
}

fn ends_wait(st: &EnumValue<SessionStatus>) -> Option<i32> {
    use SessionStatus::*;
    [SESSION_STATUS_IDLE, SESSION_STATUS_ARCHIVED, SESSION_STATUS_CRASHED, SESSION_STATUS_WAITING_INPUT]
        .into_iter()
        .find(|w| is(st, *w))
        .map(|w| w as i32)
}

/// waitTurn follows events after after_seq until the session is idle or
/// ended, then prints the outcome. It reconnects on transient failures.
pub(crate) async fn wait_turn(
    a: &mut App,
    c: &Client,
    r: &MachineRef,
    id: &str,
    after_seq: u64,
    d: Deadline,
) -> Result<()> {
    let stop = a.stop.clone();
    let _held = stop.hold();
    let mut last = after_seq;
    let mut result: Option<TurnCompleted> = None;
    let mut fin: Option<i32> = None;
    let mut attempt = 0;
    loop {
        let mut err = String::from("<nil>");
        let mut n: Option<Machine> = None;
        match until(d, &stop, async { Ok(c.machine(&r.id, Duration::from_secs(30)).await?) }).await {
            Err(e) => err = e.to_string(),
            Ok(m) => {
                n = Some(m.clone());
                let req =
                    StreamEventsRequest { session_id: id.into(), after_seq: last, follow: true, ..Default::default() };
                match until(d, &stop, async { Ok(m.session().stream_events(req).await?) }).await {
                    Err(e) => err = e.to_string(),
                    Ok(mut stream) => loop {
                        match until(d, &stop, async { Ok(stream.message::<SessionEvent>().await?) }).await {
                            Ok(Some(msg)) => {
                                let e = msg.to_owned_message();
                                last = e.seq;
                                match &e.kind {
                                    Some(Kind::TurnCompleted(tc)) => result = Some((**tc).clone()),
                                    Some(Kind::Status(st)) => {
                                        if let Some(f) = ends_wait(&st.status) {
                                            fin = Some(f);
                                        }
                                    }
                                    _ => {}
                                }
                                if fin.is_some() {
                                    break;
                                }
                            }
                            Ok(None) => break,
                            Err(e) => {
                                err = e.to_string();
                                break;
                            }
                        }
                    },
                }
            }
        }
        if fin.is_some() {
            break;
        }
        if expired(d) || stop.token.is_cancelled() {
            // The caller may not know the session yet (start --wait).
            let mut s = None;
            if !a.text() {
                let fetch = Some(Instant::now() + Duration::from_secs(10));
                s = within(fetch, get_session(c, r, id)).await.ok();
                if s.is_none() {
                    // The cancelled stream can take the machine's connection
                    // with it: read it on a fresh one.
                    if let Some(n) = &n {
                        c.forget_machine(n);
                    }
                    s = within(fetch, get_session(c, r, id)).await.ok();
                }
            }
            let e = Failure::exit(
                EXIT_TIMEOUT,
                "wait_timeout",
                format!("stopped waiting for session {id}; its turn goes on"),
            )
            .hint(format!("check it with `aide session get {id}`"));
            return outcome(a, &r.name, s.as_ref(), Some(e));
        }
        if let Some(n) = &n {
            c.forget_machine(n);
        }
        if attempt > 30 {
            let e = Failure::exit(EXIT_UNAVAILABLE, "unreachable", format!("lost connection to {}: {err}", r.name))
                .hint(format!("check it later with `aide session get {id}`"));
            return outcome(a, &r.name, None, Some(e));
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
            _ = stop.token.cancelled() => {}
        }
        attempt += 1;
    }
    let fin = fin.unwrap_or_default();
    let s = match until(d, &stop, get_session(c, r, id)).await {
        Ok(s) => s,
        Err(e) => return outcome(a, &r.name, None, Some(e)),
    };
    if fin == SessionStatus::SESSION_STATUS_WAITING_INPUT as i32 {
        return outcome(a, &r.name, Some(&s), Some(needs_input(id)));
    }
    let e = turn_error(&s, result.as_ref(), fin);
    outcome(a, &r.name, Some(&s), e)
}

/// repoMachine: the machine named, else the only one online.
fn repo_machine(machines: &[MachineRef], flag: &str) -> Result<MachineRef> {
    if !flag.is_empty() {
        return resolve_machine(machines, flag, "");
    }
    let online: Vec<&MachineRef> = machines.iter().filter(|m| m.online).collect();
    if online.len() == 1 {
        return Ok(online[0].clone());
    }
    if machines.len() == 1 {
        return Ok(machines[0].clone());
    }
    if machines.is_empty() {
        return Err(Failure::exit(EXIT_USAGE, "not_found", "no machine to clone the repository on")
            .hint("see `aide project list`"));
    }
    let names: Vec<&str> = machines.iter().map(|m| m.name.as_str()).collect();
    Err(Failure::fail(
        EXIT_USAGE,
        format!("several machines can clone the repository: pass --machine with one of {}", names.join(", ")),
    ))
}

/// warmProject: the machine an address names, or every machine.
fn warm_project(address: &str) -> impl Fn(&[MachineRef]) -> Vec<MachineRef> + '_ {
    move |seen| match address.split_once('/') {
        Some((name, _)) => vec![find_machine(seen, name).cloned().unwrap_or_default()],
        None => seen.to_vec(),
    }
}

/// resolveProject: the machine and project an address names.
async fn resolve_project(a: &App, c: &Client, machines: &[MachineRef], address: &str) -> Result<(MachineRef, String)> {
    if let Some((name, project)) = address.split_once('/') {
        let m = find_machine(machines, name).ok_or_else(|| {
            Failure::exit(EXIT_USAGE, "not_found", format!("no machine {}", go_quote(name)))
                .hint("see `aide project list`")
        })?;
        return Ok((m.clone(), project.into()));
    }
    let (places, errs) = list_places(a, c, machines).await;
    let matches: Vec<_> = places.iter().filter(|p| p.project_id == address).collect();
    match matches.len() {
        1 => {
            let m = find_machine(machines, &matches[0].machine_id).cloned().unwrap_or_default();
            Ok((m, address.into()))
        }
        0 => {
            let offline = offline_of(machines, &errs);
            if !offline.is_empty() {
                let names: Vec<&str> = offline.iter().map(|m| m.machine.as_str()).collect();
                return Err(Failure::exit(
                    EXIT_UNAVAILABLE,
                    "unreachable",
                    format!(
                        "no project {} on the machines online now; offline: {}",
                        go_quote(address),
                        names.join(", ")
                    ),
                )
                .retryable()
                .hint(
                    "it may be on a machine that is offline: try again once it is back, or ask the owner to check it",
                ));
            }
            Err(Failure::exit(EXIT_USAGE, "not_found", format!("no project {}", go_quote(address)))
                .hint("see `aide project list`"))
        }
        _ => {
            let addrs: Vec<&str> = matches.iter().map(|p| p.project.as_str()).collect();
            Err(Failure::fail(
                EXIT_USAGE,
                format!(
                    "several machines have a project {}: pass one of {} as --project",
                    go_quote(address),
                    addrs.join(", ")
                ),
            ))
        }
    }
}

pub(crate) async fn start(a: &mut App, p: &Parsed) -> Result<()> {
    let (project, repo, branch, machine, base) =
        (p.str("project"), p.str("repo"), p.str("branch"), p.str("machine"), p.str("base"));
    if project.is_empty() && repo.is_empty() {
        return Err(Failure::fail(
            EXIT_USAGE,
            "give --project to work in a project, or --repo to work in a GitHub repository",
        ));
    }
    if !project.is_empty() && !repo.is_empty() {
        return Err(Failure::fail(EXIT_USAGE, "give --project or --repo, not both"));
    }
    if repo.is_empty() && (!branch.is_empty() || !machine.is_empty()) {
        return Err(Failure::fail(
            EXIT_USAGE,
            "--branch and --machine go with --repo (in a project, --base names the branch)",
        ));
    }
    if !repo.is_empty() && !base.is_empty() {
        return Err(Failure::fail(EXIT_USAGE, "with --repo, name the branch with --branch"));
    }
    let files = p.array("file");
    let text = read_prompt("prompt", p.str("prompt"), &p.str("prompt-file"), files.len()).await?;
    let atts = read_files(&files)?;
    let qt = p.changed("question-timeout").then_some((p.nanos("question-timeout") / SECOND) as u32);
    let mut idem = p.str("idempotency-key");
    if idem.is_empty() {
        idem = new_idempotency_key();
    }
    let d = deadline_of(p.nanos("timeout"));
    let wait = p.bool("wait");
    let r = within(d, async {
        let (c, machines) = if repo.is_empty() {
            a.connect(warm_project(&project)).await?
        } else {
            a.connect(warm_targets(&machine)).await?
        };
        let found = if repo.is_empty() {
            resolve_project(a, &c, &machines, &project).await
        } else {
            repo_machine(&machines, &machine).map(|m| (m, String::new()))
        };
        let (r, project_id) = match found {
            Ok(f) => f,
            Err(e) => return closing(&c, Err(e)),
        };
        let n = match a.on_machine(&c, &r).await {
            Ok(n) => n,
            Err(e) => return closing(&c, Err(e)),
        };
        let req = StartSessionRequest {
            idempotency_key: idem.clone(),
            project_id: project_id.clone(),
            agent: p.str("agent"),
            prompt: text.clone(),
            base_ref: format!("{base}{branch}"),
            model: p.str("model"),
            effort: p.str("effort"),
            mode: p.str("mode"),
            question_timeout_seconds: qt,
            title: p.str("title"),
            conversation: a.as_.clone(),
            repo: repo.clone(),
            expected_outputs: p.array("expect"),
            expect_pull_request: p.bool("expect-pr"),
            attachments: atts.clone(),
            ..Default::default()
        };
        match n.session().start_session(req).await {
            Ok(res) => Ok((c, r, project_id, res.into_owned().session.as_option().cloned().unwrap_or_default())),
            Err(e) if e.code == ErrorCode::NotFound && repo.is_empty() => {
                closing(&c, Err(Failure::from(e).wrap(EXIT_USAGE, "not_found").hint("see `aide project list`")))
            }
            Err(e) => closing(&c, Err(e.into())),
        }
    })
    .await;
    let (c, r, project_id, s) = r?;
    // The id first, on stderr, whatever comes next: a caller killed while it
    // waits still knows its session.
    a.note(if s.repo.is_empty() {
        format!("session {} in {}/{project_id}", s.session_id, r.name)
    } else {
        format!("session {} in {}/{} (GitHub {}, branch {})", s.session_id, r.name, s.project_id, s.repo, s.repo_branch)
    });
    let out = if wait { wait_turn(a, &c, &r, &s.session_id, 0, d).await } else { started(a, &s, &r.name) };
    closing(&c, out)
}

pub(crate) async fn get(a: &mut App, p: &Parsed) -> Result<()> {
    let id = p.args[0].clone();
    if is_native(&id) {
        return get_native(a, &id).await;
    }
    let got = async {
        let (c, r, n) = with_machine(a, &id).await?;
        let res = n.session().get_session(GetSessionRequest { session_id: id.clone(), ..Default::default() }).await;
        closing(&c, res.map(|s| (s.into_owned(), r.name)).map_err(Failure::from))
    }
    .await;
    match got {
        Ok((s, machine)) => show_session(a, &s, &machine, true),
        Err(e) => last_known(a, &id, e),
    }
}

/// lastKnown is session get's answer when the session's machine cannot be
/// read (err, exit code 4): the error, with the session as this client last
/// read it, marked lost or being checked (docs/session-states.md §6).
fn last_known(a: &mut App, id: &str, err: Failure) -> Result<()> {
    let Some(e) = err.exit.as_ref().filter(|e| e.kind == "unreachable") else { return Err(err) };
    let Some((s, read_at)) = a.home.seen_session(id) else { return Err(err) };
    let v = held_view(&s, &e.machine, e.heard, read_at);
    if !a.text() {
        return a.report(Some(err), vec![("session".into(), v)]);
    }
    a.say(format!(
        "session {} · {} · {} · {} · last read {} ago",
        s.session_id,
        js(&v, "state_text"),
        js(&v, "project"),
        s.agent,
        gotime::approx(gotime::since(read_at.unwrap_or(SystemTime::UNIX_EPOCH)))
    ));
    Err(err)
}

pub(crate) async fn wait(a: &mut App, p: &Parsed) -> Result<()> {
    use SessionStatus::*;
    let id = p.args[0].clone();
    let (c, r, n) = with_machine(a, &id).await?;
    let s = match n.session().get_session(GetSessionRequest { session_id: id.clone(), ..Default::default() }).await {
        Ok(s) => s.into_owned(),
        Err(e) => return closing(&c, Err(e.into())),
    };
    a.home.keep_seen(&s.machine_id, SystemTime::now(), std::slice::from_ref(&s));
    let out = if is(&s.status, SESSION_STATUS_WAITING_INPUT) {
        outcome(a, &r.name, Some(&s), Some(needs_input(&id)))
    } else if [SESSION_STATUS_IDLE, SESSION_STATUS_CRASHED, SESSION_STATUS_ARCHIVED]
        .into_iter()
        .any(|w| is(&s.status, w))
    {
        let e = turn_error(&s, None, s.status.to_i32());
        outcome(a, &r.name, Some(&s), e)
    } else {
        a.note(format!("session {id} is {}; waiting for its turn to finish", status_name(&s.status)));
        let after = s.progress.as_option().map(|p| p.last_event_seq).unwrap_or(0);
        wait_turn(a, &c, &r, &id, after, deadline_of(p.nanos("timeout"))).await
    };
    closing(&c, out)
}

pub(crate) async fn list(a: &mut App, p: &Parsed) -> Result<()> {
    let machine_flag = p.str("machine");
    let native = p.bool("native");
    let mut status_flag = p.str("status");
    if p.bool("archived") {
        status_flag = "archived".into();
    }
    let mut status = 0i32;
    if !status_flag.is_empty() {
        let name = format!("SESSION_STATUS_{}", status_flag.to_uppercase());
        match SessionStatus::from_proto_name(&name) {
            Some(s) => status = s as i32,
            None => return Err(Failure::fail(EXIT_USAGE, format!("unknown status {}", go_quote(&status_flag)))),
        }
    }
    let since_d = p.nanos("since");
    let since = (since_d > 0).then(|| SystemTime::now() - Duration::from_nanos(since_d as u64));

    let (c, machines) = a.connect(warm_targets(&machine_flag)).await?;
    let machines = match target_machines(machines, &machine_flag) {
        Ok(m) => m,
        Err(e) => return closing(&c, Err(e)),
    };
    let names: Arc<Mutex<HashMap<String, String>>> =
        Arc::new(Mutex::new(machines.iter().map(|m| (m.id.clone(), m.name.clone())).collect()));
    type Got = (HashMap<String, Vec<Session>>, HashMap<String, Vec<DSHSession>>);
    let got: Arc<Mutex<Got>> = Arc::default();
    let (g2, n2) = (got.clone(), names.clone());
    let since_ts = since.map(crate::gotime::timestamp_of);
    let errs = c
        .fan_out(&ids(&machines), move |n| {
            let (got, names, since_ts) = (g2.clone(), n2.clone(), since_ts.clone());
            async move {
                let req = ListSessionsRequest {
                    status: EnumValue::from(status),
                    since: since_ts.map(MessageField::some).unwrap_or_default(),
                    ..Default::default()
                };
                let r = n.session().list_sessions(req).await.map_err(fan_err)?.into_owned();
                got.lock().unwrap().0.insert(n.machine_id.clone(), r.sessions);
                names.lock().unwrap().insert(n.machine_id.clone(), n.name.clone()); // as the machine itself says
                if !native {
                    return Ok(());
                }
                match n.info().list_dsh_sessions(ListDSHSessionsRequest::default()).await {
                    Err(e) if e.code == ErrorCode::Unimplemented => Ok(()), // a machine from before agents read them
                    Err(e) => Err(fan_err(e)),
                    Ok(d) => {
                        got.lock().unwrap().1.insert(n.machine_id.clone(), d.into_owned().sessions);
                        Ok(())
                    }
                }
            }
        })
        .await;
    c.close();
    let (got, names) = (std::mem::take(&mut *got.lock().unwrap()), std::mem::take(&mut *names.lock().unwrap()));
    let name_of = |id: &str| names.get(id).cloned().unwrap_or_default();
    let mut sessions = Vec::new();
    for m in &machines {
        for s in got.0.get(&m.id).into_iter().flatten() {
            if status == 0 && is(&s.status, SessionStatus::SESSION_STATUS_ARCHIVED) {
                continue;
            }
            sessions.push((s, session_view(s, &name_of(&s.machine_id))));
        }
    }
    let status_text = if status != 0 { status_name(&EnumValue::from(status)) } else { String::new() };
    let mut native_list = Vec::new();
    for m in &machines {
        for s in got.1.get(&m.id).into_iter().flatten() {
            if native_shown(s, &status_text, since) {
                native_list.push(native_view(s, &m.id, &name_of(&m.id)));
            }
        }
    }
    let errs: HashMap<String, String> = errs.into_iter().map(|(k, v)| (k, v.to_string())).collect();
    let offline = offline_of(&machines, &errs);
    let now = SystemTime::now();
    for (id, ss) in &got.0 {
        a.home.keep_seen(id, now, ss);
    }
    let lost = lost_sessions(a, &offline, status, since);
    if !a.text() {
        let mut data = vec![("sessions".to_string(), Json::Arr(sessions.into_iter().map(|(_, v)| v).collect()))];
        if native {
            data.push(("native_sessions".into(), Json::Arr(native_list)));
        }
        data.push(("lost_sessions".into(), Json::Arr(lost.into_iter().map(|(_, v)| v).collect())));
        data.push(("offline".into(), offline_json(&offline)));
        return a.report(None, data);
    }
    if sessions.is_empty() {
        a.say("no sessions");
    } else {
        let mut t = String::from("SESSION\tTITLE\tSTATE\tPROJECT\tAGENT\tTURNS\tNOW / LAST\n");
        for (s, v) in &sessions {
            let now = first_non_empty(&[js(v, "current_tool"), js(v, "last_message"), &s.result]);
            t += &format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                s.session_id,
                one_line(&s.title, 40),
                js(v, "state_text"),
                js(v, "project"),
                s.agent,
                s.progress.as_option().map_or(0, |p| p.turn_count),
                one_line(now, 60)
            );
        }
        a.table(&t);
    }
    if !lost.is_empty() {
        a.say("\nLOST: last known, as this client last read them; their machines cannot be read now");
        let mut t = String::from("SESSION\tTITLE\tSTATE\tPROJECT\tAGENT\tLAST EVENT\n");
        for (s, v) in &lost {
            let last = match v.get("last_event_age_seconds") {
                Some(Json::Int(secs)) => format!("{} ago", sessionstate::ago(Duration::from_secs(*secs as u64))),
                _ => "-".into(),
            };
            t += &format!(
                "{}\t{}\t{}\t{}\t{}\t{last}\n",
                s.session_id,
                one_line(&s.title, 40),
                js(v, "state_text"),
                js(v, "project"),
                s.agent
            );
        }
        a.table(&t);
    }
    if native {
        a.say("");
        list_native(a, &native_list);
    }
    for m in &offline {
        a.say(format!("offline: {} ({}); its sessions are not listed", m.machine, m.text()));
    }
    Ok(())
}

/// lostSessions is what this client last read of the sessions of the
/// machines that cannot be read now (as session list filters them), marked
/// lost or being checked, newest first.
fn lost_sessions(a: &App, offline: &[OfflineMachine], status: i32, since: Option<SystemTime>) -> Vec<(Session, Json)> {
    let mut out = Vec::new();
    for m in offline {
        let (sessions, read_at) = a.home.seen_sessions(&m.machine_id);
        for s in sessions {
            let archived = is(&s.status, SessionStatus::SESSION_STATUS_ARCHIVED);
            if (status == 0 && archived)
                || (status != 0 && s.status.to_i32() != status)
                || since.is_some_and(|t| gotime::of_ts(&s.updated_at) < t)
            {
                continue;
            }
            let v = held_view(&s, &m.machine, m.last_seen, read_at);
            out.push((s, v));
        }
    }
    out
}

/// writeNative prints the DSH sessions as session list does.
fn list_native(a: &App, list: &[Json]) {
    if list.is_empty() {
        a.say("no DSH native sessions");
        return;
    }
    let mut t = String::from("DSH NATIVE SESSION (READ-ONLY)\tTITLE\tSTATE\tLAST ACTIVITY\tMACHINE\tFOLDER\n");
    for v in list {
        t += &format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            js(v, "session_id"),
            one_line(js(v, "title"), 40),
            js(v, "state"),
            ago_of(v, "last_activity_at"),
            js(v, "machine"),
            js(v, "cwd")
        );
    }
    a.table(&t);
}

fn show_events(
    a: &mut App,
    events: &[SessionEvent],
    more_before: bool,
    more_after: bool,
    after: u64,
    before: u64,
) -> Result<()> {
    let (mut first, mut last) = (before, after); // an empty page keeps the cursor
    if let (Some(f), Some(l)) = (events.first(), events.last()) {
        (first, last) = (f.seq, l.seq);
    }
    if a.text() {
        for e in events {
            a.print(text::event(e));
        }
        let mut note = format!("events {first}–{last}");
        if events.is_empty() {
            note = "no events here".into();
        }
        if more_before {
            note += &format!("; earlier: --before {first}");
        }
        if more_after {
            note += &format!("; later: --after {last}");
        }
        a.note(note);
        return Ok(());
    }
    let evs = events.iter().map(event_view).collect();
    a.report(
        None,
        vec![
            ("events".into(), Json::Arr(evs)),
            (
                "page".into(),
                obj! {"first_seq" => first, "last_seq" => last, "has_more_before" => more_before, "has_more_after" => more_after},
            ),
        ],
    )
}

pub(crate) fn native_err(r: &MachineRef, e: connectrpc::ConnectError) -> Failure {
    if e.code == ErrorCode::Unimplemented {
        return Failure::exit(
            EXIT_USAGE,
            "invalid_state",
            format!("Aide on {} is too old to show agents its DSH sessions", r.name),
        )
        .hint("the owner updates it");
    }
    e.into()
}

async fn read_native(
    n: &Machine,
    r: &MachineRef,
    id: &str,
    mut req: ReadDSHSessionRequest,
) -> Result<ReadDSHSessionResponse> {
    req.session_id = dsh_id(id);
    match n.info().read_dsh_session(req).await {
        Ok(res) => Ok(res.into_owned()),
        Err(e) if e.code == ErrorCode::NotFound => Err(Failure::exit(
            EXIT_USAGE,
            "not_found",
            format!("no DSH session {id} this agent may read on {}", r.name),
        )
        .hint("see `aide session list --native`")),
        Err(e) => Err(native_err(r, e)),
    }
}

async fn get_native(a: &mut App, id: &str) -> Result<()> {
    let (c, r, n) = session_machine(a, id).await?;
    let req = ReadDSHSessionRequest { limit: 1, ..Default::default() };
    let res = match read_native(&n, &r, id, req).await {
        Ok(res) => res,
        Err(e) => return closing(&c, Err(e)),
    };
    let s = res.session.as_option().cloned().unwrap_or_default();
    let v = native_view(&s, &r.id, &r.name);
    let mut opts = Json::Null;
    if s.takeover {
        let req = DSHSessionOptionsRequest { session_id: dsh_id(id), ..Default::default() };
        if let Ok(o) = n.info().dsh_session_options(req).await {
            let o = o.into_owned();
            let models = o
                .models
                .iter()
                .map(|m| {
                    obj! {"model" => format!("{}/{}", m.provider, m.model), "name" => &m.model_name, "efforts" => &m.efforts[..]}
                })
                .collect();
            let permissions: Vec<String> = o.permissions.iter().map(|p| p.id.clone()).collect();
            let current = match o.current_model.as_option() {
                Some(m) if !m.model.is_empty() => {
                    let mut s = format!("{}/{}", m.provider, m.model);
                    if !m.effort.is_empty() {
                        s = format!("{s}/{}", m.effort);
                    }
                    s
                }
                _ => String::new(),
            };
            opts = obj! {
                "models" => Json::Arr(models), "permissions" => permissions,
                "current_model" => current, "current_permission" => &o.current_permission,
            };
        }
    }
    c.close();
    if a.text() {
        write_native(a, &v, &opts);
        return Ok(());
    }
    a.report(None, vec![("native_session".into(), v), ("options".into(), opts)])
}

/// getNative's text.
fn write_native(a: &App, v: &Json, opts: &Json) {
    let id = js(v, "session_id");
    let mode = match v.get("takeover") {
        Some(Json::Bool(true)) => format!("taken over: `aide message send --to {id}`"),
        _ => "read-only".into(),
    };
    a.say(format!(
        "session {id} · DSH native, {mode} · {} · {} · {}",
        js(v, "state"),
        js(v, "machine"),
        first_non_empty(&[js(v, "cwd"), "no folder"])
    ));
    if !matches!(opts, Json::Null) {
        a.say(format!(
            "model: {} · permission: {}",
            first_non_empty(&[js(opts, "current_model"), "?"]),
            first_non_empty(&[js(opts, "current_permission"), "?"])
        ));
        for m in opts.get("models").map(Json::items).unwrap_or_default() {
            let efforts = m.strs("efforts");
            let efforts =
                if efforts.is_empty() { String::new() } else { format!(" (efforts: {})", efforts.join(", ")) };
            a.say(format!("  --model {}{efforts}", js(m, "model")));
        }
        let permissions = opts.strs("permissions");
        if !permissions.is_empty() {
            a.say(format!("  --permission {}", permissions.join(" | ")));
        }
    }
    if !js(v, "title").is_empty() {
        a.say(format!("title: {}", js(v, "title")));
    }
    a.say(format!("last activity: {}", ago_of(v, "last_activity_at")));
    if !js(v, "error").is_empty() {
        a.say(format!("error: {}", js(v, "error")));
    }
    a.note(format!("→ its conversation: `aide session events {id}`"));
}

pub(crate) async fn events(a: &mut App, p: &Parsed) -> Result<()> {
    let (after, before, limit) = (p.uint("after"), p.uint("before"), p.uint("limit") as u32);
    if after > 0 && before > 0 {
        return Err(Failure::fail(EXIT_USAGE, "give --after or --before, not both"));
    }
    let id = p.args[0].clone();
    if is_native(&id) {
        let (c, r, n) = session_machine(a, &id).await?;
        let req = ReadDSHSessionRequest { after_seq: after, before_seq: before, limit, ..Default::default() };
        let out = match read_native(&n, &r, &id, req).await {
            Ok(res) => show_events(a, &res.events, res.has_more_before, res.has_more_after, after, before),
            Err(e) => Err(e),
        };
        return closing(&c, out);
    }
    let (c, _, n) = with_machine(a, &id).await?;
    let req = ListEventsRequest { session_id: id, after_seq: after, before_seq: before, limit, ..Default::default() };
    let out = match n.session().list_events(req).await {
        Ok(res) => {
            let res = res.into_owned();
            show_events(a, &res.events, res.has_more_before, res.has_more_after, after, before)
        }
        Err(e) => Err(e.into()),
    };
    closing(&c, out)
}

/// strings.EqualFold, near enough: the same letters, either case.
fn equal_fold(a: &str, b: &str) -> bool {
    a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

/// provider.SplitAnswer: the labels an answer picks, longest first, and the
/// rest of it.
fn split_answer(answer: &str, labels: &[String]) -> (Vec<String>, String) {
    let mut by_length = labels.to_vec();
    by_length.sort_by_key(|l| std::cmp::Reverse(l.len()));
    let mut selected: Vec<String> = Vec::new();
    let mut rest = answer.to_string();
    while !rest.is_empty() {
        let Some(l) = by_length
            .iter()
            .find(|l| !l.is_empty() && !selected.contains(l) && (rest == **l || rest.starts_with(&format!("{l}, "))))
        else {
            break;
        };
        selected.push(l.clone());
        let r = rest.strip_prefix(l.as_str()).unwrap_or(&rest);
        rest = r.strip_prefix(", ").unwrap_or(r).to_string();
    }
    (selected, rest)
}

fn pick(it: &QuestionItem, v: &str) -> Option<String> {
    let v = v.trim();
    if let Ok(n) = v.parse::<i64>()
        && n >= 1
        && n as usize <= it.options.len()
    {
        return Some(it.options[n as usize - 1].label.clone());
    }
    it.options.iter().find(|o| equal_fold(&o.label, v)).map(|o| o.label.clone())
}

fn labels(it: &QuestionItem) -> String {
    it.options.iter().enumerate().map(|(i, o)| format!("{}. {}", i + 1, o.label)).collect::<Vec<_>>().join(", ")
}

fn build_answers(q: &Question, choose: &[String], text: &str, items: &[String]) -> Result<Vec<Answer>> {
    if !items.is_empty() {
        if !choose.is_empty() || !text.is_empty() {
            return Err(Failure::fail(EXIT_USAGE, "use either --item or --choose/--text"));
        }
        let mut out = Vec::new();
        for kv in items {
            let Some((k, v)) = kv.split_once('=') else {
                return Err(Failure::fail(
                    EXIT_USAGE,
                    format!("--item takes <header or id>=<value>, got {}", go_quote(kv)),
                ));
            };
            let Some(it) = q.items.iter().rfind(|x| x.id == k || equal_fold(&x.header, k)) else {
                return Err(Failure::fail(EXIT_USAGE, format!("the question has no item {}", go_quote(k))));
            };
            let mut a = Answer { item_id: it.id.clone(), ..Default::default() };
            if let Some(l) = pick(it, v) {
                a.selected = vec![l];
            } else if it.multi_select {
                let options: Vec<String> = it.options.iter().map(|o| o.label.clone()).collect();
                (a.selected, a.text) = split_answer(v.trim(), &options);
            } else {
                a.text = v.to_string();
            }
            out.push(a);
        }
        return Ok(out);
    }
    if q.items.len() != 1 {
        return Err(Failure::fail(
            EXIT_USAGE,
            format!("the question has {} items: answer each with --item <header or id>=<value>", q.items.len()),
        ));
    }
    if choose.is_empty() && text.trim().is_empty() {
        return Err(Failure::fail(EXIT_USAGE, "give an answer with --choose or --text (or --decline)"));
    }
    let it = &q.items[0];
    let mut a = Answer { item_id: it.id.clone(), text: text.to_string(), ..Default::default() };
    for c in choose {
        match pick(it, c) {
            Some(l) => a.selected.push(l),
            None => {
                return Err(Failure::fail(EXIT_USAGE, format!("no option {} (options: {})", go_quote(c), labels(it))));
            }
        }
    }
    Ok(vec![a])
}

pub(crate) async fn answer(a: &mut App, p: &Parsed) -> Result<()> {
    let id = p.args[0].clone();
    let d = deadline_of(p.nanos("timeout"));
    let decline = p.bool("decline");
    let r = within(d, async {
        let (c, r, n) = with_machine(a, &id).await?;
        let out = async {
            let before =
                n.session().get_session(GetSessionRequest { session_id: id.clone(), ..Default::default() }).await?;
            let before = before.into_owned();
            let progress = before.progress.as_option().cloned().unwrap_or_default();
            let Some(q) = progress.pending_question.as_option() else {
                return Err(Failure::exit(
                    EXIT_USAGE,
                    "invalid_state",
                    format!("session {id} is not waiting for an answer (it is {})", status_name(&before.status)),
                ));
            };
            let question = p.str("question");
            let mut req = AnswerQuestionRequest {
                session_id: id.clone(),
                question_id: first_non_empty(&[&question, &q.question_id]).to_string(),
                decline,
                ..Default::default()
            };
            if !decline {
                req.answers = build_answers(q, &p.array("choose"), &p.str("text"), &p.array("item"))?;
            }
            let res = n.session().answer_question(req).await?.into_owned();
            Ok((res, progress.last_event_seq))
        }
        .await;
        match out {
            Ok((res, seq)) => Ok((c, r, res, seq)),
            Err(e) => closing(&c, Err(e)),
        }
    })
    .await;
    let (c, r, res, seq) = r?;
    let out = if p.bool("wait") { wait_turn(a, &c, &r, &id, seq, d).await } else { started(a, &res, &r.name) };
    closing(&c, out)
}

/// interrupt, archive and unarchive: a verb, then the session.
pub(crate) async fn verb(a: &mut App, p: &Parsed, verb: &str) -> Result<()> {
    let id = p.args[0].clone();
    let (c, r, n) = with_machine(a, &id).await?;
    let s = n.session();
    let res = match verb {
        "interrupt" => s.interrupt_session(InterruptSessionRequest { session_id: id, ..Default::default() }).await,
        "archive" => s.archive_session(ArchiveSessionRequest { session_id: id, ..Default::default() }).await,
        _ => s.unarchive_session(UnarchiveSessionRequest { session_id: id, ..Default::default() }).await,
    };
    let out = match res {
        Ok(s) => show_session(a, &s.into_owned(), &r.name, false),
        Err(e) => Err(e.into()),
    };
    closing(&c, out)
}

pub(crate) async fn rollback(a: &mut App, p: &Parsed) -> Result<()> {
    let id = p.args[0].clone();
    let (turn, yes) = (p.uint("turn") as u32, p.bool("yes"));
    let (c, r, n) = with_machine(a, &id).await?;
    let out = async {
        let before = n.session().get_session(GetSessionRequest { session_id: id.clone(), ..Default::default() }).await?;
        let last = before.into_owned().progress.as_option().map(|p| p.turn_count).unwrap_or(0);
        let mut token = String::new();
        if !yes && turn < last {
            let warning = format!(
                "rolling back to turn {turn} discards every message and change after it (turns {} to {last}), for the agent too",
                turn + 1
            );
            if !a.text() || !term::stdin_is_terminal() {
                return Err(Failure::exit(EXIT_USAGE, "usage", warning).hint("add --yes to roll back"));
            }
            let req = PreviewRollbackRequest { session_id: id.clone(), turn, ..Default::default() };
            match n.session().preview_rollback(req).await {
                Ok(p) => {
                    let p = p.into_owned();
                    a.note(text::rollback_preview(&p).trim_end_matches('\n'));
                    token = p.token;
                }
                Err(e) if e.code == ErrorCode::Unimplemented => {} // an older machine has no previews
                Err(e) => return Err(e.into()),
            }
            let answer = term::ask(a, &format!("{warning}. Roll back? [y/N] ")).await?.to_lowercase();
            if answer != "y" && answer != "yes" {
                return Err(Failure::exit(EXIT_USAGE, "usage", "not rolled back"));
            }
        }
        let req = RollbackSessionRequest { session_id: id.clone(), turn, preview_token: token, ..Default::default() };
        Ok(n.session().rollback_session(req).await?.into_owned())
    }
    .await;
    let out = out.and_then(|s| show_session(a, &s, &r.name, false));
    closing(&c, out)
}

pub(crate) async fn fork(a: &mut App, p: &Parsed) -> Result<()> {
    let id = p.args[0].clone();
    let text = read_prompt("message", p.str("message"), &p.str("message-file"), 0).await?;
    let mut idem = p.str("idempotency-key");
    if idem.is_empty() {
        idem = new_idempotency_key();
    }
    let (c, r, n) = with_machine(a, &id).await?;
    let turn = p.uint("turn") as u32;
    let req = ForkSessionRequest {
        session_id: id.clone(),
        turn,
        prompt: text,
        title: p.str("title"),
        idempotency_key: idem,
        ..Default::default()
    };
    let out = match n.session().fork_session(req).await {
        Ok(s) => {
            let s = s.into_owned();
            a.note(format!("session {} in {}/{}, forked from {id} at turn {turn}", s.session_id, r.name, s.project_id));
            started(a, &s, &r.name)
        }
        Err(e) => Err(e.into()),
    };
    closing(&c, out)
}

pub(crate) async fn diff(a: &mut App, p: &Parsed) -> Result<()> {
    let id = p.args[0].clone();
    let (turn, stat) = (p.uint("turn") as u32, p.bool("stat"));
    let (c, _, n) = with_machine(a, &id).await?;
    let out = async {
        let mut offset = 0;
        let mut patch = String::new();
        loop {
            let req = GetDiffRequest { session_id: id.clone(), turn, stat_only: stat, offset, ..Default::default() };
            let d = n.session().get_diff(req).await?.into_owned();
            if a.text() && stat {
                let s = d.stat.as_option().cloned().unwrap_or_default();
                a.say(format!(
                    "{} changed, +{} -{} ({}..{})",
                    plural(s.files_changed.into(), "file"),
                    s.insertions,
                    s.deletions,
                    short(&d.base_commit),
                    short(&d.head_commit)
                ));
                return Ok(None);
            }
            if a.text() {
                a.print(&d.diff);
            } else {
                patch.push_str(&d.diff);
            }
            if !d.truncated {
                return Ok((!a.text()).then(|| {
                    obj! {
                        "base_commit" => &d.base_commit, "head_commit" => &d.head_commit,
                        "stat" => diff_stat_view(d.stat.as_option()), "patch" => patch,
                    }
                }));
            }
            offset = d.next_offset;
        }
    }
    .await;
    let out = out.and_then(|d| d.map_or(Ok(()), |d| a.report(None, vec![("diff".into(), d)])));
    closing(&c, out)
}

pub(crate) async fn insights(a: &mut App, p: &Parsed) -> Result<()> {
    let id = p.args[0].clone();
    let (c, r, n) = with_machine(a, &id).await?;
    let req = GetSessionInsightsRequest { session_id: id, ..Default::default() };
    let out = match n.session().get_session_insights(req).await {
        Ok(i) if a.text() => {
            a.print(&i.into_owned().markdown);
            Ok(())
        }
        Ok(i) => a.report(None, vec![("insights".into(), insights_view(&i.into_owned()))]),
        Err(e) if e.code == ErrorCode::Unimplemented => Err(Failure::exit(
            EXIT_USAGE,
            "invalid_state",
            format!("machine {}'s version cannot review sessions", r.name),
        )
        .hint("update Aide on that machine")),
        Err(e) => Err(e.into()),
    };
    closing(&c, out)
}

pub(crate) async fn push(a: &mut App, p: &Parsed) -> Result<()> {
    let id = p.args[0].clone();
    let (c, _, n) = with_machine(a, &id).await?;
    let out = match n.session().push_session(PushSessionRequest { session_id: id.clone(), ..Default::default() }).await
    {
        Ok(res) => {
            let res = res.into_owned();
            if a.text() {
                a.say(format!("pushed {} to the remote origin", res.branch));
                if !res.pull_request_url.is_empty() {
                    a.say(format!("open a pull request: {}", res.pull_request_url));
                }
                return closing(&c, Ok(()));
            }
            a.report(
                None,
                vec![(
                    "push".into(),
                    obj! {"session_id" => &id, "branch" => &res.branch, "pull_request_url" => &res.pull_request_url},
                )],
            )
        }
        Err(e) => Err(e.into()),
    };
    closing(&c, out)
}

/// The hidden `session send`: `message send --to <session>` took its place
/// (docs/agent-messages.md §7.5).
pub(crate) async fn send(a: &mut App, p: &Parsed) -> Result<()> {
    let id = p.args[0].clone();
    a.note(format!("note: `aide session send` is now `aide message send --to {id}`"));
    let files = p.array("file");
    let text = read_prompt("message", p.str("message"), &p.str("message-file"), files.len()).await?;
    let attachments = read_files(&files)?;
    let d = deadline_of(p.nanos("timeout"));
    let r = within(d, async {
        let (c, r, n) = with_machine(a, &id).await?;
        let out = async {
            let before =
                n.session().get_session(GetSessionRequest { session_id: id.clone(), ..Default::default() }).await?;
            let before = before.into_owned();
            if is(&before.status, SessionStatus::SESSION_STATUS_ARCHIVED) {
                return Err(Failure::exit(
                    EXIT_USAGE,
                    "invalid_state",
                    format!("session {id} is archived (read-only)"),
                )
                .hint(format!("`aide session unarchive {id}` to go on with it")));
            }
            let req = SendMessageRequest { session_id: id.clone(), text, attachments, ..Default::default() };
            let s = n.session().send_message(req).await?.into_owned().session.as_option().cloned();
            Ok((s.unwrap_or_default(), before.progress.as_option().map_or(0, |p| p.last_event_seq)))
        }
        .await;
        match out {
            Ok((s, seq)) => Ok((c, r, s, seq)),
            Err(e) => closing(&c, Err(e)),
        }
    })
    .await;
    let (c, r, s, seq) = r?;
    let out = if p.bool("wait") { wait_turn(a, &c, &r, &id, seq, d).await } else { started(a, &s, &r.name) };
    closing(&c, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TestRepoMachine: a session in a GitHub repository runs on the machine
    /// named, else on the only one online; with several, the caller must
    /// choose.
    #[test]
    fn a_repositorys_machine() {
        let m = |id: &str, name: &str, online| MachineRef { id: id.into(), name: name.into(), online, entry: None };
        let (a, b) = (m("m_a", "a", true), m("m_b", "b", false));
        let pick = |list: &[MachineRef], flag: &str| repo_machine(list, flag).map(|m| m.id).map_err(|e| e.exit_code());
        assert_eq!(pick(&[a.clone(), b.clone()], ""), Ok("m_a".into()), "the only one online");
        assert_eq!(pick(&[a.clone(), b.clone()], "b"), Ok("m_b".into()), "named");
        assert_eq!(pick(std::slice::from_ref(&b), ""), Ok("m_b".into()), "the only one, offline");
        assert_eq!(pick(&[a, m("m_b", "b", true)], ""), Err(EXIT_USAGE), "several online");
        assert_eq!(pick(&[], ""), Err(EXIT_USAGE), "none");
    }

    /// TestIdempotencyKeysDiffer: keys made in the same tick of a coarse
    /// clock are not the same (they are not seeded from it).
    #[test]
    fn idempotency_keys_differ() {
        let made: std::collections::HashSet<String> = (0..1000).map(|_| new_idempotency_key()).collect();
        assert_eq!(made.len(), 1000);
    }
}
