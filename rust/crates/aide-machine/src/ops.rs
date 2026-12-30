//! The ops channel (docs/machine-ops.md). An agent whose grant
//! has machine_exec runs one-shot commands here, in PowerShell on Windows
//! and sh elsewhere, and gets their output and exit code. Each call,
//! refused ones too, is kept in the ops log (the owner's devices list it)
//! and the audit log; its output is kept nowhere.

use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1::{ExecOutcome, ExecRecord, ExecRequest, ExecResponse, ListExecLogResponse};
use base64::Engine;
use buffa::{EnumValue, Enumeration as _, MessageField};
use connectrpc::ErrorCode;

use crate::audit::AuditRecord;
use crate::checks::timestamp;
use crate::roots::check_roots;
use crate::sessions::{Principal, PrincipalKind};
use crate::{Machine, Result, cerr, text};

/// `execDefaultTimeout`, `execMaxTimeout`.
pub(crate) const EXEC_DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const EXEC_MAX_TIMEOUT: Duration = Duration::from_secs(600);
/// `execMaxOutput`: what a call returns of each of stdout and stderr.
pub(crate) const EXEC_MAX_OUTPUT: usize = 1 << 20;
/// `execLogSize`: how many calls the ops log keeps.
pub(crate) const EXEC_LOG_SIZE: usize = 500;
/// `kExecLog`: the ops log (ListExecLogResponse), newest first.
pub(crate) const K_EXEC_LOG: &str = "exec_log";

/// `execLogMu`: the ops log's read-modify-write, one at a time.
static EXEC_LOG_MU: Mutex<()> = Mutex::new(());

/// The refusal of an agent whose grant does not let it run commands.
pub(crate) const EXEC_NOT_GRANTED: &str = "this agent may not run commands on this machine: its owner turns that on for it in Aide (Settings → Access → Run commands)";

impl Machine {
    /// `exec`: runs req for p, if p's grant lets it.
    pub(crate) async fn exec(&self, p: Option<&Principal>, req: &ExecRequest) -> Result<ExecResponse> {
        let started = SystemTime::now();
        let mut rec = ExecRecord {
            command: req.command.clone(),
            workdir: req.workdir.clone(),
            started_at: MessageField::some(timestamp(started)),
            ..Default::default()
        };
        if let Some(p) = p {
            rec.client_id = p.id();
            rec.client_label = p.grant.as_ref().map(|g| g.client_label.clone()).unwrap_or_default();
        }
        let end = |rec: &mut ExecRecord, outcome: ExecOutcome, reason: String| {
            rec.ended_at = MessageField::some(timestamp(SystemTime::now()));
            rec.outcome = EnumValue::from(outcome);
            rec.reason = reason;
            self.log_exec(rec);
        };
        let timeout = Duration::from_secs(req.timeout_seconds as u64);
        let refusal = match () {
            _ if !p.is_some_and(|p| {
                p.kind == PrincipalKind::Client && p.grant.as_ref().is_some_and(|g| g.machine_exec)
            }) =>
            {
                Some((ErrorCode::PermissionDenied, EXEC_NOT_GRANTED.to_string()))
            }
            _ if req.command.trim().is_empty() => Some((ErrorCode::InvalidArgument, "no command".to_string())),
            _ if timeout > EXEC_MAX_TIMEOUT => Some((
                ErrorCode::InvalidArgument,
                format!("a timeout of at most {} seconds", EXEC_MAX_TIMEOUT.as_secs()),
            )),
            _ if self.is_paused() => Some((ErrorCode::Unavailable, "this machine is paused by its owner".to_string())),
            _ => None,
        };
        if let Some((code, why)) = refusal {
            end(&mut rec, ExecOutcome::EXEC_OUTCOME_REFUSED, why.clone());
            return Err(cerr(code, why));
        }
        let timeout = if timeout.is_zero() { EXEC_DEFAULT_TIMEOUT } else { timeout };
        let dir = match exec_dir(&req.workdir) {
            Ok(d) => d,
            Err(e) => {
                end(&mut rec, ExecOutcome::EXEC_OUTCOME_FAILED, crate::go_text(&e));
                return Err(e);
            }
        };
        rec.workdir = dir.clone();
        if let Err(e) = check_roots(&self.workspace_roots(), &dir) {
            end(&mut rec, ExecOutcome::EXEC_OUTCOME_REFUSED, text(&e));
            return Err(e);
        }
        let (shell, args) = exec_shell(&req.command);
        let env = aide_proc::shellenv::environ();
        // RunCommandTo under a timeout: one that runs too long is ended,
        // and says what it printed until then; so is one whose caller left.
        let left = std::sync::atomic::AtomicBool::new(false);
        let until = async {
            tokio::select! {
                _ = tokio::time::sleep(timeout) => {}
                _ = crate::call::caller_gone() => left.store(true, std::sync::atomic::Ordering::Relaxed),
            }
        };
        // One byte more than is given, which tells that some was cut.
        let keep = aide_provider::Keep::First(EXEC_MAX_OUTPUT + 1);
        let (out, timed_out) = aide_provider::run_command_until(&shell, &args, &dir, Some(&env), keep, until).await;
        if left.into_inner() {
            end(&mut rec, ExecOutcome::EXEC_OUTCOME_FAILED, "the caller left before it ended; it was ended".into());
            return Err(cerr(ErrorCode::Canceled, "context canceled"));
        }
        let base = shell.trim_end_matches(".exe");
        let base = base.rsplit(['/', '\\']).next().unwrap_or(base).to_string();
        let mut res =
            ExecResponse { started_at: rec.started_at.clone(), shell: base, workdir: dir, ..Default::default() };
        (res.stdout, res.stdout_truncated) = capped(&out.stdout);
        (res.stderr, res.stderr_truncated) = capped(&out.stderr);
        match timed_out {
            true => {
                res.exit_code = -1;
                res.timed_out = true;
                rec.exit_code = -1;
                end(&mut rec, ExecOutcome::EXEC_OUTCOME_TIMED_OUT, format!("ended after {}", go_duration(timeout)));
            }
            false => match out.result {
                Ok(()) => end(&mut rec, ExecOutcome::EXEC_OUTCOME_EXITED, String::new()),
                Err(e) => match e.exit_code() {
                    Some(c) => {
                        res.exit_code = c as i32;
                        rec.exit_code = res.exit_code;
                        end(&mut rec, ExecOutcome::EXEC_OUTCOME_EXITED, String::new());
                    }
                    None => {
                        end(&mut rec, ExecOutcome::EXEC_OUTCOME_FAILED, e.to_string());
                        return Err(cerr(ErrorCode::FailedPrecondition, format!("could not run it: {e}")));
                    }
                },
            },
        }
        res.ended_at = rec.ended_at.clone();
        Ok(res)
    }

