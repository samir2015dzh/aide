//! The test binary also plays the processes the tests start: the ignored
//! tests at the end act only when their variable is set.

use super::*;

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// An environment passed to posix_spawn has one entry a key, its last, as
/// os/exec makes it: a value added after another of its key overrides it.
#[test]
fn dedup_env_as_go() {
    let got = dedup_env(&s(&["A=1", "PATH=/bin", "B=", "A=2", "C", "B=x", "C=3"]));
    assert_eq!(got, s(&["PATH=/bin", "A=2", "B=x", "C=3"]));
    assert!(dedup_env(&[]).is_empty());
}

/// A program that reads its stdin no more is known by the error's number,
/// whatever words the system's language has for it (工单 #126).
#[test]
fn a_closed_stdin_is_known_by_its_number() {
    let gone: &[i32] = if cfg!(windows) { &[232, 109] } else { &[32] }; // no data, broken pipe; EPIPE
    let mut errs: Vec<io::Error> = gone.iter().map(|&n| io::Error::from_raw_os_error(n)).collect();
    errs.push(io::Error::new(io::ErrorKind::BrokenPipe, "管道正在被关闭。"));
    for e in errs {
        assert_eq!(write_error(&e).to_string(), "write |1: broken pipe", "{e}");
    }
    let denied = io::Error::from_raw_os_error(if cfg!(windows) { 5 } else { 13 });
    assert!(!write_error(&denied).to_string().contains("pipe"), "access denied taken for a closed pipe");
}

/// An output up to 1 MiB is kept whole; a longer one keeps its first and
/// last half (where a build log's error is), saying how much went.
#[test]
fn keep_output_as_go() {
    assert_eq!(keep_output("ok\0\n"), ("ok\n".to_string(), false));
    let big = "a".repeat(2 << 20) + "ERROR at the end\n";
    let (s, cut) = keep_output(&big);
    assert!(
        cut && s.ends_with("ERROR at the end\n")
            && s.starts_with("aaa")
            && s.contains("bytes left out")
            && s.len() <= KEPT_OUTPUT + 64,
        "long: {} bytes, cut={cut}",
        s.len()
    );
    assert_eq!(truncate("héllo\0", 2), ("h".to_string(), true));
    assert_eq!(last_lines("a\nb\nc", 2), "b | c");
}

#[test]
fn diagnosis_summary() {
    let many = Diagnosis { running: s(&["a", "b", "c", "d", "e", "f", "g"]), stderr: "x".repeat(1000) };
    let sum = many.to_string();
    assert!(
        sum.starts_with("running: a, b, c, d, e and 2 more; stderr: …x") && sum.len() <= 400,
        "long summary {sum:?}"
    );
    assert_eq!(Diagnosis::default().to_string(), "");
}

#[cfg(unix)]
mod unix {
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use super::*;

    /// The spawn helper this test binary serves when started as one.
    #[test]
    #[ignore]
    fn helper_main() {
        if std::env::var_os("AIDE_TEST_SPAWN_HELPER").is_none() {
            return;
        }
        // SAFETY: fd 3 is the connection start_helper passed.
        let conn = unsafe { OwnedFd::from_raw_fd(3) };
        let _ = aide_proc::spawn::serve(conn);
        std::process::exit(0);
    }

    fn helper() -> Arc<aide_proc::spawn::Helper> {
        let exe = std::env::current_exe().unwrap();
        // SAFETY: tests that set this variable are the only readers of it
        // in the child; set and unset around one start.
        unsafe { std::env::set_var("AIDE_TEST_SPAWN_HELPER", "1") };
        let h = aide_proc::spawn::Helper::start_helper(
            exe.to_str().unwrap(),
            &["proc::tests::unix::helper_main", "--exact", "--ignored", "-q"],
        );
        unsafe { std::env::remove_var("AIDE_TEST_SPAWN_HELPER") };
        Arc::new(h.unwrap())
    }

    /// `procModes`: each way Proc can create a process. Go tries spawn and
    /// the helper only where aided uses them (macOS); they work on every
    /// Unix, so they are tried on every Unix here.
    fn modes() -> Vec<(&'static str, SpawnMode)> {
        vec![("exec", SpawnMode::Exec), ("spawn", SpawnMode::Spawn), ("helper", SpawnMode::Helper(helper()))]
    }

