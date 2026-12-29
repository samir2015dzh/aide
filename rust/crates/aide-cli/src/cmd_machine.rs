//! machine exec (machine.go).

use aide_proto::aide::machine::v1::{ExecRequest, ExecResponse};
use base64::Engine as _;
use connectrpc::{ConnectError, ErrorCode};

use crate::app::{App, MachineRef, resolve_machine, warm_targets};
use crate::errors::{EXIT_DENIED, EXIT_FAILED, EXIT_TIMEOUT, EXIT_USAGE, Failure, Result};
use crate::flags::Parsed;
use crate::godur::{self, MINUTE, SECOND};
use crate::gotime;
use crate::obj;

const MAX_EXEC_TIMEOUT: i64 = 10 * MINUTE;

/// The reason of an error's google.rpc.ErrorInfo detail, if it has one.
pub(crate) fn error_reason(e: &ConnectError) -> Option<String> {
    for d in &e.details {
        if !d.type_url.ends_with("google.rpc.ErrorInfo") {
            continue;
        }
        let v = d.value.as_deref()?.trim_end_matches('=');
        let b = base64::engine::general_purpose::STANDARD_NO_PAD.decode(v).ok()?;
        // ErrorInfo.reason is field 1, a string.
        let mut i = 0;
        while i < b.len() {
            let (tag, n) = varint(&b[i..])?;
            i += n;
            match (tag >> 3, tag & 7) {
                (1, 2) => {
                    let (len, n) = varint(&b[i..])?;
                    i += n;
                    return String::from_utf8(b.get(i..i + len as usize)?.to_vec()).ok();
                }
                (_, 2) => {
                    let (len, n) = varint(&b[i..])?;
                    i += n + len as usize;
                }
                (_, 0) => i += varint(&b[i..])?.1,
                _ => return None,
            }
        }
    }
    None
}

fn varint(b: &[u8]) -> Option<(u64, usize)> {
    let mut v = 0u64;
    for (i, &x) in b.iter().enumerate().take(10) {
        v |= ((x & 0x7f) as u64) << (7 * i);
        if x & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}

pub(crate) async fn exec(a: &mut App, p: &Parsed) -> Result<()> {
    let (mut command, workdir, timeout) = (p.str("command"), p.str("workdir"), p.nanos("timeout"));
    if !command.is_empty() && p.args.len() > 1 {
        return Err(Failure::exit(EXIT_USAGE, "usage", "give the command with --command or after --, not both"));
    }
    if command.is_empty() {
        command = p.args[1..].join(" ");
    }
    if command.trim().is_empty() {
        return Err(Failure::exit(EXIT_USAGE, "usage", "no command").hint("aide machine exec <machine> -- <command>"));
    }
    if !(0..=MAX_EXEC_TIMEOUT).contains(&timeout) || timeout % SECOND != 0 {
        return Err(Failure::exit(
            EXIT_USAGE,
            "usage",
            format!("--timeout {}: whole seconds, at most {}", godur::format(timeout), godur::format(MAX_EXEC_TIMEOUT)),
        ));
    }
    let target = p.args[0].clone();
    let (c, machines) = a.connect(warm_targets(&target)).await?;
    let r = async {
        let r = resolve_machine(&machines, &target, "")?;
        let n = a.on_machine(&c, &r).await?;
        let req = ExecRequest { command: command.clone(), workdir, timeout_seconds: (timeout / SECOND) as u32, ..Default::default() };
        match n.ops().exec(req).await {
            Ok(res) => Ok((r, res.into_owned())),
            Err(e) if error_reason(&e).as_deref() == Some("OUTSIDE_WORKSPACE_ROOTS") => Err(Failure::from(e).wrap(EXIT_DENIED, "outside_roots").hint(
                "give a --workdir inside the machine's workspace roots; its owner changes them on the machine with `aided roots`",
            )),
            Err(e) if e.code == ErrorCode::PermissionDenied => Err(Failure::from(e)
                .wrap(EXIT_DENIED, "denied")
                .hint("the owner allows this agent to run commands in Aide: Settings → Access → this agent → Run commands")),
            Err(e) => Err(e.into()),
        }
    }
    .await;
    c.close();
    let (r, res) = r?;
    print_exec(a, &r, &command, res)
}

fn print_exec(a: &mut App, r: &MachineRef, command: &str, res: ExecResponse) -> Result<()> {
    let err = if res.timed_out {
        Some(Failure::exit(EXIT_TIMEOUT, "timeout", format!("the command ran out of time on {} and was ended", r.name)))
    } else if res.exit_code != 0 {
        Some(Failure::exit(
            EXIT_FAILED,
            "command_failed",
            format!("the command exited with code {} on {}", res.exit_code, r.name),
        ))
    } else {
        None
    };
    if a.text() {
        a.print(&res.stdout);
        a.prompt(&res.stderr);
        for (what, cut) in [("stdout", res.stdout_truncated), ("stderr", res.stderr_truncated)] {
            if cut {
                a.note(format!("({what} cut at 1 MiB)"));
            }
        }
        return err.map_or(Ok(()), Err);
    }
    let ms = |ts: &buffa_types::google::protobuf::Timestamp| ts.seconds as i128 * 1_000_000_000 + ts.nanos as i128;
    let duration_ms = ((ms(&res.ended_at) - ms(&res.started_at)) / 1_000_000) as i64;
    let exec = obj! {
        "machine" => &r.name, "machine_id" => &r.id, "command" => command,
        "workdir" => &res.workdir, "shell" => &res.shell, "exit_code" => res.exit_code, "timed_out" => res.timed_out,
        "stdout" => &res.stdout, "stderr" => &res.stderr, "stdout_truncated" => res.stdout_truncated, "stderr_truncated" => res.stderr_truncated,
        "started_at" => gotime::ts_json(res.started_at.as_option()), "ended_at" => gotime::ts_json(res.ended_at.as_option()),
        "duration_ms" => duration_ms,
    };
    a.report(err, vec![("exec".into(), exec)])
}
