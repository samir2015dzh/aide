//! From a command line to an exit code (Go's Main and execute).

use std::time::Duration;

use crate::app::{App, ExecOptions, Update, VERSION, write_doc};
use crate::cmd_agent::SignIn;
use crate::cobra::{self, Cmd, Refusal, Step};
use crate::errors::{EXIT_GENERIC, EXIT_OK, EXIT_USAGE, Failure, Result, canceled};
use crate::flags::{self, Parsed, usage};
use crate::json::Json;
use crate::{
    cmd_agent, cmd_auth, cmd_automation, cmd_hook, cmd_login, cmd_machine, cmd_message, cmd_projects, cmd_roster,
    cmd_session, cmd_usage, cmd_wake, cmd_work, lang, link,
};

/// Runs one command (args without "aide", e.g. "session", "get", "s_..."),
/// for opts.identity, with JSON output: the command's document and its exit
/// code.
pub async fn exec(opts: ExecOptions, args: &[String]) -> (String, i32) {
    let mut args = args.to_vec();
    let at = args.iter().position(|a| a == "--").unwrap_or(args.len());
    args.insert(at, "--output=json".into());
    let mut a = App::held(opts);
    let code = execute(&mut a, &flags::root("json"), &args).await;
    (a.stdout.kept(), code)
}

/// Runs the `aide` program with args (without its name) and returns the
/// process's exit code; sign_in is `agent login`'s, update `aide update`.
pub fn main(args: &[String], sign_in: SignIn, update: Update) -> i32 {
    // On a thread with room for the commands: Windows gives a program's own
    // 1 MiB.
    std::thread::scope(|s| {
        let t = std::thread::Builder::new().stack_size(16 << 20).spawn_scoped(s, || program(args, sign_in, update));
        t.expect("a thread").join().unwrap_or(EXIT_USAGE)
    })
}

fn program(args: &[String], sign_in: SignIn, update: Update) -> i32 {
    let output = if aide_base::brandenv::get("OUTPUT") == "json" { "json" } else { "text" };
    let mut root = flags::root(output);
    // Words a person reads in their language (lang.rs); -o json never.
    let zh = lang::language(lang::lang_arg(args)) == lang::ZH;
    if zh {
        lang::localize(&mut root);
    }
    let mut a = App::program(zh);
    a.sign_in = Some(sign_in);
    a.update = Some(update);
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("a tokio runtime");
    let code = rt.block_on(async {
        tokio::spawn(stopped(a.stop.token.clone()));
        execute(&mut a, &root, args).await
    });
    a.flush();
    // A read of the terminal may still be waiting on a thread of its own.
    rt.shutdown_timeout(Duration::ZERO);
    code
}

/// Cancels token at the first interrupt or termination (signal.NotifyContext;
/// Windows has only Ctrl-C).
async fn stopped(token: tokio_util::sync::CancellationToken) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut int), Ok(mut term)) = (signal(SignalKind::interrupt()), signal(SignalKind::terminate())) else {
            return;
        };
        tokio::select! {
            _ = int.recv() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    if tokio::signal::ctrl_c().await.is_err() {
        return;
    }
    token.cancel();
}

/// execute runs the command args name and returns the exit code, printing a
/// failure the command did not print itself.
async fn execute(a: &mut App, root: &Cmd, args: &[String]) -> i32 {
    match run(a, root, args).await {
        Ok(()) => {
            if a.output == "text" && a.inbox_waiting > 0 && a.as_.is_empty() {
                a.note(format!("{} message(s) wait in your inbox: aide message list", a.inbox_waiting));
            }
            EXIT_OK
        }
        Err(e) => {
            if e.is_reported() {
            } else if a.text() {
                a.note(format!("error: {e}"));
            } else {
                a.print(write_doc(Some(&e), a.as_field()));
            }
            e.exit_code()
        }
    }
}

async fn run(a: &mut App, root: &Cmd, args: &[String]) -> Result<()> {
    a.output = root.persistent.iter().find(|f| f.name == "output").map(|f| f.default.to_string()).unwrap_or_default();
    if let Some(r) = cobra::complete(root, args) {
        let (out, err) = r.map_err(|e| usage(e.message().into()))?;
        a.print(out);
        a.stderr.write(&err, false);
        return Ok(());
    }
    let found = cobra::resolve(root, args);
    let p = &found.ctx;
    if !p.str("output").is_empty() || p.changed("output") {
        a.output = p.str("output");
    }
    a.as_ = p.str("as"); // as given: a refused command says it too
    match &found.step {
        // SetFlagErrorFunc's.
        Err(Refusal::Flag(e)) => return Err(Failure::fail(EXIT_USAGE, e)),
        Err(Refusal::Unknown(e) | Refusal::Args(e)) => return Err(usage(e.clone())),
        Ok(Step::Help) => {
            a.print(&p.notices);
            a.print(cobra::help_text(&found.chain));
            return Ok(());
        }
        Ok(Step::HelpCommand) => {
            a.pre_run(p)?;
            a.print(cobra::help_command(root, &p.args).unwrap_or_else(|unknown| unknown));
            return Ok(());
        }
        Ok(Step::Run) => a.print(&p.notices),
    }
    a.pre_run(p)?;
    if let Some(e) = found.missing_required() {
        return Err(usage(e));
    }
    if flags::is_group(&p.path) {
        // Alone, a group of subcommands prints its help.
        a.print(cobra::help_text(&found.chain));
        return Ok(());
    }
    let stop = a.stop.clone();
    tokio::select! {
        biased;
        r = Box::pin(command(a, p)) => r,
        _ = stop.unheld() => Err(canceled()),
    }
}

