//! aided, the Aide daemon, in Rust (工单 #320 M1.7; cmd/aided): it runs an
//! execution machine (the machine role) and, behind the Aide app, the owner
//! role, with the commands that set them up. The same flags, texts, exit
//! codes and files as the Go aided.
#![cfg_attr(feature = "windowless", windows_subsystem = "windows")]

mod config;
mod dshbridge;
mod erase;
mod localcall;
mod logfile;
mod project;
mod terminal;
mod update;
mod yaml;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use aide_cli::cobra::{self, Args, Cmd, Ctx, Fail, Flag};
use aide_machine::{Check, CheckAgent, Config, Machine, Providers, control_request};
use aide_provider::Provider;
use aide_sys::{resident, service};
use aide_update::Updates;
use tokio_util::sync::CancellationToken;

use logfile::{log_hint, logger, open_log_file};

/// The runtime every command's async work runs on.
pub fn rt() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("a tokio runtime"))
}

/// `--data-dir`.
pub fn data_dir(ctx: &Ctx) -> PathBuf {
    PathBuf::from(ctx.str("data-dir"))
}

/// `<data>/machine`, aided login's own machine.
pub fn machine_dir(ctx: &Ctx) -> PathBuf {
    data_dir(ctx).join("machine")
}

/// `providers`: the coding agents; AIDE_FAKE_PROVIDERS=1 replaces them
/// with a scripted fake, besides the ACP agents given a program (tests
/// only; it can only be set locally).
///
/// They log to log; DSH's comes with the machine's Native (M5.3: whether a
/// DSH session runs in DSH Desktop).
pub fn providers(native: Option<Arc<aide_machine::dshnative::DshNative>>, log: aide_machine::Log) -> Providers {
    let path = aide_proc::shellenv::path();
    let mut ps: Providers = BTreeMap::new();
    let claude = aide_provider::claude::Provider { log: Some(log), ..Default::default() };
    ps.insert("codex".into(), Arc::new(aide_provider::codex::Provider::default()));
    ps.insert("pi".into(), Arc::new(aide_provider::pi::Provider::default()));
    ps.insert("omp".into(), Arc::new(aide_provider::omp::Provider::default()));
    ps.insert("zcode".into(), Arc::new(aide_provider::zcode::Provider::default()));
    for p in aide_provider::acp::providers("") {
        ps.insert(p.name(), Arc::new(p));
    }
    let b = aide_base::brandenv::get("CODEX_BIN");
    if !b.is_empty() {
        ps.insert(
            "codex".into(),
            Arc::new(aide_provider::codex::Provider { path_env: path.clone(), binary: b, ..Default::default() }),
        );
    }
    let b = aide_base::brandenv::get("CLAUDE_BIN");
    ps.insert(
        "claude".into(),
        Arc::new(match b.is_empty() {
            true => claude,
            false => aide_provider::claude::Provider { path_env: path.clone(), binary: b, ..claude },
        }),
    );
    if std::env::var("AIDE_FAKE_PROVIDERS").as_deref() == Ok("1") {
        ps = BTreeMap::new();
        ps.insert("claude".into(), Arc::new(aide_provider::fake::Provider));
        ps.insert("codex".into(), Arc::new(aide_provider::fake::Provider));
    }
    for a in aide_provider::acp::AGENTS.iter() {
        let b = aide_base::brandenv::get(&format!("{}_BIN", a.name.to_uppercase()));
        if !b.is_empty() {
            let mut p = aide_provider::acp::Provider::new(a.clone(), &path);
            p.binary = b;
            if a.name == "deepseek"
                && let Some(h) = &native
            {
                p.native = Some(h.clone());
            }
            ps.insert(a.name.clone(), Arc::new(p));
        }
    }
    ps
}

/// `machineConfig`: the machine's, with `run`'s limits where they were given.
pub fn machine_config(ctx: &Ctx) -> Config {
    let mut lim = aide_machine::Limits::default_limits();
    let max = ctx.int("max-sessions");
    if max > 0 {
        lim.max_concurrent = max as usize;
    }
    let ttl = ctx.dur("idle-process-ttl");
    if !ttl.is_zero() {
        lim.idle_process_ttl = ttl;
    }
    for (flag, dst) in [
        ("idle-timeout", &mut lim.idle_timeout),
        ("tool-timeout", &mut lim.tool_timeout),
        ("turn-timeout", &mut lim.turn_timeout),
        ("retry-delay", &mut lim.retry_delay),
    ] {
        if ctx.changed(flag) {
            *dst = ctx.dur(flag);
        }
    }
    let native = aide_machine::dshnative::DshNative::new();
    let log = logger(ctx.bool("verbose"));
    let mut workspace = ctx.str("workspace");
    if workspace.is_empty() {
        workspace = "git".into();
    }
    Config {
        data_dir: machine_dir(ctx),
        log: Some(log.clone()),
        providers: providers(Some(native.clone()), log),
        dsh_native: Some(native),
        limits: lim,
        workspace_mode: workspace,
        claude_usage: std::env::var("AIDE_NO_CLAUDE_USAGE").as_deref() != Ok("1"),
        model_catalog_sync: std::env::var("AIDE_NO_MODEL_CATALOG_SYNC").as_deref() != Ok("1"),
        ..Default::default()
    }
}

