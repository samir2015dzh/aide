//! `aided update` and `aide update`.

use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use aide_sys::service;
use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper_util::rt::TokioIo;
use jiff::{SignedDuration, Timestamp};

use crate::Updates;

/// The write errors go where Go's fmt.Fprintf leaves them: nowhere.
macro_rules! say {
    ($out:expr, $($arg:tt)*) => {{ let _ = writeln!($out, $($arg)*); }};
}

/// What `aided update` asks of a machine's Check.
#[derive(Default)]
struct Check {
    busy: u64,
    version: String,
}

impl Updates {
    /// `Run`: updates the programs in the running one's folder and restarts
    /// the service, asking first when that stops a session (yes: it does not
    /// ask). check only says whether a newer version exists.
    pub async fn run(&self, out: &mut (dyn Write + Send), check: bool, yes: bool) -> Result<(), String> {
        let dir = self.dir()?;
        let r = self.latest().await.map_err(|e| format!("could not look for an update: {e}"))?;
        let current = &self.current;
        if !r.newer(current) {
            say!(out, "Aide {current} is the latest.");
            return Ok(());
        }
        if check {
            say!(out, "Aide {} is available (this computer has {current}).", r.version);
            return Ok(());
        }
        say!(out, "Aide {current} → {}", r.version);
        let c = self.machine_check().await;
        let busy = c.as_ref().map_or(0, |c| c.busy);
        if busy > 0 && !yes {
            if busy == 1 {
                say!(out, "1 session is running here; restarting the service ends its turn.");
            } else {
                say!(out, "{busy} sessions are running here; restarting the service ends their turns.");
            }
            let _ = write!(out, "Update now? [y/N] ");
            let _ = out.flush(); // the CLI's writer holds a line until it ends
            let answer = tokio::task::spawn_blocking(|| {
                let mut s = String::new();
                let _ = std::io::stdin().read_line(&mut s);
                s
            });
            let answer = answer.await.unwrap_or_default();
            if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
                if answer.is_empty() {
                    say!(out, "");
                }
                say!(out, "Nothing was updated. `aided update --yes` updates without asking.");
                return Ok(());
            }
        }
        let names = self.install(&dir, &r).await?;
        self.updated(&r, false);
        say!(out, "✓ verified {}", and(&names));
        say!(out, "✓ installed in {}", tilde(&dir));
        if service::running() {
            service::restart().map_err(|e| e.to_string())?;
            // A machine says its version when it is up again; a trusted
            // device has no control socket.
            let began = Instant::now();
            while began.elapsed() < Duration::from_secs(60) {
                let back = match &c {
                    Some(_) => self.machine_check().await.is_some_and(|c| c.version == r.version),
                    None => service::running(),
                };
                if back {
                    say!(out, "✓ the service restarted on {}", r.version);
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            return Err(
                "the service did not come back on the new version; see `aided service status` and its log".into()
            );
        }
        if c.is_some() {
            say!(out, "aided runs by hand here: restart it to use the new version.");
        }
        Ok(())
    }

    /// `Auto`: `aided update auto [on|off]`.
    pub fn auto(&self, out: &mut dyn Write, arg: &str) -> Result<(), String> {
        match arg {
            "on" | "off" => self.edit(|s| s.off = arg == "off").map_err(|e| e.to_string())?,
            "" => {}
            _ => return Err(format!("{arg:?}: on or off")),
        }
        if self.load().off {
            say!(out, "Automatic updates are off. `aided update` still updates.");
        } else {
            say!(out, "Automatic updates are on: Aide updates itself when no session is running.");
        }
        Ok(())
    }

    /// `Line`: how updates are, for `aided status`.
    pub fn line(&self) -> String {
        let s = self.load();
        let mut line = if s.off { "off" } else { "automatic" }.to_string();
        if !s.available.is_empty() {
            line += &format!(" · {} is available", s.available);
        } else if let Some(t) = s.checked {
            line += &format!(" · checked {}", ago(Timestamp::now().duration_since(t)));
        }
        if !s.failed.is_empty() {
            line += &format!(" · went back from {}, which did not connect", s.failed);
        }
        line
    }

    /// `machineCheck`: asks a running machine how it is; None when none
    /// answers.
    async fn machine_check(&self) -> Option<Check> {
        let sock = aide_base::paths::control(&self.data_dir.join("machine").to_string_lossy());
        std::fs::metadata(&sock).ok()?;
        let ask = async {
            let c = aide_local::dial(&sock).await.ok()?;
            let (mut send, conn) = hyper::client::conn::http1::handshake(TokioIo::new(c)).await.ok()?;
            tokio::spawn(conn);
            let req = http::Request::get("/check").header(http::header::HOST, "machine");
            let res = send.send_request(req.body(Empty::<Bytes>::new()).ok()?).await.ok()?;
            if res.status() != http::StatusCode::OK {
                return None;
            }
            let b = res.into_body().collect().await.ok()?.to_bytes();
            let v: serde_json::Value = serde_json::from_slice(&b).unwrap_or_default();
            Some(Check {
                busy: v["Busy"].as_u64().unwrap_or_default(),
                version: v["Version"].as_str().unwrap_or_default().into(),
            })
        };
        tokio::time::timeout(Duration::from_secs(30), ask).await.ok()?
    }
}

pub(crate) fn ago(d: SignedDuration) -> String {
    match d.as_secs() {
        s if s < 2 * 60 => "just now".into(),
        s if s < 2 * 3600 => format!("{} minutes ago", s / 60),
        s if s < 48 * 3600 => format!("{} hours ago", s / 3600),
        s => format!("{} days ago", s / 3600 / 24),
    }
}

/// `and`: names in a sentence: "a, b and c".
pub(crate) fn and(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => one.to_string(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

fn tilde(dir: &Path) -> String {
    let dir = dir.to_string_lossy().into_owned();
    let home = std::env::var("HOME").unwrap_or_default();
    match dir.strip_prefix(&home) {
        Some(rest) if !home.is_empty() && rest.starts_with('/') => format!("~{rest}"),
        _ => dir,
    }
}
