//! `dshbridge.go` and `dshbridgeacp.go`: `aided dsh-bridge`, the Aide
//! plugin in DSH Desktop, through which a DSH session you take over gets
//! your messages: status, prepare, report, and acp (hidden: aided runs it
//! for a session in DSH Desktop).

use std::time::{Duration, SystemTime};

use aide_machine::dshbridge::{BridgeErr, dial_bridge};
use aide_machine::dshbridgeinstall as inst;
use aide_machine::dshbridgeoffline::{installed_plugin, offline_text, why_offline};
use tokio::io::{AsyncWriteExt, copy};

use crate::rt;
use aide_cli::cobra::{Args, Cmd, Fail, Flag};

fn home() -> Result<String, Fail> {
    aide_provider::acp::dshnative::home(&aide_proc::shellenv::environ()).map_err(|e| Fail::Msg(e.to_string()))
}

fn status() -> Result<(), Fail> {
    let h = home()?;
    println!("DSH home    {h}");
    match rt().block_on(dial_bridge(&h, Duration::from_secs(3))) {
        Ok(b) => {
            println!("plugin      runs, version {} (protocol {})", b.hello.version, b.hello.protocol);
        }
        Err(e) => {
            let silent = matches!(e, BridgeErr::NotInstalled) || e.is_not_running();
            let p = installed_plugin(&h);
            if silent && p.installed {
                println!("plugin      not usable: {}", offline_text(why_offline(&p, None, SystemTime::now())));
                if !p.version.is_empty() {
                    println!(
                        "            on disk: version {}; this Aide brings {}",
                        p.version,
                        inst::shipped_version()
                    );
                }
                return Ok(());
            }
            let e = if silent { BridgeErr::NotInstalled } else { e };
            println!("plugin      not usable: {e}");
            if silent {
                println!("            install it: aided dsh-bridge prepare");
            }
        }
    }
    Ok(())
}

fn prepare() -> Result<(), Fail> {
    let h = home()?;
    let p = inst::prepare_bridge(&h, SystemTime::now()).map_err(Fail::Msg)?;
    println!("✓ Backed up {} configuration files to {}", p.backed_up.len(), p.backup);
    for f in &p.backed_up {
        println!("    {f}");
    }
    if !p.desktop_profile {
        println!(
            "⚠ DSH Desktop's profile is not at {}/profiles/desktop: open DSH Desktop once, or it is kept elsewhere and was not backed up",
            h.trim_end_matches('/')
        );
    }
    println!("✓ The plugin's package (version {}): {}\n", p.version, p.package);
    println!(
        "Next, in DSH Desktop: Plugins › install from a file or path:\n  {}\nthen restart DSH Desktop. Turn it off or remove it there too.",
        p.package
    );
    Ok(())
}

/// The words a session's turn ends with when DSH Desktop goes away under it.
const CLOSED: &str = "DSH Desktop closed the connection: it was closed or restarted, or its Aide plugin was turned off; the session is kept in DSH, and goes on with your next message once DSH Desktop is open";

/// `relay`: ACP between stdio and the DSH Host.
async fn acp(home: &str) -> Result<(), Fail> {
    let wait = Duration::from_secs(10);
    let b = dial_bridge(home, wait).await.map_err(|e| Fail::Msg(e.to_string()))?;
    let (mut r, mut w) = b.acp(wait).await.map_err(|e| Fail::Msg(e.to_string()))?;
    let up = tokio::spawn(async move {
        let _ = copy(&mut tokio::io::stdin(), &mut w).await;
        let _ = w.shutdown().await;
    });
    let mut out = tokio::io::stdout();
    let _ = copy(&mut r, &mut out).await;
    let _ = out.flush().await;
    if up.is_finished() {
        return Ok(());
    }
    Err(Fail::Msg(CLOSED.into()))
}

pub fn dsh_bridge_command() -> Cmd {
    Cmd::new(
        "dsh-bridge",
        "The Aide plugin in DSH Desktop, through which a DSH session you take over gets your messages",
    )
    .child(Cmd::new("status", "Whether the plugin runs in DSH Desktop here").args(Args::None).run(|_| status()))
    .child(
        Cmd::new("prepare", "Back up DSH's configuration and write the plugin's package, for DSH Desktop to install")
            .long(
                "Backs up DSH's configuration files (the DSH home's own and each
profile's: package.json, cordis.patch.yml and the like; not sessions, not
installed packages) into <DSH home>/aide-bridge/backups/<time>, and
writes the plugin's package into <DSH home>/aide-bridge. It changes
nothing DSH reads. Then install the package in DSH Desktop's Plugins page,
which checks it against your DSH, and turns it off or removes it there.",
            )
            .args(Args::None)
            .run(|_| prepare()),
    )
    .child(
        Cmd::new("acp", "Serve ACP on stdio for one session in DSH Desktop (aided runs it)")
            .hidden()
            .args(Args::None)
            .flag(Flag::str("home", "", "the DSH home").required())
            .run(|ctx| {
                let h = ctx.str("home");
                rt().block_on(acp(&h))
            }),
    )
    .child(
        Cmd::new(
            "report",
            "Tell Aide how installing the plugin went: aided checks it again and shows it on the Connect page",
        )
        .long(
            "For DSH, at the end of the install Aide handed to it:

  aided dsh-bridge report --ok                        installed, and status says the plugin runs
  aided dsh-bridge report --ok --reason \"<what is left>\"   installed, not in effect yet
  aided dsh-bridge report --failed --reason \"<why>\"      not installed: the real cause, in words for the owner

The reason is shown as written on the Connect page.",
        )
        .args(Args::None)
        .flag(Flag::bool("ok", "the plugin is installed"))
        .flag(Flag::bool("failed", "the plugin could not be installed"))
        .flag(Flag::str("reason", "", "why it failed, or what is left to do, in words for the owner"))
        .run(|ctx| {
            let (ok, failed) = (ctx.bool("ok"), ctx.bool("failed"));
            if ok == failed {
                return Err(Fail::Msg("say --ok or --failed".into()));
            }
            let h = home()?;
            inst::report(&h, ok, &ctx.str("reason"), SystemTime::now()).map_err(Fail::Msg)?;
            println!("✓ Reported to Aide; it checks the plugin again within a few seconds.");
            Ok(())
        }),
    )
}
