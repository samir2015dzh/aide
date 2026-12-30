//! `sessions.go` 4933–5120: the janitor, which stops a start or a turn
//! that stalled and lets idle agent processes go; what closing the machine
//! does to the agents still running; and the watchdog's judgement of a
//! running turn (stalled).

use super::*;
use crate::metrics::M;

/// Go's `time.Duration.String`: "1h2m3.5s", "2m0s", "40ms", "0s".
pub(crate) fn go_duration(d: Duration) -> String {
    let ns = d.as_nanos();
    if ns == 0 {
        return "0s".into();
    }
    // digits of a fraction of div, its trailing zeros dropped.
    let frac = |n: u128, div: u128| -> String {
        let (i, f) = (n / div, n % div);
        if f == 0 {
            return i.to_string();
        }
        let width = div.ilog10() as usize;
        format!("{i}.{}", format!("{f:0width$}").trim_end_matches('0'))
    };
    if ns < 1_000_000_000 {
        let (unit, div) = match ns {
            n if n < 1_000 => ("ns", 1),
            n if n < 1_000_000 => ("µs", 1_000),
            _ => ("ms", 1_000_000),
        };
        return format!("{}{unit}", frac(ns, div));
    }
    let secs = ns / 1_000_000_000;
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    let mut out = String::new();
    if h > 0 {
        out += &format!("{h}h");
    }
    if h > 0 || m > 0 {
        out += &format!("{m}m");
    }
    out + &frac(s * 1_000_000_000 + ns % 1_000_000_000, 1_000_000_000) + "s"
}