/// `openMachine`.
pub fn open_machine(ctx: &Ctx) -> Result<Arc<Machine>, Fail> {
    Machine::open(machine_config(ctx)).map_err(|e| project::go(&e))
}

/// `machineDirs`: where this user's machines keep their data: aided
/// login's own first, then the app's machine in the current owner profile,
/// then in the other profiles.
pub fn machine_dirs(data_dir: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![data_dir.join("machine")];
    let owner = data_dir.join("owner");
    if let Ok(cur) = std::fs::read_to_string(owner.join("current")) {
        let id = cur.trim();
        if !id.is_empty() && !id.contains(['/', '\\']) {
            dirs.push(owner.join("profiles").join(id).join("machine"));
        }
    }
    let mut others: Vec<PathBuf> = std::fs::read_dir(owner.join("profiles"))
        .map(|d| d.flatten().map(|e| e.path().join("machine")).filter(|p| p.exists()).collect())
        .unwrap_or_default();
    others.sort();
    for d in others {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs
}

/// The machine's check, opened (and closed).
async fn check_of(n: Arc<Machine>) -> Check {
    let c = n.check().await;
    n.close();
    c
}

/// `machineCheck`: asks the running machine how it is (it holds the data
/// directory), or opens it when it isn't running; and whether one runs.
pub async fn machine_check(
    data_dir: &Path,
    open: &(dyn Fn() -> Result<Arc<Machine>, String> + Sync),
) -> Result<(Check, bool), String> {
    for dir in machine_dirs(data_dir) {
        match control_request(&dir, "GET", "/check", Vec::new()).await {
            Ok(Some(out)) => return serde_json::from_slice(&out).map(|c| (c, true)).map_err(|e| e.to_string()),
            Err(e) => return Err(aide_machine::go_text(&e)),
            Ok(None) => {}
        }
    }
    let n = open()?;
    Ok((check_of(n).await, false))
}

/// `machineReport`: machineCheck for what status and doctor show: when the
/// top record is not logged in, the profiles' machines are opened too, the
/// current one first, and the first logged in is the one reported.
async fn machine_report(ctx: &Ctx) -> Result<(Check, bool), String> {
    let data = data_dir(ctx);
    let open = || Machine::open(machine_config(ctx)).map_err(|e| aide_machine::go_text(&e));
    let r = machine_check(&data, &open).await;
    if let Ok((c, running)) = &r
        && (*running || c.paired)
    {
        return r;
    }
    for dir in machine_dirs(&data).into_iter().skip(1) {
        if std::fs::metadata(aide_machine::key_path(&dir)).is_err() {
            continue; // never a machine: opening it would make one
        }
        let cfg = Config { data_dir: dir, ..machine_config(ctx) };
        let Ok(n) = Machine::open(cfg) else { continue }; // in use by a process that does not answer
        if n.paired() {
            return Ok((check_of(n).await, false));
        }
        n.close();
    }
    r
}

/// `serviceCheck`: the check of the aided that just started, once it
/// listens.
async fn service_check(data_dir: &Path) -> Option<Check> {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        match control_request(&data_dir.join("machine"), "GET", "/check", Vec::new()).await {
            Ok(Some(out)) => return serde_json::from_slice(&out).ok(),
            Err(_) => return None,
            Ok(None) => tokio::time::sleep(Duration::from_millis(300)).await,
        }
    }
    None
}

/// `installPages`: where the coding agents Aide checks are installed from.
fn install_page(name: &str) -> &'static str {
    match name {
        "claude" => "https://github.com/anthropics/claude-code",
        "codex" => "https://github.com/openai/codex",
        "antigravity" => "https://github.com/agentclientprotocol/registry/blob/main/antigravity-acp/agent.json",
        _ => "",
    }
}

/// `report`: an agent's line; whether it is ready.
fn report(name: &str, i: &CheckAgent) -> bool {
    if !i.available {
        println!("  {name:<10} not installed: {}", install_page(name));
        false
    } else if !i.logged_in && i.login_unconfirmed {
        println!("  {name:<10} {}, sign-in not confirmed: it did not say → `aided doctor` checks again", i.version);
        false
    } else if !i.logged_in {
        let command = if name == "antigravity" { "aide agent login antigravity" } else { name };
        println!(
            "  {name:<10} {}, NOT SIGNED IN → run `{command}` once as this user (on a server it prints a link to open on any device)",
            i.version
        );
        false
    } else {
        println!("  {name:<10} {}, signed in", i.version);
        true
    }
}