    /// `logExec`: rec in the ops log and the audit log.
    pub(crate) fn log_exec(&self, rec: &ExecRecord) {
        let outcome = rec.outcome.as_known().unwrap_or_default();
        let decision = if outcome == ExecOutcome::EXEC_OUTCOME_REFUSED { "deny" } else { "allow" };
        let name = outcome.proto_name().trim_start_matches("EXEC_OUTCOME_").to_lowercase();
        self.audit_log(AuditRecord {
            kind: "exec".into(),
            subject: rec.client_id.clone(),
            action: rec.command.clone(),
            decision: decision.into(),
            reason: rec.reason.clone(),
            detail: format!("outcome={name} exit={} dir={}", rec.exit_code, rec.workdir),
            ..Default::default()
        });
        let _held = EXEC_LOG_MU.lock().unwrap();
        let mut log = ListExecLogResponse::default();
        if let Err(e) = self.st.get_proto(K_EXEC_LOG, &mut log) {
            self.warn("ops log unreadable; starting it again", &[("err", crate::go_text(&e))]);
            log = ListExecLogResponse::default();
        }
        log.records.insert(0, rec.clone());
        log.records.truncate(EXEC_LOG_SIZE);
        if let Err(e) = self.st.set_proto(K_EXEC_LOG, &log) {
            self.warn("ops log not kept", &[("err", crate::go_text(&e))]);
        }
    }

    /// `ExecLog`: the ops log, newest first.
    pub fn exec_log(&self) -> Result<ListExecLogResponse> {
        let _held = EXEC_LOG_MU.lock().unwrap();
        let mut log = ListExecLogResponse::default();
        self.st.get_proto(K_EXEC_LOG, &mut log)?;
        Ok(log)
    }
}

/// Go's `time.Duration.String()` of the timeouts a call has (whole
/// seconds, at most ten minutes).
fn go_duration(d: Duration) -> String {
    let s = d.as_secs();
    match (s / 60, s % 60) {
        (0, s) => format!("{s}s"),
        (m, s) => format!("{m}m{s}s"),
    }
}

/// `execShell`: how a command runs here: as a new terminal of the
/// machine's would run it.
pub(crate) fn exec_shell(command: &str) -> (String, Vec<String>) {
    if cfg!(windows) {
        return ("powershell.exe".into(), powershell_args(command));
    }
    ("/bin/sh".into(), vec!["-c".into(), command.into()])
}

/// `powershellArgs`: command run in Windows PowerShell, its output in
/// UTF-8 whatever the console's code page, and without progress records.
/// It goes encoded (UTF-16LE, base64), as no quoting of a command line
/// survives PowerShell's reading of it whole.
pub(crate) fn powershell_args(command: &str) -> Vec<String> {
    let script = format!(
        "$ProgressPreference = 'SilentlyContinue'\n[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n{command}"
    );
    let b: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    vec![
        "-NoProfile".into(),
        "-NonInteractive".into(),
        "-EncodedCommand".into(),
        base64::engine::general_purpose::STANDARD.encode(b),
    ]
}

