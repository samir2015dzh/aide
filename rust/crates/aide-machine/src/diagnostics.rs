//! `diagnostics.go`: this machine described for a person to send when
//! something does not work.

use std::fmt::Write as _;
use std::time::SystemTime;

use aide_proc::shellenv;
use aide_provider::{Problem, claude};
use jiff::{Zoned, tz::TimeZone};

use crate::Machine;

fn problem_name(p: Problem) -> &'static str {
    match p {
        Problem::AppWithoutCli => "app without its CLI",
        Problem::NoProcesses => "cannot run (out of processes)",
        Problem::TimedOut => "cannot run (timed out)",
        Problem::MissingRuntime => "cannot run (runtime missing)",
        _ => "cannot run",
    }
}

fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / f64::from(1u32 << 30))
}

/// t in this machine's own time zone.
fn local(t: SystemTime) -> Zoned {
    jiff::Timestamp::try_from(t).unwrap_or_default().to_zoned(TimeZone::system())
}

impl Machine {
    /// `Diagnostics`: version, health, the PATH agents are looked for on
    /// and what each coding agent's last check found. It starts no process.
    pub(crate) fn diagnostics(&self) -> String {
        let mut b = String::new();
        let _ = writeln!(
            b,
            "Aide {} · {} · machine {} ({})",
            aide_cli::VERSION,
            crate::checks::platform(),
            aide_base::goquote::quote(&self.name()),
            self.machine_id
        );
        let _ = writeln!(b, "time         {}", local(SystemTime::now()).strftime("%Y-%m-%d %H:%M:%S %z"));
        let relay = if self.connected() { "connected" } else { "not connected" };
        let _ = writeln!(b, "relay        {relay}, {}", self.relay_url());

        b.push_str("\nhealth\n");
        let _ = match crate::health::user_processes() {
            Err(e) => writeln!(b, "  processes  unknown: {e}"),
            Ok(pc) if pc.culprit_count > 0 => writeln!(
                b,
                "  processes  {} / {} · {} ended, not reaped, under {}",
                pc.used, pc.limit, pc.culprit_count, pc.culprit
            ),
            Ok(pc) => writeln!(b, "  processes  {} / {}", pc.used, pc.limit),
        };
        if let Some((free, size)) = crate::health::disk_space(&self.cfg.data_dir) {
            let _ = writeln!(b, "  disk       {} free of {} ({})", gb(free), gb(size), self.cfg.data_dir.display());
        }
        if let Some((open, limit)) = crate::health::open_files() {
            let _ = writeln!(b, "  open files {open} / {limit}");
        }
        let why = shellenv::last_problem();
        let _ = if why.is_empty() {
            writeln!(b, "  shell PATH read from {}", shellenv::source())
        } else {
            writeln!(b, "  shell PATH {why}")
        };
        let _ = writeln!(b, "\nPATH\n  {}", shellenv::path());

        let c = self.mu.lock().unwrap();
        let _ = match c.checked {
            None => writeln!(b, "\ncoding agents (not checked yet)"),
            Some(at) => writeln!(b, "\ncoding agents (checked {})", local(at).strftime("%H:%M:%S")),
        };
        for name in crate::machine::agent_names() {
            let _ = match c.infos.get(&name) {
                None => writeln!(b, "  {name:<10} not checked"),
                Some(i) if i.available => {
                    let login = if i.logged_in {
                        "signed in"
                    } else if i.login_unconfirmed {
                        "sign-in unconfirmed"
                    } else {
                        "not signed in"
                    };
                    writeln!(b, "  {name:<10} {} · {login} · {}", i.version, i.binary)
                }
                Some(i) if i.problem == Problem::NotFound => writeln!(b, "  {name:<10} not found"),
                Some(i)
                    if i.problem == Problem::AppWithoutCli && name == "claude" && i.detail == claude::WINDOWS_APP =>
                {
                    writeln!(
                        b,
                        "  {name:<10} app without its CLI · the Claude app has not fetched Claude Code yet: open its Code page once"
                    )
                }
                Some(i) => writeln!(b, "  {name:<10} {} · {}: {}", problem_name(i.problem), i.binary, i.detail),
            };
        }
        b
    }
}

#[cfg(test)]
mod tests {
    /// Every coding agent is named, and a machine never checked says so;
    /// once checked, what each check found (Go has no test of it).
    #[tokio::test]
    async fn says_what_each_check_found() {
        let (_dir, n) = crate::machine::test_machine();
        let text = n.diagnostics();
        assert!(text.starts_with(&format!("Aide {} · ", aide_cli::VERSION)), "{text}");
        assert!(text.contains("\nrelay        not connected, \n\nhealth\n  processes  "), "{text}");
        assert!(text.contains("\n\ncoding agents (not checked yet)\n  claude     not checked\n"), "{text}");
        assert!(text.ends_with("  antigravity not checked\n"), "{text}");
        {
            let mut c = n.mu.lock().unwrap();
            c.checked = Some(std::time::SystemTime::now());
            let info = |f: &dyn Fn(&mut aide_provider::Info)| {
                let mut i = aide_provider::Info::default();
                f(&mut i);
                i
            };
            c.infos.insert(
                "claude".into(),
                info(&|i| {
                    (i.available, i.logged_in) = (true, true);
                    (i.version, i.binary) = ("2.1.0".into(), "/bin/claude".into());
                }),
            );
            c.infos.insert("codex".into(), info(&|i| i.problem = aide_provider::Problem::NotFound));
            c.infos.insert(
                "pi".into(),
                info(&|i| {
                    i.problem = aide_provider::Problem::TimedOut;
                    (i.binary, i.detail) = ("/bin/pi".into(), "no answer".into());
                }),
            );
        }
        let text = n.diagnostics();
        for want in [
            "\ncoding agents (checked ",
            "\n  claude     2.1.0 · signed in · /bin/claude\n",
            "\n  codex      not found\n",
            "\n  pi         cannot run (timed out) · /bin/pi: no answer\n",
        ] {
            assert!(text.contains(want), "{want:?} in {text}");
        }
    }
}