fn agent_of(i: &aide_provider::Info) -> CheckAgent {
    CheckAgent {
        name: i.name.clone(),
        available: i.available,
        binary: i.binary.clone(),
        version: i.version.clone(),
        logged_in: i.logged_in,
        login_unconfirmed: i.login_unconfirmed,
    }
}

/// `serviceLine`: the background service's state (by_hand: an aided runs
/// here outside it), and whether it is fine.
fn service_line(data_dir: &Path, by_hand: bool) -> bool {
    let log = data_dir.join("logs").join("aided.log").to_string_lossy().into_owned();
    let when = if cfg!(target_os = "linux") { "at boot" } else { "at login" };
    if service::running() && service::at_boot() {
        println!("service      running, starts {when} · log: {}", log_hint(&log, true));
        true
    } else if service::running() {
        println!("service      running, but NOT {when} → run: aided service install · log: {}", log_hint(&log, true));
        false
    } else if service::installed() {
        let mut why = service::not_running_why();
        if !why.is_empty() {
            why = format!(" ({why})");
        }
        println!(
            "service      installed, NOT RUNNING{why} → run: aided service restart · log: {}",
            log_hint(&log, false)
        );
        false
    } else if by_hand {
        println!("service      not installed; aided runs by hand → to start it {when}: aided service install");
        false
    } else {
        println!("service      not installed → run: aided service install");
        false
    }
}