/// `os.UserHomeDir`.
fn home_dir() -> Result<String> {
    let (var, missing) =
        if cfg!(windows) { ("USERPROFILE", "%userprofile% is not defined") } else { ("HOME", "$HOME is not defined") };
    match std::env::var(var) {
        Ok(h) if !h.is_empty() => Ok(h),
        _ => Err(cerr(ErrorCode::FailedPrecondition, missing)),
    }
}

/// `execDir`: the full path of a command's folder: "~/…" (or "~\…") from
/// the home folder, empty the home folder itself.
pub(crate) fn exec_dir(dir: &str) -> Result<String> {
    let home = home_dir()?;
    let sep = std::path::MAIN_SEPARATOR;
    let dir = if dir.is_empty() || dir == "~" {
        home
    } else if dir.starts_with("~/") || dir.starts_with(&format!("~{sep}")) {
        aide_base::paths::join(&[&home, &dir[2..]])
    } else if !std::path::Path::new(dir).is_absolute() {
        return Err(cerr(ErrorCode::InvalidArgument, format!("{dir:?} is not a full path (or ~/…)")));
    } else {
        dir.to_string()
    };
    let dir = aide_base::paths::clean(&dir);
    match std::fs::metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(cerr(ErrorCode::NotFound, format!("no folder {dir}")))
        }
        Err(e) => {
            Err(cerr(ErrorCode::FailedPrecondition, format!("stat {dir}: {}", aide_base::gofile::errno_text(&e))))
        }
        Ok(m) if !m.is_dir() => Err(cerr(ErrorCode::InvalidArgument, format!("{dir} is not a folder"))),
        Ok(_) => Ok(dir),
    }
}

/// `capped`: the first EXEC_MAX_OUTPUT bytes of what was written, as
/// UTF-8 (a character cut in two at the end is dropped, other bytes that
/// aren't UTF-8 read as U+FFFD, a run of them as one), and whether it was
/// cut.
pub(crate) fn capped(b: &[u8]) -> (String, bool) {
    let cut = b.len() > EXEC_MAX_OUTPUT;
    let mut b = &b[..b.len().min(EXEC_MAX_OUTPUT)];
    if cut {
        for _ in 0..4 {
            if b.is_empty() || std::str::from_utf8(b).is_ok() {
                break;
            }
            b = &b[..b.len() - 1];
        }
    }
    let mut out = String::with_capacity(b.len());
    let mut last_bad = false;
    for chunk in b.utf8_chunks() {
        if !chunk.valid().is_empty() {
            out.push_str(chunk.valid());
            last_bad = false;
        }
        if !chunk.invalid().is_empty() && !last_bad {
            out.push('\u{FFFD}');
            last_bad = true;
        }
    }
    (out, cut)
}

#[cfg(test)]
mod tests {
    use aide_identity::pb::Grant;

    use super::*;
    #[cfg(unix)]
    use crate::machine::test_machine;

    fn agent(exec: bool) -> Principal {
        Principal {
            kind: PrincipalKind::Client,
            client_id: "c_1".into(),
            grant: Some(Grant { client_label: "bot".into(), machine_exec: exec, ..Default::default() }),
            device_key: String::new(),
            signer_key: String::new(),
            literal: false,
        }
    }

    fn req(command: &str, workdir: &str, timeout: u32) -> ExecRequest {
        ExecRequest { command: command.into(), workdir: workdir.into(), timeout_seconds: timeout, ..Default::default() }
    }

