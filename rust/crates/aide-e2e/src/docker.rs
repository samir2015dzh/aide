//! Linux servers in containers (AIDE_DOCKER=1): with systemd running, as a
//! person's own server has it.

use std::time::{Duration, SystemTime};

use crate::program::{Out, run};
use crate::testing::{OrFatal, T};
use crate::util::*;
use crate::world::{ACCOUNT, NO_ENV, OwnerMac, PASSWORD, Setup};

/// A fresh Ubuntu server with systemd running, and git for a project.
const SERVER: &str = "FROM ubuntu:24.04
RUN apt-get update && apt-get install -y --no-install-recommends systemd systemd-sysv dbus dbus-user-session curl ca-certificates openssl git && apt-get clean && rm -rf /var/lib/apt/lists/*
CMD [\"/sbin/init\"]
";
const SERVER_TAG: &str = "aide-e2e-linux-server:1";

/// Skips the test but where it is wanted; its programs run in containers,
/// so they are Linux's.
#[track_caller]
pub fn needed(t: &T) {
    if env("AIDE_DOCKER").as_deref() != Some("1") || !cfg!(target_os = "linux") {
        t.skip("set AIDE_DOCKER=1, on Linux");
    }
}

/// Runs docker with args, which must work; what it printed.
#[track_caller]
pub fn docker<A: AsRef<str>>(t: &T, args: &[A]) -> String {
    let r = run(t, NO_ENV, 5 * MINUTE, "docker", args);
    if r.code != 0 {
        t.fatal(format_args!("docker {}: {r:?}", strings(args).join(" ")));
    }
    r.both().trim().to_string()
}

/// This computer's address that containers reach too.
#[track_caller]
pub fn host(t: &T) -> String {
    docker(t, &["network", "inspect", "bridge", "-f", "{{(index .IPAM.Config 0).Gateway}}"])
}

/// A name for a container, an image or a volume: prefix and a number no other has.
pub fn unique(prefix: &str) -> String {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    format!("{prefix}-{}", now.as_nanos())
}

/// An owner's computer whose relay containers reach.
#[track_caller]
pub fn world(t: &T, env: &[&str]) -> OwnerMac {
    OwnerMac::with(t, Setup { host: Some(host(t)), env: strings(env), ..Setup::default() })
}

/// A container, removed when the test is over.
pub struct Container {
    t: T,
    pub name: String,
}

impl Container {
    /// One named prefix-…, by `docker run -d` with args. When the test
    /// fails, what the script told prints there is told.
    #[track_caller]
    pub fn run<A: AsRef<str>>(t: &T, prefix: &str, args: &[A], told: &'static str) -> Container {
        let name = unique(prefix);
        docker(t, &concat(&["run", "-d", "--name", &name], args));
        let c = Container { t: t.clone(), name: name.clone() };
        let of = Container { t: t.clone(), name: name.clone() };
        t.cleanup(move || {
            if of.t.failed() && !told.is_empty() {
                of.t.log(format_args!("==== {name} ====\n{}", of.sh(told)));
            }
            run(&of.t, NO_ENV, MINUTE, "docker", &["rm", "-f", "-v", &name]);
        });
        c
    }

    /// A fresh Ubuntu server named host, once its systemd is up.
    #[track_caller]
    pub fn server(t: &T, host: &str) -> Container {
        let dir = t.temp_dir();
        write(t, &join(&[&dir, "Dockerfile"]), SERVER);
        docker(t, &["build", "-q", "-t", SERVER_TAG, &dir]);
        let args = [
            "--hostname",
            host,
            "--privileged",
            "--cgroupns=host",
            "-v",
            "/sys/fs/cgroup:/sys/fs/cgroup:rw",
            "--tmpfs",
            "/run",
            "--tmpfs",
            "/run/lock",
            SERVER_TAG,
        ];
        let told = "journalctl --no-pager -n 60; tail -n 80 /root/.local/share/aide/logs/aided.log";
        let c = Container::run(t, &format!("aide-{host}"), &args, told);
        eventually(t, MINUTE, "systemd up", || {
            ["running", "degraded"].contains(&&*c.sh("systemctl is-system-running"))
        });
        c
    }

    /// Runs a shell script there.
    #[track_caller]
    pub fn script(&self, script: &str) -> Out {
        run(&self.t, NO_ENV, 5 * MINUTE, "docker", &["exec", &self.name, "sh", "-c", script])
    }

    /// What a script printed, whether it worked or not.
    #[track_caller]
    pub fn sh(&self, script: &str) -> String {
        self.script(script).both().trim().to_string()
    }

    /// `sh`, for a script that must work.
    #[track_caller]
    pub fn must(&self, script: &str) -> String {
        let r = self.script(script);
        if r.code != 0 {
            self.t.fatal(format_args!("{script}: {r:?}"));
        }
        r.both().trim().to_string()
    }

    /// Copies the file from there.
    #[track_caller]
    pub fn copy(&self, from: &str, to: &str) {
        docker(&self.t, &["cp", "-L", from, &format!("{}:{to}", self.name)]);
    }

    /// Has root, from a login shell, pair the server with w's owner, as the
    /// install command does; what it printed, and the machine's id.
    #[track_caller]
    pub fn pair(&self, w: &OwnerMac, name: &str) -> (String, String) {
        let script = format!(
            "loginctl enable-linger root && export USER=root LOGNAME=root && /root/.local/bin/aided pair {} --name {name} 2>&1",
            w.addr
        );
        let (account, password) = (format!("AIDE_ACCOUNT={ACCOUNT}"), format!("AIDE_PASSWORD={PASSWORD}"));
        let args = ["exec", "-e", &account, "-e", &password, &self.name, "sh", "-lc", &script];
        let r = run(&self.t, NO_ENV, Duration::from_secs(120), "docker", &args);
        let id = crate::world::logged_in_machine(&r.stdout).filter(|_| r.code == 0);
        let id = id.or_fatal(&self.t, format_args!("aided pair: {r:?}"));
        (r.stdout, id)
    }
}

/// Whether w's app lists the machine id, online if need be.
pub fn listed(w: &OwnerMac, id: &str, online: bool) -> bool {
    w.machines().is_some_and(|l| l.iter().any(|m| m.machine_id == id && (m.online || !online)))
}
