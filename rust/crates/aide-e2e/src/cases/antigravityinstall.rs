use std::io::Write;
use std::sync::OnceLock;

use aide_e2e::http::{Answer, serve};
use aide_e2e::*;
use sha2::{Digest, Sha256};

/// A computer with the Antigravity desktop app only has no ACP server for
/// Aide to run (工单 #133). The owner's one install (the Connect page's
/// button, LocalService.InstallMachineACPRegistryAgent) fetches it from the
/// official ACP registry's entry (here a stand-in registry serving a stand-in
/// server), checks it, puts it where the built-in antigravity agent looks,
/// and the agent is detected and runs a task: nothing left for the owner but
/// signing in. The stand-in server ends at once on --version, as Google's
/// gflags server does (工单 #175): found by its ACP handshake all the same
/// (工单 #176).
pub fn TestInstallAntigravityFromAide(t: &T) {
    // The older server: no arguments but Linux's --uid=.
    install(t, false, if cfg!(target_os = "linux") { "args: --uid=" } else { "args: " });
}

/// The same with the registry's antigravity-acp an Antigravity CLI release
/// (工单 #246, registry #834): a .tar.gz with ./antigravity (on Windows the
/// .exe itself), run as `acp --process-per-session`, as the registry will
/// name once Google's feed links one: the built-in agent finds it where Aide
/// put it and runs it with those arguments.
pub fn TestInstallAntigravityCLIFromAide(t: &T) {
    install(t, true, "args: acp --process-per-session");
}

fn install(t: &T, cli: bool, args: &str) {
    let (url, sha) = registry(t, cli);
    let home = t.temp_dir();
    let env = [
        format!("HOME={home}"),
        format!("USERPROFILE={home}"),
        "PATH=/usr/bin:/bin".into(),
        // Its sign-in, which only the owner gives: given here.
        format!("GEMINI_HOME={}", antigravity_home(t)),
        format!("AIDE_ACP_REGISTRY_URL={url}"),
        format!("FAKE_ACP_STATE={}", t.temp_dir()),
        "FAKE_ACP_NO_VERSION_FLAG=1".into(),
    ];
    let w = OwnerMac::with_agents(t, &env, &["antigravity"]);
    w.wait_online();
    if w.agent("antigravity").available {
        fatal!(t, "antigravity detected before its server was installed");
    }

    let req = lv1::InstallMachineACPRegistryAgentRequest {
        machine_id: w.machine_id.clone(),
        registry_id: "antigravity-acp".into(),
        ..Default::default()
    };
    let res = w.app().install_machine_acp_registry_agent(req).or_fatal(t, "install");
    if res.agent.name != "antigravity" || res.agent.source != "builtin" || res.sha256 != sha {
        fatal!(t, "installed: {res:?}");
    }
    w.wait_agent(secs(30), "antigravity detected", "antigravity", |a| a.available);
    w.run_session(secs(120), &["--agent", "antigravity", "--prompt", "say done"]);
    let s = w.run_session(secs(120), &["--agent", "antigravity", "--prompt", "args"]);
    if s.result != args {
        fatal!(t, "runs as {:?}, want {args:?}", s.result);
    }
}

/// Serves an ACP registry whose antigravity-acp is the stand-in ACP agent, as
/// Google's archive has its server (cli: as an Antigravity CLI release has
/// its CLI, registry #834): its index's address, and the archive's SHA-256.
pub fn registry(t: &T, cli: bool) -> (String, String) {
    let payload = fake(t, "fakeacp");
    let payload = std::fs::read(&payload).or_fatal(t, payload);
    let arm = cfg!(target_arch = "aarch64");
    let (cmd, file, archive) = match (cli, cfg!(windows)) {
        (true, true) => {
            // The download is the program.
            let exe = if arm { "cli_windows_arm64.exe" } else { "cli_windows_x64.exe" };
            (exe, format!("/{exe}"), payload)
        }
        (true, false) => {
            let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(vec![], Default::default()));
            let mut head = tar::Header::new_gnu();
            head.set_mode(0o755);
            head.set_size(payload.len() as u64);
            tar.append_data(&mut head, "antigravity", &payload[..]).or_fatal(t, "the archive");
            let gz = tar.into_inner().and_then(|gz| gz.finish()).or_fatal(t, "the archive");
            ("antigravity", "/cli.tar.gz".into(), gz)
        }
        (false, windows) => {
            let cmd = if windows { "agy_acp_server.exe" } else { "agy_acp_server.par" };
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
            zip.start_file(cmd, zip::write::SimpleFileOptions::default()).or_fatal(t, "the archive");
            zip.write_all(&payload).or_fatal(t, "the archive");
            (cmd, "/agy.zip".into(), zip.finish().or_fatal(t, "the archive").into_inner())
        }
    };
    let sha: String = Sha256::digest(&archive).iter().map(|b| format!("{b:02x}")).collect();
    let os = if cfg!(target_os = "macos") { "darwin" } else { std::env::consts::OS };
    let platform = format!("{os}-{}", std::env::consts::ARCH);
    let args = if cli { json!(["acp", "--process-per-session"]) } else { json!([]) };
    let index = json!({"version": "1.0.0", "agents": [{"id": "antigravity-acp", "name": "Google Antigravity",
        "version": "1.5.2", "distribution": {"binary": {platform:
            {"archive": format!("BASE{file}"), "cmd": format!("./{cmd}"), "args": args, "sha256": sha}}}}]});
    // The index names the server's own address, known once it serves.
    let base = std::sync::Arc::new(OnceLock::<String>::new());
    let at = base.clone();
    let url = serve(t, move |path| match path {
        "/registry.json" => Answer::of(200, index.to_string().replace("BASE", at.get().unwrap())),
        p if p == file => Answer::of(200, archive.clone()),
        _ => Answer::of(404, "404 page not found"),
    });
    base.set(url.clone()).unwrap();
    (format!("{url}/registry.json"), sha)
}
