//! The command line, as Go's flag package reads it.

use std::time::Duration;

use aide_e2e::join;
use aide_e2e::program::repo_root;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Opts {
    pub sessions: usize,
    pub concurrency: usize,
    pub agents: usize,
    pub turns: usize,
    pub hold: Duration,
    pub turn_ms: u64,
    pub deltas: usize,
    pub commands: usize,
    pub output_bytes: usize,
    pub writes: usize,
    pub ballast_mb: usize,
    pub messages: usize,
    pub watchers: usize,
    pub no_worktree: bool,
    pub bin_dir: Option<String>,
    pub out: String,
    pub label: String,
}

const USAGE: &str = "usage: aide-bench [flags]
  -sessions 200      sessions to start
  -concurrency 50    sessions being started/awaited at once
  -agents 0          agent identities (0 = auto)
  -turns 1           turns per session
  -hold 0s           keep all sessions (and their agent processes) alive this
                     long after the load, then archive them
  -turn-ms 200       fake agent turn duration
  -deltas 20         fake agent streamed deltas per turn
  -commands 2        fake agent commands per turn
  -output-bytes 512  fake agent output per command
  -writes 1          fake agent files written per turn
  -ballast-mb 0      fake agent resident memory
  -messages 0        agent messages per turn, between the commands
  -watchers 0        extra event-stream subscribers per session, following its
                     first turn (like the app watching progress)
  -no-worktree       run sessions without git worktrees (measures the daemon
                     itself)
  -bin-dir DIR       measure the aide-relay, aided and fakecodex of this folder
                     (a release's names do too); those it has not are built
  -out DIR           report directory (default bench-results/<time>)
  -label NAME        label for this run";

impl Opts {
    pub fn parse(args: impl Iterator<Item = String>) -> Result<Opts, String> {
        let mut o = Opts {
            sessions: 200,
            concurrency: 50,
            turns: 1,
            turn_ms: 200,
            deltas: 20,
            commands: 2,
            output_bytes: 512,
            writes: 1,
            ..Opts::default()
        };
        let mut args = args;
        while let Some(a) = args.next() {
            let (flag, value) = match a.split_once('=') {
                Some((f, v)) => (f, Some(v.to_string())),
                None => (a.as_str(), None),
            };
            let flag = flag.strip_prefix("--").or(flag.strip_prefix('-')).unwrap_or("");
            if flag == "no-worktree" {
                o.no_worktree = value.is_none_or(|v| v == "true");
                continue;
            }
            let count = match flag {
                "sessions" => &mut o.sessions,
                "concurrency" => &mut o.concurrency,
                "agents" => &mut o.agents,
                "turns" => &mut o.turns,
                "deltas" => &mut o.deltas,
                "commands" => &mut o.commands,
                "output-bytes" => &mut o.output_bytes,
                "writes" => &mut o.writes,
                "ballast-mb" => &mut o.ballast_mb,
                "messages" => &mut o.messages,
                "watchers" => &mut o.watchers,
                "turn-ms" | "hold" | "bin-dir" | "out" | "label" => &mut 0,
                _ => return Err(format!("unknown flag {a}\n{USAGE}")),
            };
            let value = value.or_else(|| args.next()).ok_or(format!("{a} needs a value"))?;
            let bad = |e: String| format!("{a} {value}: {e}");
            match flag {
                "turn-ms" => o.turn_ms = value.parse().map_err(|e| bad(format!("{e}")))?,
                "hold" => {
                    let d = aide_cli::godur::parse(&value).map_err(bad)?;
                    o.hold = Duration::from_nanos(d.max(0) as u64);
                }
                "bin-dir" => o.bin_dir = Some(value),
                "out" => o.out = value,
                "label" => o.label = value,
                _ => *count = value.parse().map_err(|e| bad(format!("{e}")))?,
            }
        }
        o.concurrency = o.concurrency.max(1);
        if o.agents == 0 {
            o.agents = (o.concurrency / 200 + 1).max(2);
        }
        if o.out.is_empty() {
            let now = jiff::Timestamp::now().strftime("%Y%m%d-%H%M%S");
            let label = if o.label.is_empty() { String::new() } else { format!("-{}", o.label) };
            o.out = join(&[&repo_root().to_string_lossy(), "bench-results", &format!("{now}{label}")]);
        }
        Ok(o)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags() {
        let of = |a: &[&str]| Opts::parse(a.iter().map(|s| s.to_string()));
        let o =
            of(&["-sessions", "1000", "--concurrency=450", "-hold", "1m30s", "-no-worktree", "-label", "x"]).unwrap();
        assert_eq!((o.sessions, o.concurrency, o.agents, o.turn_ms), (1000, 450, 3, 200));
        assert!(o.no_worktree && o.hold == Duration::from_secs(90) && o.out.ends_with("-x"), "{o:?}");
        for bad in [&["-nope", "1"][..], &["-sessions"], &["-sessions", "x"], &["-hold", "3"], &["sessions", "3"]] {
            assert!(of(bad).is_err(), "{bad:?}");
        }
    }
}