    fn start_sh(dir: &std::path::Path, script: &str, mode: SpawnMode) -> Proc {
        Proc::start_mode("/bin/sh", &s(&["-c", script]), dir.to_str().unwrap(), Some(&s(&["PATH=/usr/bin:/bin"])), mode)
            .unwrap()
    }

    async fn wait_done(p: &Proc, within: Duration) {
        if tokio::time::timeout(within, p.done().wait()).await.is_err() {
            panic!("process not done after {within:?}");
        }
    }

    fn has_python() -> bool {
        std::path::Path::new("/usr/bin/python3").exists()
    }

    /// alive: pid runs. A zombie counts as dead: where nothing reaps
    /// orphans (a sandbox with no init) a killed one stays one (Linux: its
    /// /proc stat says Z; 工单 #297 条目 46).
    fn alive(pid: i32) -> bool {
        // SAFETY: kill(2) with signal 0 only checks.
        if unsafe { libc::kill(pid, 0) } != 0 {
            return false;
        }
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(_) => true,
            Ok(b) => match b.rfind(") ") {
                None => true,
                Some(i) => !b[i + 2..].starts_with('Z'),
            },
        }
    }

    // RunCommandTo's ctx ending: the command is ended, and what it
    // printed by then is kept.
    #[tokio::test]
    async fn run_command_until_keeps_output() {
        let dir = tempfile::tempdir().unwrap();
        let dir_s = dir.path().to_str().unwrap();
        let started = std::time::Instant::now();
        let args = s(&["-c", "echo started; sleep 30"]);
        let until = tokio::time::sleep(Duration::from_millis(500));
        let (o, ended) = run_command_until("sh", &args, dir_s, None, Keep::All, until).await;
        assert!(ended && o.stdout == b"started\n", "{o:?}");
        assert!(o.result.is_err() && started.elapsed() < Duration::from_secs(10));
        let never = std::future::pending();
        let (o, ended) = run_command_until("sh", &s(&["-c", "echo done"]), dir_s, None, Keep::All, never).await;
        assert!(!ended && o.stdout == b"done\n" && o.result.is_ok(), "{o:?}");
    }

    // A command that prints more than is kept runs to its end, and only
    // that much of it is held.
    #[tokio::test]
    async fn run_command_keeps_only_so_much() {
        let args = s(&["-c", "echo first; head -c 20000000 /dev/zero; echo last; echo err >&2"]);
        for (keep, want) in [(Keep::First(6), "first\n"), (Keep::Last(5), "last\n")] {
            let (o, _) = run_command_until("sh", &args, "", None, keep, std::future::pending()).await;
            assert!(o.result.is_ok() && o.stdout == want.as_bytes(), "{want:?}: {:?}", o.result);
            assert!(o.stdout.capacity() < 1 << 20 && o.stderr.starts_with(b"err"), "{want:?}: {}", o.stdout.capacity());
        }
    }

    #[tokio::test]
    async fn run_command_as_go() {
        let dir = tempfile::tempdir().unwrap();
        let dir_s = dir.path().to_str().unwrap();
        for (mode, h) in [("in-process", None), ("helper", Some(helper()))] {
            let run = |bin: &'static str, args: Vec<String>, dir: String, env: Option<Vec<String>>| {
                let h = h.clone();
                async move {
                    match h {
                        Some(h) => {
                            let ended = AtomicBool::new(false);
                            run_spawned(h, bin, &args, &dir, env.as_deref(), Keep::All, std::future::pending(), &ended)
                                .await
                        }
                        None => run_command(bin, &args, &dir, env.as_deref()).await,
                    }
                }
            };
            let o = run(
                "sh",
                s(&["-c", "pwd -P; echo $X; echo warn >&2"]),
                dir_s.into(),
                Some(s(&["X=7", "PATH=/usr/bin:/bin"])),
            )
            .await;
            let out = String::from_utf8_lossy(&o.stdout).into_owned();
            let f: Vec<&str> = out.split_whitespace().collect();
            assert!(
                o.result.is_ok()
                    && f.len() == 2
                    && f[0].ends_with(dir_s.trim_start_matches("/private"))
                    && f[1] == "7"
                    && String::from_utf8_lossy(&o.stderr).trim() == "warn",
                "{mode}: out={out:?} err={:?} {:?}",
                String::from_utf8_lossy(&o.stderr),
                o.result
            );
            let o = run("sh", s(&["-c", "exit 4"]), String::new(), None).await;
            let e = o.result.expect_err("exit 4");
            assert!(e.exit_code() == Some(4) && e.to_string().contains("exit status 4"), "{mode}: exit: {e}");
            let started = Instant::now();
            let r = tokio::time::timeout(
                Duration::from_millis(200),
                run("sh", s(&["-c", "sleep 30; true"]), String::new(), None),
            )
            .await;
            assert!(
                r.is_err() && started.elapsed() < Duration::from_secs(5),
                "{mode}: timeout after {:?}",
                started.elapsed()
            );
        }
        let o = run_command("aide-no-such-command", &[], "", None).await;
        assert_eq!(
            o.result.unwrap_err().to_string(),
            "exec: \"aide-no-such-command\": executable file not found in $PATH"
        );
    }

    /// Every line written before exit is read, even when the agent exits
    /// right after writing (closing stdout at exit used to drop the tail).
    #[tokio::test]
    async fn proc_reads_all_output_before_exit() {
        for (name, mode) in modes() {
            let dir = tempfile::tempdir().unwrap();
            let p = start_sh(dir.path(), "i=0; while [ $i -lt 3000 ]; do echo line$i; i=$((i+1)); done", mode);
            let mut n = 0;
            p.lines(|_| n += 1).await.unwrap();
            wait_done(&p, Duration::from_secs(10)).await;
            assert!(
                n == 3000 && p.last_output().is_some(),
                "{name}: read {n} lines, last output {:?}",
                p.last_output()
            );
            assert!(p.err().is_none(), "{name}: {:?}", p.err());
        }
    }

    /// A line too long for MAX_LINE stops the agent with the scanner's
    /// error.
    #[tokio::test]
    async fn proc_line_too_long() {
        let dir = tempfile::tempdir().unwrap();
        let p = start_sh(dir.path(), "head -c 34000000 /dev/zero | tr '\\0' x; sleep 30", SpawnMode::Exec);
        let r = p.lines(|_| {}).await;
        assert!(r.is_err());
        wait_done(&p, Duration::from_secs(10)).await;
        assert!(
            p.err().unwrap().to_string().starts_with("the agent wrote an output line longer than 32 MiB"),
            "{:?}",
            p.err()
        );
    }

    /// A descendant that escaped the process group and keeps the pipes
    /// open must not keep the session open past the drain grace.
    #[tokio::test]
    async fn proc_descendant_holding_pipes() {
        if !has_python() {
            eprintln!("needs python3 for setsid");
            return;
        }
        for (name, mode) in modes() {
            let dir = tempfile::tempdir().unwrap();
            let p = start_sh(
                dir.path(),
                "/usr/bin/python3 -c 'import os,time; os.setsid(); time.sleep(30)' & echo started",
                mode,
            );
            let mut got = Vec::new();
            let started = Instant::now();
            p.lines(|b| got.push(String::from_utf8_lossy(b).into_owned())).await.unwrap();
            wait_done(&p, Duration::from_secs(10)).await;
            assert!(
                got == ["started"] && started.elapsed() < Duration::from_secs(6),
                "{name}: lines {got:?} after {:?}",
                started.elapsed()
            );
        }
    }

    #[cfg(target_os = "linux")]
    /// `pidOf`: the first line the process prints (a pid).
    async fn pid_of(p: &Proc) -> i32 {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let q = p.clone();
        tokio::spawn(async move {
            let _ = q
                .lines(|b| {
                    if let Ok(n) = String::from_utf8_lossy(b).trim().parse::<i32>() {
                        let _ = tx.try_send(n);
                    }
                })
                .await;
        });
        tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("no pid printed").unwrap()
    }

    /// A tool that left the agent's process group (setsid, as agents run
    /// their tools) dies with the agent, even when the agent is killed
    /// first.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn escaped_descendants_die_with_agent() {
        if !has_python() {
            eprintln!("needs python3 for setsid");
            return;
        }
        for (name, mode) in modes() {
            let dir = tempfile::tempdir().unwrap();
            let p = start_sh(
                dir.path(),
                "/usr/bin/python3 -c 'import os,time; os.setsid(); time.sleep(60)' & echo $!; sleep 60",
                mode,
            );
            let tool = pid_of(&p).await;
            let mut bystander = std::process::Command::new("/bin/sleep").arg("60").spawn().unwrap();
            tokio::time::sleep(crate::tree::TRACK_EVERY + Duration::from_millis(500)).await; // the agent ran for a while
            // SAFETY: kill(2) of the agent alone (not its group): it crashes.
            unsafe { libc::kill(p.pgid(), libc::SIGKILL) };
            wait_done(&p, Duration::from_secs(10)).await;
            let tool_alive = alive(tool);
            let bystander_alive = alive(bystander.id() as i32);
            let _ = bystander.kill();
            let _ = bystander.wait();
            if tool_alive {
                unsafe { libc::kill(tool, libc::SIGKILL) };
                panic!("{name}: the agent's tool outlived it");
            }
            assert!(bystander_alive, "{name}: an unrelated process was killed");
        }
    }

    /// A silent agent says what it is doing: the programs under it, newest
    /// first with their arguments, and the end of its stderr, credentials
    /// redacted.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn diagnose_as_go() {
        for (name, mode) in modes() {
            let dir = tempfile::tempdir().unwrap();
            let p = start_sh(
                dir.path(),
                "echo \"starting\" >&2; /bin/sleep 61 & sleep 0.3; /bin/sh -c '/bin/sleep 62; :' & sleep 0.3\necho \"waiting for the keychain, api_key=abcd1234efgh5678\" >&2; echo ready; wait",
                mode,
            );
            let (tx, mut rx) = tokio::sync::mpsc::channel(1);
            let q = p.clone();
            tokio::spawn(async move {
                let _ = q
                    .lines(|b| {
                        if b == b"ready" {
                            let _ = tx.try_send(());
                        }
                    })
                    .await;
            });
            tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("not ready");
            // Stderr comes on a pipe of its own: "ready" says nothing of it.
            let mut d = p.diagnose();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !d.stderr.contains("keychain") && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(10)).await;
                d = p.diagnose();
            }
            let want = s(&["sleep 62", "sh -c /bin/sleep 62; :", "sleep 61"]);
            let (running, stderr, summary) = (d.running.clone(), d.stderr.clone(), d.to_string());
            p.stop(Duration::from_secs(1)).await;
            assert_eq!(running, want, "{name}: running");
            assert_eq!(stderr, "starting | waiting for the keychain, api_key=[redacted]", "{name}: stderr");
            assert_eq!(
                summary,
                format!("running: sleep 62, sh -c /bin/sleep 62; :, sleep 61; stderr: {stderr}"),
                "{name}"
            );
        }
    }

    /// KillTree (recovery after a daemon crash) reaches descendants that
    /// left the group of an agent it never tracked.
    #[cfg(target_os = "linux")]
    #[test]
    fn kill_tree_as_go() {
        use std::io::Read;
        use std::os::unix::process::CommandExt;
        if !has_python() {
            eprintln!("needs python3 for setsid");
            return;
        }
        let mut c = std::process::Command::new("/bin/sh")
            .args(["-c", "/usr/bin/python3 -c 'import os,time; os.setsid(); time.sleep(60)' & echo $!; sleep 60"])
            .process_group(0)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = [0u8; 32];
        let n = c.stdout.as_mut().unwrap().read(&mut line).unwrap();
        let tool: i32 = String::from_utf8_lossy(&line[..n]).trim().parse().unwrap();
        let pid = c.id() as i32;
        std::thread::spawn(move || c.wait());
        crate::kill_tree(pid, crate::proc_start(pid));
        std::thread::sleep(Duration::from_millis(200));
        let (t, a) = (alive(tool), alive(pid));
        if t {
            unsafe { libc::kill(tool, libc::SIGKILL) };
        }
        assert!(!t && !a, "left alive: tool {t}, agent {a}");
    }

    /// KillTree at recovery kills only the agent it was told of: a process
    /// that has the stored number since, started at another time (or whose
    /// start was never stored), and its group live on (工单 #239 S-01).
    #[cfg(target_os = "linux")]
    #[test]
    fn s01_kill_tree_checks_identity() {
        use std::os::unix::process::CommandExt;
        let mut c = std::process::Command::new("/bin/sleep").arg("60").process_group(0).spawn().unwrap();
        let pid = c.id() as i32;
        let start = crate::proc_start(pid);
        assert!(start != 0, "no start time for a running process");
        for stale in [0, start - 1, start + 1] {
            crate::kill_tree(pid, stale);
            std::thread::sleep(Duration::from_millis(200));
            if let Some(st) = c.try_wait().unwrap() {
                panic!("kill_tree with start {stale} (the process's is {start}) killed it: {st}");
            }
        }
        crate::kill_tree(pid, start);
        let deadline = Instant::now() + Duration::from_secs(10);
        while c.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "kill_tree with the process's own start left it running");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Stop ends an agent that does not read stdin while a line too long
    /// for the pipe is being written to it: the stuck write held the lock
    /// Stop took first, so neither returned and the agent ran on (工单 #239
    /// P-01).
    #[tokio::test]
    async fn p01_stop_ends_agent_with_write_stuck() {
        for (name, mode) in modes() {
            let dir = tempfile::tempdir().unwrap();
            let p = start_sh(dir.path(), "exec /bin/sleep 1000", mode);
            let q = p.clone();
            let wrote = tokio::spawn(async move { q.write_line(&vec![0u8; 4 << 20]).await });
            // The write holds the lock until the pipe takes all of it,
            // which it never does here.
            let deadline = Instant::now() + Duration::from_secs(10);
            while p.0.stdin.try_lock().is_ok() {
                assert!(Instant::now() < deadline, "{name}: the write did not start");
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            if tokio::time::timeout(Duration::from_secs(10), p.stop(Duration::from_millis(200))).await.is_err() {
                unsafe { libc::kill(-p.pgid(), libc::SIGKILL) };
                panic!("{name}: stop did not return with a write stuck");
            }
            let w = tokio::time::timeout(Duration::from_secs(10), wrote).await;
            match w {
                Ok(Ok(r)) => assert!(r.is_err(), "{name}: the stuck write reported success"),
                _ => panic!("{name}: the stuck write did not return"),
            }
            wait_done(&p, Duration::from_secs(1)).await;
        }
    }

    /// A line whose writer gave up waiting, the agent not reading, reaches
    /// it whole, and the next one after it.
    #[tokio::test]
    async fn a_write_given_up_leaves_no_half_line() {
        for (name, mode) in modes() {
            let dir = tempfile::tempdir().unwrap();
            let p = start_sh(dir.path(), "until [ -e go ]; do sleep 0.05; done; exec cat", mode);
            let long = vec![b'a'; 1 << 20];
            let gave_up = tokio::time::timeout(Duration::from_millis(300), p.write_line(&long)).await;
            assert!(gave_up.is_err(), "{name}: the pipe took it all");
            let q = p.clone();
            let next = tokio::spawn(async move { q.write_line(b"next").await });
            std::fs::write(dir.path().join("go"), "").unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let q = p.clone();
            tokio::spawn(async move { q.lines(|l| _ = tx.send((l.len(), l[l.len() - 1]))).await });
            for want in [(long.len(), b'a'), (4, b't')] {
                let got = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await;
                assert_eq!(got, Ok(Some(want)), "{name}");
            }
            next.await.unwrap().unwrap();
            p.stop(Duration::from_secs(5)).await;
        }
    }

    /// RunCommand through the spawn helpers ends at most the drain grace
    /// after the command exited, when something it started holds its
    /// output open (工单 #239 P-03).
    #[tokio::test]
    async fn p03_drain_ends_while_output_held_open() {
        use std::os::unix::process::CommandExt;
        let (out_r, out_w) = aide_proc::spawn::pipe(true).unwrap();
        let (err_r, err_w) = aide_proc::spawn::pipe(true).unwrap();
        let c = std::process::Command::new("/bin/sh")
            .args(["-c", "echo out; echo err >&2; /bin/sleep 30 &"])
            .stdout(std::fs::File::from(out_w))
            .stderr(std::fs::File::from(err_w))
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = c.id() as i32;
        drop(c); // its pipe ends close here; wait_pid reaps it
        let out = tokio::net::unix::pipe::Receiver::from_owned_fd(out_r).unwrap();
        let errp = tokio::net::unix::pipe::Receiver::from_owned_fd(err_r).unwrap();
        let started = Instant::now();
        let r = tokio::time::timeout(
            DRAIN_GRACE + Duration::from_secs(10),
            drain(Box::new(out), Box::new(errp), Keep::All, wait_pid(pid)),
        )
        .await;
        // SAFETY: kill(2) of the group the test made (the sleep).
        unsafe { libc::kill(-pid, libc::SIGKILL) };
        let (o, e, ws) = r.expect("still reading the output of a command that exited");
        assert!(
            o == b"out\n" && e == b"err\n" && aide_proc::spawn::exit_err(ws).is_ok(),
            "out {o:?}, err {e:?}, status {ws:?}"
        );
        assert!(started.elapsed() < DRAIN_GRACE + Duration::from_secs(3), "took {:?}", started.elapsed());
    }

    /// The agent the tree test starts: it starts a child, says which, and
    /// waits.
    #[test]
    #[ignore]
    fn tree_parent() {
        if std::env::var("AIDE_TEST_TREE").as_deref() != Ok("parent") {
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let c = std::process::Command::new(exe)
            .args(["proc::tests::unix::tree_child", "--exact", "--ignored", "-q"])
            .env("AIDE_TEST_TREE", "child")
            .stdout(std::process::Stdio::null())
            .spawn();
        match c {
            Ok(c) => println!("child {}", c.id()),
            Err(e) => {
                println!("error {e}");
                std::process::exit(1);
            }
        }
        std::thread::sleep(Duration::from_secs(3600));
    }

    #[test]
    #[ignore]
    fn tree_child() {
        if std::env::var("AIDE_TEST_TREE").as_deref() == Ok("child") {
            std::thread::sleep(Duration::from_secs(3600));
        }
    }

    fn running(pid: i32) -> bool {
        alive(pid)
    }

    /// Stopping an agent ends its whole tree, its tools included (process
    /// groups on Unix; Windows' job objects are M6's).
    #[tokio::test]
    async fn stop_ends_the_tree() {
        let exe = std::env::current_exe().unwrap();
        let mut env: Vec<String> = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
        env.push("AIDE_TEST_TREE=parent".into());
        let p = Proc::start(
            exe.to_str().unwrap(),
            &s(&["proc::tests::unix::tree_parent", "--exact", "--ignored", "--nocapture", "-q"]),
            "",
            Some(&env),
        )
        .unwrap();
        let child = Arc::new(Mutex::new(None));
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let q = p.clone();
        let c = child.clone();
        tokio::spawn(async move {
            let _ = q
                .lines(|b| {
                    if let Some(pid) = String::from_utf8_lossy(b).strip_prefix("child ") {
                        let n: i32 = pid.trim().parse().unwrap_or(0);
                        *c.lock().unwrap() = Some(n);
                        let _ = tx.try_send(n);
                    }
                })
                .await;
        });
        let done = p.done();
        let pid = tokio::select! {
            Some(n) = rx.recv() => n,
            _ = done.wait() => panic!("the agent exited: {:?}, {}", p.err(), p.stderr_tail()),
            _ = tokio::time::sleep(Duration::from_secs(20)) => panic!("no child"),
        };
        assert!(running(pid), "child {pid} is not running");
        p.stop(Duration::from_secs(1)).await;
        let deadline = Instant::now() + Duration::from_secs(10);
        while running(pid) || running(p.pgid()) {
            assert!(Instant::now() < deadline, "still running: agent {}, child {pid}", p.pgid());
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::*;

    /// An agent that exited, its process tree released and its output still
    /// being drained.
    async fn released() -> Proc {
        let p = Proc::start("cmd.exe", &s(&["/c", "exit 0"]), "", None).unwrap();
        for _ in 0..1000 {
            if *lock(&p.0.group) {
                return p;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the job was not released");
    }

    /// Ending an agent whose tree was released already leaves its pid
    /// alone: another agent may have it by then (工单 #239 P-L02).
    #[tokio::test]
    async fn pl02_a_released_trees_pid_is_left_alone() {
        let p = released().await;
        p.stop(Duration::ZERO).await;
        assert!(!crate::proc_windows::killed(p.0.pid), "stop marked the pid cancelled");

        // As does an over-long line, read once the tree was released.
        let p = released().await;
        *lock(&p.0.stdout) = Some(Box::new(std::io::Cursor::new(vec![b'x'; MAX_LINE + 1])));
        assert!(p.lines(|_| {}).await.is_err());
        assert!(!crate::proc_windows::killed(p.0.pid), "an over-long line marked the pid cancelled");
        p.done().wait().await;
    }
}