    // TestExec: an agent with machine_exec runs a command and gets its
    // output and exit code; one without, the owner, a bad timeout or a
    // folder that is not there are refused; each is in the ops log.
    #[cfg(unix)]
    #[tokio::test]
    async fn exec_runs_and_refuses() {
        let (dir, n) = test_machine();
        let work = dir.path().to_string_lossy().into_owned();
        let res = n.exec(Some(&agent(true)), &req("echo out; echo err >&2; exit 3", &work, 0)).await.unwrap();
        assert_eq!((res.stdout.as_str(), res.stderr.as_str(), res.exit_code), ("out\n", "err\n", 3));
        assert_eq!(res.shell, "sh");
        let e = n.exec(Some(&agent(false)), &req("true", &work, 0)).await.unwrap_err();
        assert_eq!((e.code, text(&e)), (ErrorCode::PermissionDenied, EXEC_NOT_GRANTED.to_string()));
        let e = n.exec(Some(&Principal::owner()), &req("true", &work, 0)).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::PermissionDenied);
        let e = n.exec(Some(&agent(true)), &req("true", &work, 601)).await.unwrap_err();
        assert_eq!(text(&e), "a timeout of at most 600 seconds");
        let e = n.exec(Some(&agent(true)), &req(" ", &work, 0)).await.unwrap_err();
        assert_eq!(text(&e), "no command");
        let e = n.exec(Some(&agent(true)), &req("true", "relative", 0)).await.unwrap_err();
        assert_eq!((e.code, text(&e)), (ErrorCode::InvalidArgument, "\"relative\" is not a full path (or ~/…)".into()));
        let gone = format!("{work}/none");
        let e = n.exec(Some(&agent(true)), &req("true", &gone, 0)).await.unwrap_err();
        assert_eq!((e.code, text(&e)), (ErrorCode::NotFound, format!("no folder {gone}")));
        let log = n.exec_log().unwrap();
        assert_eq!(log.records.len(), 7);
        let first = &log.records[6];
        assert_eq!(first.outcome.as_known(), Some(ExecOutcome::EXEC_OUTCOME_EXITED));
        assert_eq!((first.exit_code, first.client_label.as_str()), (3, "bot"));
        assert_eq!(log.records[5].outcome.as_known(), Some(ExecOutcome::EXEC_OUTCOME_REFUSED));
        assert_eq!(log.records[0].outcome.as_known(), Some(ExecOutcome::EXEC_OUTCOME_FAILED));
    }

    // A command whose caller left is ended, and the log says so.
    #[cfg(unix)]
    #[tokio::test]
    async fn exec_ends_with_its_caller() {
        let (dir, n) = test_machine();
        let work = dir.path().to_string_lossy().into_owned();
        let started = std::time::Instant::now();
        let run = req("sleep 30", &work, 60);
        let e = crate::call::cut_after(Duration::from_millis(200), n.exec(Some(&agent(true)), &run)).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
        assert!(started.elapsed() < Duration::from_secs(10));
        let log = n.exec_log().unwrap();
        assert_eq!(log.records[0].outcome.as_known(), Some(ExecOutcome::EXEC_OUTCOME_FAILED));
        assert_eq!(log.records[0].reason, "the caller left before it ended; it was ended");
    }

    // TestExecTimeout: a command that outlives its timeout is ended.
    #[cfg(unix)]
    #[tokio::test]
    async fn exec_timeout() {
        let (dir, n) = test_machine();
        let work = dir.path().to_string_lossy().into_owned();
        let started = std::time::Instant::now();
        let res = n.exec(Some(&agent(true)), &req("sleep 30", &work, 1)).await.unwrap();
        assert!(res.timed_out && res.exit_code == -1, "{res:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
        let log = n.exec_log().unwrap();
        assert_eq!(log.records[0].reason, "ended after 1s");
        // What it printed before it was ended stays.
        let res = n.exec(Some(&agent(true)), &req("echo started; sleep 30", &work, 1)).await.unwrap();
        assert!(res.timed_out && res.stdout == "started\n", "{res:?}");
    }

    // A command that prints far more than a call returns runs to its end.
    #[cfg(unix)]
    #[tokio::test]
    async fn exec_long_output() {
        let (dir, n) = test_machine();
        let work = dir.path().to_string_lossy().into_owned();
        let res = n.exec(Some(&agent(true)), &req("yes | head -c 20000000; exit 3", &work, 60)).await.unwrap();
        assert!(res.stdout_truncated && !res.stderr_truncated, "{} bytes", res.stdout.len());
        assert_eq!((res.stdout.len(), res.exit_code), (EXEC_MAX_OUTPUT, 3));
    }

    // TestExecOutputCap: what a command writes past the cap is dropped,
    // and a character cut in two with it.
    #[test]
    fn exec_output_cap() {
        let mut b = vec![b'a'; EXEC_MAX_OUTPUT - 1];
        b.extend("é and more".as_bytes());
        let (s, cut) = capped(&b);
        assert!(cut);
        assert_eq!(s.len(), EXEC_MAX_OUTPUT - 1);
        let (s, cut) = capped(b"ok\xff\xfeok");
        assert_eq!((s.as_str(), cut), ("ok\u{FFFD}ok", false));
    }

    // TestPowershellArgs: the command goes as UTF-16LE in base64, after
    // the lines that set the output's encoding and silence progress.
    #[test]
    fn powershell_args_encode() {
        let args = powershell_args("Write-Output 'hé'");
        assert_eq!(args[..3], ["-NoProfile", "-NonInteractive", "-EncodedCommand"]);
        let raw = base64::engine::general_purpose::STANDARD.decode(&args[3]).unwrap();
        let units: Vec<u16> = raw.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let script = String::from_utf16(&units).unwrap();
        assert!(script.starts_with("$ProgressPreference = 'SilentlyContinue'\n"));
        assert!(script.ends_with("\nWrite-Output 'hé'"));
    }
}
