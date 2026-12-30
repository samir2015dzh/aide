use std::process::Command;

use aide_e2e::*;

/// 工单 #249, docs/aided.md "Memory guard": aided in a delegated cgroup v2
/// group, as its systemd unit has it, with each agent limited to 128 MB. One
/// session's agent runs a tool that takes 1 GB: the guard stops that agent
/// alone, its turn ends with memory_limit and the log says so; another
/// session's agent, mid-turn meanwhile, finishes its turn; aided goes on, and
/// the stopped session takes its next message in a new process.
///
/// It needs a group the test can hand aided: cgroup v2 at /sys/fs/cgroup with
/// the memory controller, and sudo without a password to make the group
/// (GitHub's Linux runners); elsewhere it is skipped.
pub fn TestAgentMemoryGuard(t: &T) {
    let group = delegated_cgroup(t);
    let w = OwnerMac::for_agents(t, &concat(&gemini_env(t), &["AIDE_AGENT_MEMORY_MAX_MB=128"]), &["gemini"]);
    // aided again, now in the group: moved there before it runs, as systemd
    // starts a service in its own.
    let wrapper = join(&[&t.temp_dir(), "aided-in-group"]);
    let aided = w.program("aided");
    let text = format!(
        "#!/bin/sh\necho $$ | sudo -n tee {group}/cgroup.procs >/dev/null || exit 97\nexec \"{aided}\" \"$@\"\n"
    );
    write_script(t, &wrapper, &text);
    *w.aided.lock().unwrap() = Some(wrapper);
    w.restart_owner(false);
    eventually(t, secs(10), "the guard on in the log", || {
        let out = w.owner().output();
        out.contains("agent memory guard on") && out.contains("max_mb=128")
    });

    let (calm, r) = w.start_session(MINUTE, &["--agent", "gemini", "--prompt", "sleep 15s\nsay still here"]);
    if calm.session_id.is_empty() {
        fatal!(t, "start: {r:?}");
    }
    let eats = "shell head -c 1G /dev/zero | tail";
    let (hog, r) = w.start_session(3 * MINUTE, &["--agent", "gemini", "--wait", "--prompt", eats]);
    if hog.session_id.is_empty() || r.code != 5 {
        fatal!(t, "the runaway: {r:?}");
    }
    let f = w.get(&hog.session_id).last_failure.unwrap_or_default();
    if f.kind != "memory_limit" || !f.message.contains("memory guard stopped the agent") || f.hint.is_empty() {
        fatal!(t, "its failure: {f:?}");
    }
    eventually(t, secs(10), "the stop in the log", || {
        w.owner().output().contains("agent memory guard stopped an agent")
    });
    let r = w.cli(MINUTE, &["session", "wait", &calm.session_id, "-o", "json"]).must(t, "the other session", 0, &[]);
    if !SessionJson::first(&r.stdout).result.contains("still here") {
        fatal!(t, "the other session: {r:?}");
    }
    let (s, r) = w.send(MINUTE, &hog.session_id, "say back");
    if r.code != 0 || !s.result.contains("back") {
        fatal!(t, "the stopped session's next message: {r:?}");
    }
}

/// Makes a cgroup v2 group of this user's, marked delegated as systemd marks
/// a unit's with Delegate=, the memory controller in it.
fn delegated_cgroup(t: &T) -> String {
    let controllers = std::fs::read_to_string("/sys/fs/cgroup/cgroup.controllers").unwrap_or_default();
    if !controllers.split_whitespace().any(|c| c == "memory") {
        t.skip("no cgroup v2 with the memory controller at /sys/fs/cgroup");
    }
    if !Command::new("sudo").args(["-n", "true"]).status().is_ok_and(|s| s.success()) {
        t.skip("no sudo without a password, to make a cgroup");
    }
    let dir = format!("/sys/fs/cgroup/aide-e2e-{}", std::process::id());
    // SAFETY: plain system calls.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let make = format!(
        "set -e
grep -qw memory /sys/fs/cgroup/cgroup.subtree_control || echo +memory > /sys/fs/cgroup/cgroup.subtree_control
mkdir {dir}
chown {uid}:{gid} {dir} {dir}/cgroup.procs {dir}/cgroup.subtree_control {dir}/cgroup.threads"
    );
    let made = Command::new("sudo").args(["-n", "sh", "-c", &make]).output().or_fatal(t, "sudo");
    if !made.status.success() {
        t.skip(format_args!("could not make a cgroup: {}", String::from_utf8_lossy(&made.stderr)));
    }
    let remove = format!(
        r#"for d in $(find {dir} -depth -type d); do echo 1 > "$d/cgroup.kill" 2>/dev/null || true; done
sleep 1
find {dir} -depth -type d -exec rmdir {{}} \;"#
    );
    t.cleanup(move || drop(Command::new("sudo").args(["-n", "sh", "-c", &remove]).output()));
    let path = std::ffi::CString::new(dir.as_str()).unwrap();
    // SAFETY: the texts end with a zero byte, the value is one byte long.
    if unsafe { libc::setxattr(path.as_ptr(), c"user.delegate".as_ptr(), c"1".as_ptr().cast(), 1, 0) } != 0 {
        t.skip(format_args!("could not mark the cgroup delegated: {}", std::io::Error::last_os_error()));
    }
    dir
}