/// Each command's future is on the heap: together they are more than a
/// thread's stack takes (the MCP gateway's callers).
async fn command(a: &mut App, p: &Parsed) -> Result<()> {
    let path: Vec<&str> = p.path.split(' ').skip(1).collect();
    match path[..] {
        ["login"] | ["auth", "login"] => Box::pin(cmd_login::login(a, p)).await,
        ["auth", "logout"] => Box::pin(cmd_login::logout(a)).await,
        ["auth", "status"] => Box::pin(cmd_auth::status(a)).await,
        ["project", "list"] => Box::pin(cmd_projects::project_list(a, p)).await,
        ["agent", "login"] => Box::pin(cmd_agent::login(a, p)).await,
        ["agent", "list"] => Box::pin(cmd_projects::agent_list(a, p)).await,
        ["machine", "exec"] => Box::pin(cmd_machine::exec(a, p)).await,
        ["session", "start"] => Box::pin(cmd_session::start(a, p)).await,
        ["session", "get"] => Box::pin(cmd_session::get(a, p)).await,
        ["session", "wait"] => Box::pin(cmd_session::wait(a, p)).await,
        ["session", "list"] => Box::pin(cmd_session::list(a, p)).await,
        ["session", "events"] => Box::pin(cmd_session::events(a, p)).await,
        ["session", "answer"] => Box::pin(cmd_session::answer(a, p)).await,
        ["session", v @ ("interrupt" | "archive" | "unarchive")] => Box::pin(cmd_session::verb(a, p, v)).await,
        ["session", "rollback"] => Box::pin(cmd_session::rollback(a, p)).await,
        ["session", "fork"] => Box::pin(cmd_session::fork(a, p)).await,
        ["session", "diff"] => Box::pin(cmd_session::diff(a, p)).await,
        ["session", "insights"] => Box::pin(cmd_session::insights(a, p)).await,
        ["session", "send"] => Box::pin(cmd_session::send(a, p)).await,
        ["session", "push"] => Box::pin(cmd_session::push(a, p)).await,
        ["message", "send"] => Box::pin(cmd_message::send(a, p)).await,
        ["message", "list"] => Box::pin(cmd_message::list(a, p)).await,
        ["message", "ack"] => Box::pin(cmd_message::ack(a, p)).await,
        ["message", "status"] => Box::pin(cmd_message::status(a, p)).await,
        ["message", "contacts"] => Box::pin(cmd_message::contacts(a, p)).await,
        ["message", "wake"] => Box::pin(cmd_wake::wake(a, p)).await,
        ["message", "hook"] => Box::pin(cmd_hook::hook(a, p)).await,
        ["message", "watch"] => Box::pin(cmd_hook::watch(a, p)).await,
        ["roster"] => Box::pin(cmd_roster::roster(a, p)).await,
        ["automation", "list"] => Box::pin(cmd_automation::list(a, p)).await,
        ["automation", "create" | "update"] => Box::pin(cmd_automation::save(a, p)).await,
        ["automation", "delete"] => Box::pin(cmd_automation::delete(a, p)).await,
        ["automation", "run"] => Box::pin(cmd_automation::run(a, p)).await,
        ["automation", "runs"] => Box::pin(cmd_automation::runs(a, p)).await,
        ["automation", v @ ("enable" | "disable")] => Box::pin(cmd_automation::switch(a, p, v == "enable")).await,
        ["usage"] => Box::pin(cmd_usage::usage(a, p)).await,
        ["work"] => Box::pin(cmd_work::work(a, p)).await,
        ["link"] => Box::pin(link::run(a, p.dur("idle"))).await,
        ["completion", shell] => {
            a.print(completion(shell, !p.bool("no-descriptions")));
            Ok(())
        }
        ["version"] => {
            if a.text() {
                a.say(VERSION);
                return Ok(());
            }
            a.report(None, vec![("version".into(), Json::from(VERSION))])
        }
        ["update"] if !a.text() => {
            Err(Failure::exit(EXIT_USAGE, "usage", "aide update has no JSON output").hint("run it without -o json"))
        }
        ["update"] => {
            let update = a.update.ok_or_else(|| Failure::plain("aide update is the aide program's"))?;
            update(p.bool("check"), p.bool("yes"), &mut a.said()).await.map_err(Failure::plain)
        }
        ref path => Err(Failure::fail(EXIT_GENERIC, format!("aide {}: no such command", path.join(" ")))),
    }
}

/// `aide completion <shell>`: the script cobra makes for it.
fn completion(shell: &str, descriptions: bool) -> String {
    let script = match shell {
        "bash" => include_str!("completion/aide.bash"),
        "zsh" => include_str!("completion/aide.zsh"),
        "fish" => include_str!("completion/aide.fish"),
        _ => include_str!("completion/aide.ps1"),
    };
    if descriptions { script.into() } else { script.replacen(" __complete ", " __completeNoDesc ", 1) }
}
