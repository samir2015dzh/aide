use std::time::Instant;

use aide_e2e::*;
use mv1::ExecOutcome;

/// Walks the ops channel (WO #6, docs/machine-ops.md) with real binaries,
/// through the relay as an agent away from the machine uses it: an agent the
/// owner hasn't allowed is refused; the owner allows it in Access, as the
/// app's switch does; then it runs a command and gets its output and exit
/// code, a failing one fails, one that runs too long is ended; and the
/// owner's ops log lists every call, the refusal too, but no output.
pub fn TestMachineExec(t: &T) {
    let w = OwnerMac::fake(t);
    // Through the relay, not this computer's own endpoint.
    let env = concat(&w.cli_env, &["AIDE_LOCAL=off"]);
    let exec = |args: &[&str]| w.cli_as(&env, MINUTE, &concat(&["machine", "exec", "owner-mac"], args));
    // The command's JSON document, which must say what it exited with.
    let exec_json = |args: &[&str]| {
        let r = exec(&concat(&["-o", "json"], args).iter().map(String::as_str).collect::<Vec<_>>());
        (json_doc(t, &r), r.code)
    };
    let to_err = if cfg!(windows) { "[Console]::Error.WriteLine('err')" } else { "echo err >&2" };
    // As the machine's shell wrote it: PowerShell ends lines with CRLF.
    let lf = |s: &str| s.replace("\r\n", "\n");
    let stdout = |doc: &Value| lf(doc["exec"]["stdout"].as_str().unwrap_or_default());

    // Not allowed yet: refused, and told how to get it.
    let r = exec(&["--", "echo", "secret-output"]).must_err(t, "exec without the scope", 3, &["Run commands"]);
    if r.stdout.contains("secret-output") {
        fatal!(t, "exec without the scope: {r:?}");
    }
    let (doc, _) = exec_json(&["--command", "echo hi"]);
    if doc["error"]["kind"] != "denied" {
        fatal!(t, "exec without the scope, json: {doc}");
    }

    // The owner turns Run commands on for it: its grant, with that alone
    // changed.
    let bot = || {
        let mut clients = w.app().list_clients(Default::default()).or_fatal(t, "clients").clients;
        if clients.len() != 1 {
            fatal!(t, "clients: {clients:?}");
        }
        clients.remove(0)
    };
    let before = bot();
    if before.spec.machine_exec {
        fatal!(t, "may run commands already: {before:?}");
    }
    let allow = |on| {
        let spec = lv1::GrantSpec { machine_exec: on, ..before.spec.clone().into_option().unwrap_or_default() };
        let req =
            lv1::UpdateClientRequest { grant_id: before.grant_id.clone(), spec: spec.into(), ..Default::default() };
        w.app().update_client(req).or_fatal(t, "change the grant");
    };
    allow(true);
    let after = bot();
    if !after.spec.machine_exec || after.expires_at != before.expires_at {
        fatal!(t, "after allowing: {after:?}");
    }

    // Allowed: output and exit code, in the folder asked for.
    let mut r = Out::default();
    eventually(t, secs(30), "exec allowed", || {
        r = exec(&["--workdir", &w.repo, "--", &format!("echo hello; {to_err}")]);
        r.code == 0
    });
    if lf(&r.stdout) != "hello\n" || !r.stderr.contains("err") {
        fatal!(t, "exec: {r:?}");
    }
    let (doc, _) = exec_json(&["--workdir", &w.repo, "--command", "echo hello"]);
    let ex = &doc["exec"];
    if doc["ok"] != true
        || stdout(&doc) != "hello\n"
        || ex["exit_code"] != 0
        || ex["machine"] != "owner-mac"
        || ex["timed_out"] != false
        || ex["stdout_truncated"] != false
        || ex["started_at"].is_null()
        || ex["ended_at"].is_null()
    {
        fatal!(t, "exec json: {doc}");
    }
    // w.repo has no links in it.
    if ex["workdir"] != *w.repo {
        fatal!(t, "ran in {}, want {}", ex["workdir"], w.repo);
    }

    // One that prints far more than is kept: its first MiB, and aided holds
    // no more than that of it.
    let flood = if cfg!(windows) { "'y' * 3000000" } else { "yes | head -c 400000000" };
    let (doc, _) = exec_json(&["--", flood]);
    let ex = &doc["exec"];
    if ex["exit_code"] != 0 || ex["stdout_truncated"] != true || ex["stdout"].as_str().map(str::len) != Some(1 << 20) {
        fatal!(t, "a long output: exit code {}, cut {}", ex["exit_code"], ex["stdout_truncated"]);
    }
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string(format!("/proc/{}/status", w.owner().pid())).or_fatal(t, "its memory");
        let peak = status.lines().find_map(|l| l.strip_prefix("VmHWM:")?.trim().strip_suffix(" kB")?.parse().ok());
        if peak.is_none_or(|kb: u64| kb > 300 << 10) {
            fatal!(t, "aided's peak memory after a long output: {peak:?} kB");
        }
    }

    // A failing command fails, with its own exit code in the output.
    let (doc, code) = exec_json(&["--", "exit 7"]);
    if code != 5 || doc["error"]["kind"] != "command_failed" || doc["exec"]["exit_code"] != 7 {
        fatal!(t, "exit 7: {doc}");
    }

    // One that runs too long is ended, on time.
    let began = Instant::now();
    let (doc, code) = exec_json(&["--timeout", "2s", "--", "echo started; sleep 30"]);
    let ex = &doc["exec"];
    if code != 6 || ex["timed_out"] != true || ex["exit_code"] != -1 || stdout(&doc) != "started\n" {
        fatal!(t, "timeout: {doc}");
    }
    if began.elapsed() > secs(20) {
        fatal!(t, "the timed-out command took {:?}", began.elapsed());
    }

    // The owner's ops log: every call, newest first, by name; no output.
    let log = w.app().list_exec_log(Default::default()).or_fatal(t, "the ops log").entries;
    for e in &log {
        let r = &e.record;
        if e.machine_name != "owner-mac"
            || r.client_label != "bot"
            || r.client_id != before.client_id
            || !r.started_at.is_set()
            || !r.ended_at.is_set()
        {
            fatal!(t, "entry: {e:?}");
        }
    }
    let got: Vec<_> = log.iter().map(|e| e.record.outcome).collect();
    use ExecOutcome::{EXEC_OUTCOME_EXITED as EXITED, EXEC_OUTCOME_REFUSED as REFUSED, EXEC_OUTCOME_TIMED_OUT as OUT};
    // While the machine had not seen the new grant yet, eventually's tries
    // may have been refused too.
    if got.len() < 6 || got[..4] != [OUT, EXITED, EXITED, EXITED] || got[got.len() - 2..] != [REFUSED, REFUSED] {
        fatal!(t, "ops log: {got:?}");
    }
    let failing = &log[1].record;
    if failing.exit_code != 7 || failing.command != "exit 7" {
        fatal!(t, "the failing call: {failing:?}");
    }
    let refusal = &log[log.len() - 1].record;
    if refusal.command != "echo secret-output" || !refusal.reason.contains("Run commands") {
        fatal!(t, "the refusal: {refusal:?}");
    }

    // Turned off again: refused at once, as before.
    allow(false);
    eventually(t, secs(30), "exec refused again", || exec(&["--", "echo", "hi"]).code == 3);
}
