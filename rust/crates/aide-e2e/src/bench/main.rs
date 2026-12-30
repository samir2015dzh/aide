//! aide-bench load-tests the full Aide path: agent client → relay → E2E
//! tunnel → aided → Codex adapter → coding-agent process (fakecodex). It
//! runs relay and aided as the end-to-end tests do, samples what they and
//! the agent processes use, reads their /metrics and writes a report
//! (docs/perf.md).
//!
//!     cargo run --release -p aide-e2e --bin aide-bench -- -sessions 1000 -concurrency 200 -hold 30s

mod load;
mod opts;
mod procs;
mod report;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aide_e2e::program::{cargo_build, home_env, kill_all, link};
use aide_e2e::*;

use load::Load;
use opts::Opts;
use procs::{Roles, Sampler, Use};

fn main() {
    let o = match Opts::parse(std::env::args().skip(1)) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let state = program::isolate();
    local::spawn(async {
        let _ = tokio::signal::ctrl_c().await;
        kill_all();
        std::process::exit(130);
    });
    let ok = testing::alone("bench", |t| run(t, &o));
    drop(state);
    std::process::exit(!ok as i32);
}

/// What the run measured, for the report.
struct Measured {
    load: Arc<Load>,
    /// How long the load took.
    elapsed: Duration,
    samples: Vec<procs::Sample>,
    /// Memory at moments of the run.
    memory: Vec<(&'static str, procs::ByRole<Use>)>,
    /// Seconds of CPU the load took.
    cpu: procs::ByRole<f64>,
    /// CPU (percent of one core) in the second half of the hold.
    holding: Option<procs::ByRole<f64>>,
    /// From the first archive until no agent process was left; none if some
    /// still were after 30 s.
    reclaimed: Option<Duration>,
    /// /metrics of aided and the relay.
    metrics: [(&'static str, String); 2],
}

/// A folder with the programs to measure: those of -bin-dir, named as built
/// or as a release has them (aided-linux-amd64), else this tree's as a
/// release builds them (scripts/build-programs.sh), but for this system.
fn programs(t: &T, o: &Opts) -> String {
    let dir = t.temp_dir();
    let arch = if cfg!(target_arch = "x86_64") { "amd64" } else { "arm64" };
    let release = format!("-{}-{arch}", if cfg!(target_os = "macos") { "darwin" } else { std::env::consts::OS });
    for (name, package, profile) in [
        ("aide-relay", "aide-relay", "release"),
        ("aided", "aide-daemon", "programs"),
        ("fakecodex", "aide-fakes", "release"),
    ] {
        let named = o
            .bin_dir
            .iter()
            .flat_map(|d| [format!("{name}{EXE}"), format!("{name}{release}{EXE}")].map(|f| join(&[d, &f])));
        let from = named.map(std::path::PathBuf::from).find(|p| p.is_file()).unwrap_or_else(|| {
            let made = cargo_build(&["--profile", profile, "-p", package, "--bin", name]).or_fatal(t, name);
            made.last().cloned().or_fatal(t, name)
        });
        println!("{name}: {}", from.display());
        let from = std::path::absolute(from).or_fatal(t, name);
        link(&from, Path::new(&program(&dir, name))).or_fatal(t, name);
    }
    dir
}

fn run(t: &T, o: &Opts) {
    std::fs::create_dir_all(&o.out).or_fatal(t, &o.out);
    println!("setting up (out: {})…", o.out);
    // A home of their own: no conversations of this computer's to read.
    let home = home_env(&t.temp_dir());
    let bin = Some(programs(t, o));
    let w = OwnerMac::with(t, Setup { bin, no_agent: true, env: home.clone(), ..Setup::default() });

    let fake = [
        format!("AIDE_CODEX_BIN={}", w.program("fakecodex")),
        format!("FAKE_CODEX_TURN_MS={}", o.turn_ms),
        format!("FAKE_CODEX_DELTAS={}", o.deltas),
        format!("FAKE_CODEX_COMMANDS={}", o.commands),
        format!("FAKE_CODEX_OUTPUT_BYTES={}", o.output_bytes),
        format!("FAKE_CODEX_WRITE={}", o.writes),
        format!("FAKE_CODEX_BALLAST_MB={}", o.ballast_mb),
        format!("FAKE_CODEX_MESSAGES={}", o.messages),
    ];
    let env = concat(&home, &fake);
    let data = join(&[&w.tmp, "machine"]);
    let machine = w.login_machine("bench", &data, &env, &[]);
    let debug = format!("127.0.0.1:{}", free_port(t));
    let max = (o.sessions + 10).to_string();
    let mut args = strings(&["run", "--data-dir", &data, "--debug-addr", &debug]);
    args.extend(strings(&["--max-sessions", &max, "--idle-process-ttl", "24h"]));
    if o.no_worktree {
        args.extend(strings(&["--workspace", "none"]));
    }
    let aided = start(t, "aided", &env, &w.program("aided"), &args);
    eventually(t, MINUTE, "the machine online", || w.app().online("bench"));
    w.add_project(&machine, "bench", &git_repo(t, &[("README.md", "# bench\n")]));
    let agents = load::agents(&w, &machine, o.agents);

    let logs = [("relay.log", w.relay()), ("aided.log", aided.clone()), ("owner.log", w.owner())];
    let out = o.out.clone();
    t.cleanup(move || {
        for (file, p) in logs {
            let _ = std::fs::write(join(&[&out, file]), p.output());
        }
    });
    let roles = Roles { relay: w.relay().pid(), aided: aided.pid(), owner: w.owner().pid() };
    println!("aided is process {} (http://{debug}/metrics)", aided.pid());
    println!("relay is process {} (http://{}/metrics)", w.relay().pid(), w.relay_debug);
    println!(
        "{} agents; starting {} sessions, {} at once, {} turn(s)",
        agents.len(),
        o.sessions,
        o.concurrency,
        o.turns
    );

    let mut memory = vec![("before the load", roles.memory())];
    let load = Arc::new(Load::new(o.clone(), agents));
    let samples = Arc::new(Mutex::new(vec![]));
    let stop = Arc::new(AtomicBool::new(false));
    let sampler = {
        let s = Sampler { roles, debug: debug.clone(), data: join(&[&data, "machine"]), load: load.clone() };
        let (samples, stop) = (samples.clone(), stop.clone());
        std::thread::spawn(move || s.run(&samples, &stop))
    };
    std::thread::sleep(millis(1500)); // what they use before the load
    // What each computed since `before`, times a factor.
    let since = |before: &procs::ByRole<f64>, by: f64| -> procs::ByRole<f64> {
        roles.cpu().iter().map(|(role, now)| (*role, (now - before[role]).max(0.) * by)).collect()
    };
    let before = roles.cpu();
    let elapsed = block(load.clone().run());
    let cpu = since(&before, 1.);
    println!("load done in {elapsed:.3?}: {}", load.outcome());

    let mut holding = None;
    let mut reclaimed = None;
    if o.hold.is_zero() {
        std::thread::sleep(secs(2));
    } else {
        println!("holding the sessions for {:?}…", o.hold);
        std::thread::sleep(o.hold / 2);
        let (began, before) = (Instant::now(), roles.cpu());
        std::thread::sleep(o.hold / 2);
        holding = Some(since(&before, 100. / began.elapsed().as_secs_f64()));
        memory.push(("holding", roles.memory()));
        let began = Instant::now();
        block(load.clone().archive_all());
        println!("archived all in {:.3?}", began.elapsed());
        let gone = || {
            std::thread::sleep(millis(100));
            roles.agents() == 0
        };
        reclaimed = took(secs(30), gone).map(|_| began.elapsed());
        std::thread::sleep(secs(1));
    }
    memory.push(("after it", roles.memory()));
    let metrics = [("aided", &debug), ("relay", &w.relay_debug)];
    let metrics = metrics.map(|(name, addr)| (name, http_get(addr, "/metrics").map(|r| r.1).unwrap_or_default()));
    stop.store(true, Ordering::SeqCst);
    testing::join(sampler);
    let samples = std::mem::take(&mut *samples.lock().unwrap());

    let m = Measured { load, elapsed, samples, memory, cpu, holding, reclaimed, metrics };
    let report = report::write(o, &m);
    for (name, text) in &m.metrics {
        write(t, &join(&[&o.out, &format!("{name}.metrics.txt")]), text);
    }
    write(t, &join(&[&o.out, "samples.json"]), serde_json::to_string_pretty(&m.samples).unwrap());
    write(t, &join(&[&o.out, "report.md"]), &report);
    println!("{report}");
}