impl Sessions {
    /// `Janitor`: every janitor_every until stop, the live sessions are
    /// looked at: a start that takes too long is stopped, a running turn
    /// that stalled is stopped, the questions of one that waits expire,
    /// and an idle agent process is let go.
    pub(crate) async fn janitor(self: Arc<Self>, stop: tokio_util::sync::CancellationToken) {
        let every = *self.janitor_every.lock().unwrap();
        let every = if every.is_zero() { JANITOR_EVERY } else { every };
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        loop {
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = tick.tick() => {}
            }
            self.janitor_pass(SystemTime::now());
            self.sweep_continues(SystemTime::now()).await;
        }
    }

    /// One look of the janitor's at the live sessions, at now.
    pub(crate) fn janitor_pass(&self, now: SystemTime) {
        for l in self.all_live() {
            let (st, ps, idle_since, background, stop_start, prep_started, auto_warm, warming) = {
                let mut g = l.mu.lock().unwrap();
                let auto = g.continuing.is_empty() && self.maybe_auto_warm_locked(&mut g, now);
                (
                    g.row.status,
                    g.sess.clone(),
                    g.idle_since,
                    !g.row.background.is_empty(),
                    g.prep_cancel.clone(),
                    g.prep_started,
                    auto,
                    g.warming,
                )
            };
            if auto_warm {
                self.run_auto_warm(&l);
                continue;
            }
            let since = |t: SystemTime| now.duration_since(t).unwrap_or_default();
            if st == PREPARING {
                let lim = self.limits.start_timeout;
                if !lim.is_zero()
                    && let Some(c) = stop_start
                    && since(prep_started) > lim
                {
                    self.warn("stopping a stalled start", &[("session", l.id.clone())]);
                    M.watchdog.inc();
                    let f = Failure::new(
                        FailureKind::FAILURE_KIND_STALLED,
                        format!("the session did not finish starting in {}", go_duration(lim)),
                    );
                    l.mu.lock().unwrap().prep_cause = Some(f);
                    c.cancel();
                }
            } else if st == WAITING_INPUT {
                // Not stalled: waiting for an answer.
                if let Some(me) = self.arc() {
                    let l = l.clone();
                    go(async move { me.expire_questions(&l, now).await });
                }
            } else if st == RUNNING {
                if let Some(mut f) = self.stalled(&l, ps.as_ref(), now) {
                    // What it was doing goes with the failure, or nobody can
                    // tell once the process is gone.
                    let reason = f.message.clone();
                    let mut d = aide_provider::Diagnosis::default();
                    if let Some(ps) = &ps {
                        d = ps.diagnose();
                        let what = d.to_string();
                        if !what.is_empty() {
                            f.message += &format!("; {what}");
                        }
                    }
                    self.warn(
                        "stopping a stalled turn",
                        &[
                            ("session", l.id.clone()),
                            ("reason", reason),
                            ("running", d.running.join(", ")),
                            ("stderr", d.stderr.clone()),
                        ],
                    );
                    M.watchdog.inc();
                    match &ps {
                        Some(ps) => self.interrupt_turn(&l, ps, f),
                        None => self.stop_turn(&l, None, f, CRASHED),
                    }
                }
            } else if st == IDLE || st == CRASHED {
                // The session never ends by itself; only its idle agent
                // process goes, and the next message resumes it. One with
                // work running in the background is kept longer: the work
                // would stop with it. The session's own record counts too,
                // as the agent can say its work ended a moment before the
                // session hears of it and of the turn it begins for it.
                let mut ttl = self.limits.idle_process_ttl;
                let bg = background || ps.as_ref().and_then(|p| p.as_backgrounder()).is_some_and(|b| b.background());
                if bg {
                    ttl = ttl.max(self.limits.background_process_ttl);
                }
                let Some(ps) = ps else { continue };
                if warming || since(idle_since) <= ttl {
                    continue;
                }
                let reap = {
                    let mut g = l.mu.lock().unwrap();
                    // Still idle since then: not woken meanwhile (工单 #299).
                    let reap = !g.warming
                        && g.sess.as_ref().is_some_and(|s| same_sess(s, &ps))
                        && g.row.status == st
                        && g.idle_since == idle_since;
                    if reap {
                        g.sess = None;
                        g.row.pgid = 0;
                        if g.bg_proc.as_ref().is_some_and(|b| same_sess(b, &ps)) {
                            g.bg_stop = "idle".into();
                        }
                    }
                    reap
                };
                if reap {
                    self.info(
                        "idle agent process let go",
                        &[
                            ("session", l.id.clone()),
                            ("pid", ps.pgid().to_string()),
                            ("idle", go_duration(Duration::from_secs(since(idle_since).as_secs()))),
                        ],
                    );
                    self.store_quietly(&l); // its group forgotten (工单 #239 S-01)
                    go(async move {
                        let _ = ps.close().await;
                    });
                }
            }
        }
    }

    /// `closeProcesses`: all live agent processes stop as the machine
    /// closes, so child processes do not outlive the machine or hold
    /// worktree folders open on Windows; detaching l.sess first leaves the
    /// stored session state as it is. It waits for them, and for the
    /// starts being prepared.
    pub(crate) async fn close_processes(&self) {
        {
            let _g = self.dispatch_mu.lock().unwrap();
            self.closing.store(true, Ordering::SeqCst);
        }
        let mut closes = Vec::new();
        let mut stopped = Vec::new();
        for l in self.all_live() {
            let (stop_start, ps) = {
                let mut st = l.mu.lock().unwrap();
                let stop_start = st.prep_cancel.clone();
                let ps = st.sess.take();
                if st.row.pgid != 0 {
                    st.row.pgid = 0;
                    stopped.push(l.clone());
                }
                if let Some(t) = st.retry_timer.take() {
                    t.abort();
                }
                if stop_start.is_some() {
                    st.prep_cause = Some(Failure::new(FailureKind::FAILURE_KIND_START_FAILED, "context canceled"));
                }
                (stop_start, ps)
            };
            if let Some(c) = stop_start {
                c.cancel();
            }
            if let Some(ps) = ps {
                closes.push(tokio::spawn(async move {
                    let _ = ps.close().await;
                }));
            }
        }
        for c in closes {
            let _ = c.await;
        }
        self.preparing.close();
        self.preparing.wait().await;
        // Stored forgotten before the store closes: the next start kills
        // nothing by the numbers of these ended agents (工单 #239 S-01).
        for l in stopped {
            self.store_quietly(&l);
        }
    }

    /// close_processes for a close that cannot wait (Machine::close): the
    /// processes are let go and told to stop, the starts cancelled; what
    /// they stored stays.
    pub(crate) fn detach_processes(&self) {
        {
            let _g = self.dispatch_mu.lock().unwrap();
            self.closing.store(true, Ordering::SeqCst);
        }
        for l in self.all_live() {
            let (stop_start, ps) = {
                let mut st = l.mu.lock().unwrap();
                if let Some(t) = st.retry_timer.take() {
                    t.abort();
                }
                (st.prep_cancel.clone(), st.sess.take())
            };
            if let Some(c) = stop_start {
                c.cancel();
            }
            if let Some(ps) = ps {
                go(async move {
                    let _ = ps.close().await;
                });
            }
        }
    }

    /// `stalled`: whether a running turn stopped making progress, and why.
    /// Progress is any output of the agent's (ps.last_activity) or event; a
    /// running tool gets the tool window, as many tools are silent while
    /// they work.
    pub(crate) fn stalled(
        &self,
        l: &Live,
        ps: Option<&Arc<dyn aide_provider::Session>>,
        now: SystemTime,
    ) -> Option<Failure> {
        let (mut last, turn_started, proc_started, last_err, last_err_at, tool) = {
            let st = l.mu.lock().unwrap();
            if st.finishing || st.retry_timer.is_some() {
                // Waiting to retry is not a stall.
                return None;
            }
            (
                st.last_progress,
                st.turn_started,
                st.proc_started.unwrap_or(SystemTime::UNIX_EPOCH),
                st.last_err.clone(),
                st.last_err_at,
                st.tools.values().next().cloned().unwrap_or_default(),
            )
        };
        let mut out = SystemTime::UNIX_EPOCH;
        if let Some(ps) = ps {
            out = ps.last_activity().unwrap_or(SystemTime::UNIX_EPOCH);
            if out > last {
                last = out;
            }
        }
        let since = |t: SystemTime| now.duration_since(t).unwrap_or_default();
        let lim = self.limits;
        let stall = |msg: String| -> Failure {
            if let Some(e) = &last_err
                && last_err_at > last
                && e.kind != FailureKind::FAILURE_KIND_UNKNOWN
            {
                // It was stuck on this (retrying a connection, say): said.
                return Failure {
                    kind: e.kind,
                    message: format!("{msg}; last error: {}", e.message),
                    http_status: e.http_status,
                    ..Default::default()
                };
            }
            Failure::new(FailureKind::FAILURE_KIND_STALLED, msg)
        };
        if !lim.turn_timeout.is_zero() && since(turn_started) > lim.turn_timeout {
            return Some(Failure::new(
                FailureKind::FAILURE_KIND_TIMEOUT,
                format!("the turn exceeded the {} limit", go_duration(lim.turn_timeout)),
            ));
        }
        if ps.is_some()
            && out < proc_started
            && !lim.first_output_timeout.is_zero()
            && since(proc_started) > lim.first_output_timeout
        {
            return Some(stall(format!(
                "the agent produced no output for {} after starting",
                go_duration(lim.first_output_timeout)
            )));
        }
        if !tool.is_empty() {
            if !lim.tool_timeout.is_zero() && since(last) > lim.tool_timeout {
                let t = aide_provider::truncate(&tool, 200).0;
                return Some(stall(format!("no output for {} while running {t}", go_duration(lim.tool_timeout))));
            }
            return None;
        }
        if !lim.idle_timeout.is_zero() && since(last) > lim.idle_timeout {
            return Some(stall(format!("no output from the agent for {}", go_duration(lim.idle_timeout))));
        }
        None
    }
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn durations_as_go_says_them() {
        for (d, want) in [
            (Duration::ZERO, "0s"),
            (Duration::from_millis(40), "40ms"),
            (Duration::from_micros(1500), "1.5ms"),
            (Duration::from_secs(30), "30s"),
            (Duration::from_secs(120), "2m0s"),
            (Duration::from_secs(90), "1m30s"),
            (Duration::from_secs(3600), "1h0m0s"),
            (Duration::from_millis(2500), "2.5s"),
            (Duration::from_secs(7322), "2h2m2s"),
        ] {
            assert_eq!(go_duration(d), want);
        }
    }
}