fn exe() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Cancelled on SIGINT or SIGTERM (signal.NotifyContext).
fn signalled() -> CancellationToken {
    let t = CancellationToken::new();
    let c = t.clone();
    rt().spawn(async move {
        #[cfg(unix)]
        {
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
        c.cancel();
    });
    t
}

/// `eraseMachine`: erases a machine whose owner erased everything, and
/// takes its service away, so that it waits to be logged in as a newly
/// installed one does.
fn erase_machine(data_dir: &Path, cfg: &Config) -> Result<(), Fail> {
    if let Err(e) = aide_machine::erase_her(cfg.clone()) {
        eprintln!("warning: Her's data stays: {}", aide_machine::go_text(&e));
    }
    let kept = erase::erase_here(data_dir, cfg).map_err(Fail::Msg)?;
    eprintln!(
        "The owner erased everything: Aide's data on this machine is erased. Log it in again with `aided login <server>`."
    );
    for wt in kept {
        eprintln!("Kept, with uncommitted changes: {wt}");
    }
    if service::installed_for(&data_dir.to_string_lossy()) {
        service::uninstall()?;
    }
    Ok(())
}

/// `spawnHelpers`: how many spawn helper processes run.
#[cfg(unix)]
fn spawn_helpers() -> usize {
    std::thread::available_parallelism().map(|n| n.get() / 2).unwrap_or(1).max(2)
}

/// `savePower`: power saving while nothing runs and no window looks
/// (Windows, docs/resident.md §2), until what it returns is dropped.
fn save_power(busy: impl Fn() -> usize + Send + Sync + 'static) -> impl Drop {
    struct Saving(Arc<resident::Saver>, Option<std::thread::JoinHandle<()>>);
    impl Drop for Saving {
        fn drop(&mut self) {
            self.0.stop();
            let _ = self.1.take().map(|t| t.join());
        }
    }
    resident::set_group_pids(Box::new(aide_provider::group_pids));
    // No process of Her's to throttle with aided: Aide no longer has her.
    let saver = resident::Saver::new(Arc::new(logfile::SysLog), Box::new(busy), Box::new(|| 0));
    let s = saver.clone();
    let t = std::thread::Builder::new().name("power".into()).spawn(move || s.run());
    Saving(saver, t.ok())
}

fn run(ctx: &mut Ctx) -> Result<(), Fail> {
    let data = data_dir(ctx);
    let data_s = data.to_string_lossy().into_owned();
    let verbose = ctx.bool("verbose");
    if ctx.bool("supervise") {
        // The Windows service: the daemon is a child of this process.
        let args: Vec<String> = std::env::args().skip(1).filter(|a| a != "--supervise").collect();
        let r = service::supervise(&data_s, &exe(), &args);
        open_log_file(&data);
        let log = logger(verbose);
        match &r {
            Err(e) => log("WARN", "supervisor stopped", &[("err", e.to_string())]),
            Ok(()) => log("INFO", "supervisor stopped: the daemon stopped cleanly", &[]),
        }
        return r.map_err(Fail::from);
    }
    let stop = signalled();
    open_log_file(&data);
    let log = logger(verbose);
    let n = aide_proc::rlimit::raise_nofile();
    if n > 0 {
        log("INFO", "open file limit", &[("soft", n.to_string())]);
    }
    // Each agent within a memory limit of its own (Linux, 工单 #249).
    match service::delegate_memory(&data_s) {
        (_, Some(e)) => log("WARN", "adding Delegate=memory to the service's unit", &[("err", e.to_string())]),
        (true, None) => log(
            "INFO",
            "the service's unit now delegates memory: the agents' memory guard comes on at its next start",
            &[],
        ),
        _ => {}
    }
    aide_sys::memguard::setup(Arc::new(logfile::SysLog));
    let updates = Arc::new(Updates::new(&data, aide_cli::VERSION, Some(log.clone())));
    let supervised = service::supervised(&data_s);
    // A background update's version that never connected is undone here,
    // before anything that could fail as it starts (工单 #162).
    if supervised && rt().block_on(updates.starting()) {
        return Ok(()); // its service starts the programs from before
    }
    match service::reload_old_job(&data_s) {
        (_, Some(e)) => log("WARN", "updating the service's launchd job", &[("err", e.to_string())]),
        (true, None) => {
            log("INFO", "launchd is loading the service's updated job", &[]);
            let waited = rt().block_on(async {
                tokio::select! {
                    _ = stop.cancelled() => true,
                    _ = tokio::time::sleep(Duration::from_secs(60)) => false,
                }
            });
            if waited {
                return Ok(());
            }
            log("WARN", "launchd did not load the service's updated job; it applies at the next login", &[]);
        }
        _ => {}
    }
    #[cfg(unix)]
    let _helpers = if aide_proc::spawn::SUPPORTED {
        // Spawning from small helpers keeps agent start cost flat as this
        // process accumulates descriptors.
        let mut hs = Vec::new();
        for _ in 0..spawn_helpers() {
            match aide_proc::spawn::Helper::start_helper(&exe(), &["spawn-helper"]) {
                Ok(h) => hs.push(Arc::new(h)),
                Err(e) => {
                    log("WARN", "spawn helper unavailable", &[("err", e.to_string())]);
                    break;
                }
            }
        }
        aide_provider::use_spawn_helpers(hs.clone());
        hs
    } else {
        Vec::new()
    };
    let debug = ctx.str("debug-addr");
    if !debug.is_empty() {
        aide_machine::metrics();
        aide_owner::metrics();
        let log = log.clone();
        rt().spawn(async move {
            let e = aide_peer::debug::serve(&debug).await;
            log("WARN", "debug server stopped", &[("err", e)]);
        });
    }
    if ctx.bool("owner") {
        // The app's own machine updates with the app; one run by hand, by
        // hand.
        let mut mcfg = machine_config(ctx);
        mcfg.updater = Some(Arc::new(update::Remote::new(updates.clone(), false, || {})));
        let no_machine = ctx.bool("no-machine");
        let ocfg = aide_owner::Config {
            data_dir: data.join("owner"),
            log: log.clone(),
            no_local_machine: no_machine,
            connector: aide_peer::Connector::Network,
            machine: Some(Arc::new(aide_machine::Host { base: mcfg })),
        };
        let r = rt().block_on(async move {
            let o = aide_owner::Device::open(ocfg).map_err(|e| aide_machine::go_text(&e))?;
            let device = o.clone();
            let _saving = save_power(move || device.busy());
            let mut socket = ctx.str("socket");
            if socket.is_empty() {
                socket = aide_base::paths::local_api(&data_s);
            }
            if no_machine {
                // A Linux trusted device: no machine link to wait for.
                update::auto(&updates, supervised, &stop, || 0, || true);
            }
            log("INFO", "serving local API", &[("socket", socket.clone())]);
            // serveUntilStopped: the owner role's run stops this
            // computer's machine.
            let running = {
                let (o, stop) = (o.clone(), stop.clone());
                tokio::spawn(async move { o.run(stop).await })
            };
            let served = o.serve_local(stop.clone(), &socket).await;
            stop.cancel();
            let _ = running.await;
            o.close();
            served.map_err(|e| e.to_string())
        });
        return r.map_err(Fail::Msg);
    }
    let mut cfg = machine_config(ctx);
    cfg.self_erase = true;
    cfg.update_failed = updates.failed();
    // Updating from the owner's devices (工单 #250): as the background
    // updater, aided exits for its service to start the new version.
    let restart = stop.clone();
    cfg.updater = Some(Arc::new(update::Remote::new(updates.clone(), supervised, move || restart.cancel())));
    let n = Machine::open(cfg.clone()).map_err(|e| project::go(&e))?;
    let r = rt().block_on(async {
        let (busy, link) = (n.clone(), n.clone());
        update::auto(&updates, supervised, &stop, move || busy.busy(), move || link.connected());
        let device = n.clone();
        let _saving = save_power(move || device.busy());
        let r = n.run(stop.clone()).await;
        n.shutdown().await;
        r
    });
    match r {
        Err(e) if aide_machine::text(&e) == aide_machine::ERR_ERASED => erase_machine(&data, &cfg),
        Err(e) => Err(project::go(&e)),
        Ok(()) => Ok(()),
    }
}

fn read_stdin_line() -> Result<String, Fail> {
    let mut l = String::new();
    let n = std::io::stdin().read_line(&mut l);
    match n {
        Err(e) if l.is_empty() => Err(Fail::Msg(format!("reading the password from stdin: {e}"))),
        Ok(0) => Err(Fail::Msg("reading the password from stdin: EOF".into())),
        _ => Ok(l.trim_end_matches(['\r', '\n']).to_string()),
    }
}

fn install_service(data: &Path, args: &[String]) -> Result<(), service::Error> {
    service::install(&exe(), &data.to_string_lossy(), &data.join("logs").to_string_lossy(), args)
}

fn login(ctx: &mut Ctx) -> Result<(), Fail> {
    let data = data_dir(ctx);
    let arg = ctx.args.first().cloned().unwrap_or_default();
    let address = aide_base::connaddr::server(&arg);
    let no_service = ctx.bool("no-service");
    let version = aide_cli::VERSION;
    // Run again on a machine logged in whose owner is still there (the
    // install command, updating): start the service on this program.
    let open = || Machine::open(machine_config(ctx)).map_err(|e| aide_machine::go_text(&e));
    let r = rt().block_on(async {
        match machine_check(&data, &open).await {
            Ok((c, running))
                if c.paired
                    && !aide_machine::owner_gone(&aide_peer::Connector::Network, &c.relay_url, &c.owner_id).await =>
            {
                Some((c, running))
            }
            _ => None,
        }
    });
    if let Some((c, running)) = r {
        println!("This machine is already logged in as {:?}.", c.name);
        if service::running() {
            service::restart()?;
            println!("✓ The service restarted on Aide {version}");
        } else if running {
            println!("aided runs by hand here: restart it to use Aide {version}");
        } else if !no_service {
            match install_service(&data, &[]) {
                Err(e) if e.is_no_systemd() => println!("No background service: {e}"),
                Err(e) => return Err(e.into()),
                Ok(()) => println!("✓ Background service on, Aide {version}"),
            }
        }
        return Ok(());
    }
    // Not logged in yet (or its owner is gone): logging in needs the
    // person's own server, typed; there is no default to fall to.
    if address.is_empty() {
        return Err(Fail::Msg(aide_base::connaddr::ERR_NO_SERVER.into()));
    }
    let mut account = ctx.str("account");
    if account.is_empty() {
        account = aide_base::brandenv::get("ACCOUNT");
    }
    let mut password = aide_base::brandenv::get("PASSWORD");
    if ctx.bool("password-stdin") {
        password = read_stdin_line()?;
    }
    if account.is_empty() || password.is_empty() {
        let t = terminal::new_terminal().map_err(|e| {
            Fail::Msg(format!("{e}: give --account and the password (--password-stdin or $AIDE_PASSWORD)"))
        })?;
        if account.is_empty() {
            account = t.line("Account: ").map_err(Fail::Msg)?;
        }
        if password.is_empty() {
            password = t.secret("Password: ").map_err(Fail::Msg)?;
        }
    }
    let mut opened = open();
    let mut restart = false;
    if opened.is_err() && service::installed() {
        // Logging in again (e.g. after the owner erased everything): the
        // running service holds the data directory.
        println!("Stopping the background service to log this machine in…");
        if service::uninstall().is_ok() {
            restart = true;
            opened = open();
        }
    }
    let n = opened.map_err(Fail::Msg)?;
    let name = ctx.str("name");
    let infos = rt().block_on(async {
        let mut out = std::io::stdout();
        if let Err(e) = n.log_in(&address, &account, &password, &name, &mut out).await {
            n.close();
            return Err(project::go(&e));
        }
        let infos = n.discover_all().await;
        n.close();
        Ok(infos)
    })?;
    let mut no_service_why: Option<service::Error> = None; // said last, where it is seen
    let (mut pid, mut up) = (0u32, false);
    if !no_service || restart {
        match install_service(&data, &[]) {
            Err(e) => {
                // Online now all the same, until the computer restarts.
                match service::run_in_background(&exe(), &data.to_string_lossy()) {
                    Ok(p) => {
                        pid = p;
                        up = true;
                    }
                    Err(e2) => eprintln!("Could not start aided in the background either: {e2}"),
                }
                no_service_why = Some(e);
            }
            Ok(()) if cfg!(target_os = "linux") => {
                println!("✓ Background service on: starts with the server, keeps running after you log out");
                up = true;
            }
            Ok(()) => {
                println!("✓ Background service on");
                up = true;
            }
        }
    }
    // The agents as the running aided finds them, in its own environment,
    // which may lack what this terminal has.
    let local: BTreeMap<String, CheckAgent> = infos.iter().map(|(k, i)| (k.clone(), agent_of(i))).collect();
    let mut agents = local.clone();
    let mut from_service = false;
    if up && let Some(c) = rt().block_on(service_check(&data)) {
        agents = c.agents;
        from_service = true;
    }
    println!("\nCoding agents");
    let mut ready = false;
    for name in ["claude", "codex"] {
        let i = agents.get(name).cloned().unwrap_or_default();
        if from_service && local.get(name).is_some_and(|l| l.logged_in) && i.available && !i.logged_in {
            println!(
                "  {name:<10} {}, signed in in this terminal but NOT for aided → export what signs it in from ~/.profile, then run `aided service restart`",
                i.version
            );
            continue;
        }
        ready = report(name, &i) || ready;
    }
    for a in aide_provider::acp::AGENTS.iter() {
        if let Some(i) = agents.get(&a.name).filter(|i| i.available) {
            println!("  {:<10} {}, sign-in not checked", a.name, i.version);
        }
    }
    if !ready {
        println!("  Install one as this user and sign in once (run `claude`); `aided doctor` checks again.");
    }
    println!("\nNext\n  add a project   aided project add ~/code/app   (or in the Aide app)");
    println!(
        "  check it all    aided doctor\n  its log         {}\n  every command   aided --help",
        log_hint(&data.join("logs").join("aided.log").to_string_lossy(), true)
    );
    if let Some(e) = no_service_why {
        let (why, fix) = if e.is_no_systemd() {
            (
                "this system has no systemd for this user (a container, or WSL)".to_string(),
                "make `aided run` the container's command, or start it at boot yourself",
            )
        } else {
            (e.to_string(), "fix that, then run `aided service install`")
        };
        eprintln!("\n⚠ No background service: {why}");
        if !up {
            return Err(Fail::Msg(format!("aided is not running: this machine is offline; {fix}, or run `aided run`")));
        }
        eprintln!("  aided runs now (pid {pid}), but won't start again after a restart: {fix}");
    }
    Ok(())
}

fn doctor(ctx: &mut Ctx) -> Result<(), Fail> {
    use aide_proto::aide::local::v1::{GetDiagnosticsRequest, GetDiagnosticsResponse};
    let data = data_dir(ctx);
    // The app's aided holds the machine: ask it.
    let sock = aide_base::paths::local_api(&data.to_string_lossy());
    if std::fs::metadata(&sock).is_ok() {
        let r: Result<GetDiagnosticsResponse, String> = rt().block_on(localcall::call(
            &sock,
            "GetDiagnostics",
            &GetDiagnosticsRequest::default(),
            Duration::from_secs(5),
        ));
        if let Ok(d) = r {
            print!("{}", d.text);
            return Ok(());
        }
    }
    let (c, running) = rt().block_on(machine_report(ctx)).map_err(Fail::Msg)?;
    let mut ok = true;
    println!("machine id   {}", c.machine_id);
    if c.paired {
        println!("logged in    yes, as {:?}", c.name);
    } else {
        println!("logged in    NO  → run: aided login <server>");
        ok = false;
    }
    println!("PATH         {}", aide_proc::shellenv::path());
    for name in ["claude", "codex"] {
        ok = report(name, &c.agents.get(name).cloned().unwrap_or_default()) && ok;
    }
    for a in aide_provider::acp::AGENTS.iter() {
        if let Some(i) = c.agents.get(&a.name).filter(|i| i.available) {
            println!("  {:<10} {} at {}, login not checked", a.name, i.version, i.binary);
        }
    }
    ok = service_line(&data, running) && ok;
    if let Some(p) = c.power.as_ref().filter(|p| p.supported) {
        println!("power        {}", aide_machine::power_line(p, &jiff::tz::TimeZone::system()));
    }
    if running && c.connected {
        println!("relay        connected ({})", c.relay_url);
    } else if !c.relay_url.is_empty() {
        let url = c.relay_url.clone();
        match rt().block_on(aide_machine::relay_info(&aide_peer::Connector::Network, &url)) {
            Err(e) => {
                println!("relay        UNREACHABLE ({url}): {e}");
                ok = false;
            }
            Ok(_) if running => println!(
                "relay        reachable ({url}), not connected yet → its log: {}",
                log_hint(&data.join("logs").join("aided.log").to_string_lossy(), false)
            ),
            Ok(id) => println!("relay        ok ({url}, {id})"),
        }
    }
    if !ok {
        return Err(Fail::Exit(1));
    }
    Ok(())
}

fn status(ctx: &mut Ctx) -> Result<(), Fail> {
    let data = data_dir(ctx);
    let (c, running) = rt().block_on(machine_report(ctx)).map_err(Fail::Msg)?;
    let mut paired = "not logged in → run: aided login <server>".to_string();
    if c.paired {
        paired = format!("logged in as {:?}, server {}", c.name, c.relay_url);
        if running && c.connected {
            paired += ", connected";
        }
    }
    println!("machine   {} · {paired} · Aide {}", c.machine_id, c.version);
    service_line(&data, running);
    println!("updates      {}", Updates::new(&data, aide_cli::VERSION, None).line());
    if let Some(p) = c.power.as_ref().filter(|p| p.supported) {
        println!("power        {}", aide_machine::power_line(p, &jiff::tz::TimeZone::system()));
    }
    println!();
    rt().block_on(project::list(ctx))
}

fn audit_verify(ctx: &mut Ctx) -> Result<(), Fail> {
    let n = open_machine(ctx)?;
    let (count, err) = n.verify_audit();
    n.close();
    if let Some(e) = err {
        return Err(Fail::Msg(format!("audit log INVALID after {count} records: {e}")));
    }
    println!("audit log ok: {count} records");
    Ok(())
}

fn service_command() -> Cmd {
    Cmd::new("service", "The background service: status, install, restart, uninstall")
        .long(
            "aided runs in the background as a service of this user: a systemd user
service on Linux (with lingering, so it starts at boot with nobody logged
in), a LaunchAgent on macOS, a Task Scheduler logon task on Windows.
\"aided login\" installs it.",
        )
        .child(
            Cmd::new("status", "Whether the service runs, starts at boot, and where its log is").args(Args::None).run(
                |ctx| {
                    if !service_line(&data_dir(ctx), false) {
                        return Err(Fail::Exit(1));
                    }
                    Ok(())
                },
            ),
        )
        .child(
            Cmd::new("install", "Install and start the service (again)")
                .args(Args::None)
                .flag(Flag::bool("owner", "also run the owner role").hidden())
                .run(|ctx| {
                    let args = if ctx.bool("owner") { vec!["--owner".to_string()] } else { Vec::new() };
                    install_service(&data_dir(ctx), &args)?;
                    service_line(&data_dir(ctx), false);
                    Ok(())
                }),
        )
        .child(Cmd::new("restart", "Restart the service (after an update)").args(Args::None).run(|_| {
            service::restart()?;
            println!("✓ Restarted");
            Ok(())
        }))
        .child(
            Cmd::new("uninstall", "Stop the service and stop starting it; the login and projects stay")
                .args(Args::None)
                .run(|_| {
                    service::uninstall()?;
                    println!("✓ The service is stopped and won't start again; `aided service install` brings it back");
                    Ok(())
                }),
        )
}

fn update_command() -> Cmd {
    Cmd::new("update", "Update Aide here to the latest release and restart the service")
        .long(
            "Update aided and aide, where they are installed, to the latest signed
release, and restart the background service. When that would stop a
session, it asks first.

Aide also updates itself when no session is running, unless
\"aided update auto off\" turned that off.",
        )
        .args(Args::None)
        .flag(Flag::bool("check", "only say whether a newer version exists"))
        .flag(Flag::bool("yes", "update without asking, even when that stops a session"))
        .run(|ctx| {
            let up = Updates::new(&data_dir(ctx), aide_cli::VERSION, None);
            let (check, yes) = (ctx.bool("check"), ctx.bool("yes"));
            rt().block_on(up.run(&mut std::io::stdout(), check, yes)).map_err(Fail::Msg)
        })
        .child(Cmd::new("auto [on|off]", "Turn automatic updates on or off, or say which").args(Args::Max(1)).run(
            |ctx| {
                let up = Updates::new(&data_dir(ctx), aide_cli::VERSION, None);
                up.auto(&mut std::io::stdout(), &ctx.args.join("")).map_err(Fail::Msg)
            },
        ))
}

fn run_command() -> Cmd {
    let mut debug = aide_base::brandenv::get("DEBUG_ADDR");
    debug = debug.trim().to_string();
    Cmd::new("run", "Run the daemon in the foreground (used by launchd/systemd and the Aide app)")
        .flag(Flag::bool("owner", "run the owner role for the Aide app (serves the local API)"))
        .flag(Flag::str("socket", "", "local API socket path (owner role)"))
        .flag(Flag::bool("no-machine", "with --owner: never run a machine here"))
        .flag(Flag::str("debug-addr", debug, "serve /metrics on this loopback address"))
        .flag(
            Flag::bool("supervise", "run the daemon as a child, and start it again whenever it exits but for a clean stop (Windows)")
                .hidden(),
        )
        .flag(Flag::int("max-sessions", "maximum concurrently running sessions; more wait queued (default: no limit)"))
        .flag(Flag::str("workspace", "git", "git (worktree per session) or none (benchmarking only)").hidden())
        .flag(Flag::dur("idle-process-ttl", "stop an idle session's agent process after this long (default 10m)"))
        .flag(Flag::dur(
            "idle-timeout",
            "stop a turn whose agent writes nothing for this long while no tool runs (default 15m; 0: never)",
        ))
        .flag(Flag::dur("tool-timeout", "stop a turn whose agent writes nothing for this long while a tool runs (default 2h; 0: never)"))
        .flag(Flag::dur("turn-timeout", "stop a turn that runs longer than this even while it makes progress (default: no limit)"))
        .flag(Flag::dur(
            "retry-delay",
            "a turn stopped by a rate limit, a model at capacity or a dropped connection goes on by itself after this long (a dropped connection: at most 5s), then 4 and 10 times as long, before it fails (default 30s; 0: it fails at once)",
        ))
        .run(run)
}

fn login_command() -> Cmd {
    Cmd::new("login [server]", "Log this machine in to your Aide server with your account and password")
        .alias("pair")
        .long(
            "Log this machine in to your own Aide server with your account and
password: the server adds it to your machines by itself, with no one
approving and nothing to compare. The server is the argument (or
$AIDE_SERVER); there is no default. The account is --account, else
$AIDE_ACCOUNT, else asked for; the password is asked for (or read from
stdin with --password-stdin, or taken from $AIDE_PASSWORD). Then it
installs the background service.",
        )
        .example(
            "  aided login relay.example.com --name build-box\n  echo \"$PASSWORD\" | aided login relay.example.com --account me --password-stdin",
        )
        .args(Args::Max(1))
        .flag(Flag::str("name", "", "machine name shown to the owner (default: hostname)"))
        .flag(Flag::str("account", "", "the owner's account (default: $AIDE_ACCOUNT, else asked for)"))
        .flag(Flag::bool("password-stdin", "read the password from stdin"))
        .flag(Flag::bool("no-service", "do not install the background service"))
        .flag(Flag::bool("yes", "").deprecated("it did nothing on a server of one's own"))
        .run(login)
}

/// `rootCommand`.
pub fn root_command() -> Cmd {
    Cmd::new("aided", "Aide on a machine: runs coding agent sessions for your agents")
        .long(
            "aided runs on each machine where coding agents (Claude Code, Codex) work
for your agents. It runs as the user you code as, in the background.

First time, the install script runs \"aided login\" for you. Afterwards:
  aided doctor                   check everything, and what to fix
  aided project add ~/code/app   let agents work in a folder
  aided service status           is it running, and does it start at boot

A computer that runs no coding agents can approve instead: aided device.",
        )
        .persistent(Flag::str("data-dir", aide_base::paths::data_dir(), "data directory"))
        .persistent(Flag::bool("verbose", "debug logging").short('v'))
        .child(erase::erase_command())
        .child(erase::uninstall_command())
        .child(dshbridge::dsh_bridge_command())
        .child(run_command())
        .child(login_command())
        .child(
            Cmd::new("doctor", "Check this machine's setup, and say what to fix")
                .long("Check the login, the coding agents, the background service and the connection to the server. It exits 1 when something needs fixing, and says how.")
                .args(Args::None)
                .run(doctor),
        )
        .child(Cmd::new("status", "Show this machine: its name, whether it is connected, the service and its projects").args(Args::None).run(status))
        .child(Cmd::new("audit-verify", "Verify the tamper-evident audit log").run(audit_verify))
        .child(service_command())
        .child(update_command())
        .child(Cmd::new("spawn-helper", "").hidden().args(Args::None).run(|_| {
            #[cfg(unix)]
            {
                use std::os::fd::FromRawFd;
                // SAFETY: the parent hands the helper its end of the socket as fd 3.
                let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(3) };
                aide_proc::spawn::serve(fd)?;
                Ok(())
            }
            #[cfg(not(unix))]
            Err(Fail::Msg("spawn-helper is for macOS".into()))
        }))
        .child(Cmd::new("message-mcp", "").hidden().args(Args::None).run(|_| {
            rt().block_on(aide_machine::messagemcp::serve_message_mcp()).map_err(Fail::Msg)
        }))
        .child(Cmd::new("user-path add|remove <dir>", "").hidden().args(Args::Exact(2)).run(|ctx| {
            let (op, dir) = (ctx.args[0].clone(), ctx.args[1].clone());
            if op != "add" && op != "remove" {
                return Err(Fail::Msg(format!("user-path: add or remove, not {op:?}")));
            }
            aide_proc::shellenv::on_user_path(&dir, op == "add")?;
            Ok(())
        }))
        .child(aide_cli::completion::command("aided"))
        .child(project::project_command())
        .child(project::roots_command())
        .child(config::config_command())
        .child(Cmd::new("version", "Print the version").args(Args::None).run(|_| {
            println!("{}", aide_cli::VERSION);
            Ok(())
        }))
        .with_help()
}

fn main() {
    aide_base::stdio::own();
    let _guard = rt().enter();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = cobra::execute(&root_command(), &args);
    std::process::exit(code);
}

#[cfg(test)]
mod tests;
