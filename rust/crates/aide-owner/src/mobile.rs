//! `internal/mobile`: the owner role as the phone app runs it. The app
//! starts a [`Core`] with its data directory; the core opens the owner
//! there (one that can never be an execution machine) and serves
//! LocalService on a loopback port, each call bearing the token the core
//! made. The app pauses the core when it leaves the front (the relay
//! connection and the port go) and resumes it when it comes back (on the
//! same port when it is free), and tells it when the network changed.

use std::sync::{Arc, Mutex};

use rand_core::{OsRng, RngCore};
use tokio_util::sync::CancellationToken;

use crate::localapi::{LocalBody, LocalHandler, serve_conn};
use crate::owner::{Config, Log};
use crate::profiles::Device;
use crate::{Error, plain};

/// `Core`: the owner role and its local API on the loopback, as the app
/// keeps it.
pub struct Core {
    o: Arc<Device>,
    token: String,
    log: Log,
    h: LocalHandler,
    /// `lifeMu`: Resume, Pause and Close, one at a time end to end.
    life: tokio::sync::Mutex<()>,
    /// `mu` and what it guards.
    st: Mutex<State>,
    /// `srv.Close`: ends every connection served.
    srv: CancellationToken,
    conns: tokio_util::task::TaskTracker,
}

#[derive(Default)]
struct State {
    port: u16,
    closed: bool,
    /// The listener's accept loop, while in front (listen); its end closes
    /// the listener.
    ln: Option<CancellationToken>,
    /// The owner's run, while it runs: its end and the task.
    run: Option<(CancellationToken, tokio::task::JoinHandle<()>)>,
}

/// What a call without the core's token is answered.
const UNAUTHENTICATED: &str = r#"{"code":"unauthenticated","message":"missing or wrong token"}"#;

/// Go's net.Listen error text: `listen tcp ADDR: bind: ...`.
fn listen_error(addr: &str, e: &std::io::Error) -> String {
    format!("listen tcp {addr}: bind: {}", aide_base::gofile::errno_text(e))
}

impl Core {
    /// `Start` opens the owner under dir/owner and serves its local API on
    /// a loopback port, then resumes it (runs it, in front).
    pub async fn start(dir: impl AsRef<std::path::Path>, log: Log) -> Result<Arc<Core>, Error> {
        let mut cfg = Config::new(dir.as_ref().join("owner"));
        cfg.log = log.clone();
        cfg.no_local_machine = true;
        let o = Device::open(cfg)?;
        let mut b = [0u8; 32];
        OsRng.fill_bytes(&mut b);
        let token: String = b.iter().map(|x| format!("{x:02x}")).collect();
        let ln = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(ln) => ln,
            Err(e) => {
                o.close();
                return Err(plain(listen_error("127.0.0.1:0", &e)));
            }
        };
        let port = ln.local_addr().map(|a| a.port()).unwrap_or_default();
        let h = o.local_handler();
        let c = Arc::new(Core {
            o,
            token,
            log,
            h,
            life: Default::default(),
            st: Mutex::new(State { port, ..Default::default() }),
            srv: CancellationToken::new(),
            conns: tokio_util::task::TaskTracker::new(),
        });
        {
            let mut st = c.st.lock().unwrap();
            c.serve_locked(&mut st, ln);
        }
        c.resume().await;
        Ok(c)
    }

    /// `Port`: where the local API is served now.
    pub fn port(&self) -> u16 {
        self.st.lock().unwrap().port
    }

    /// `Token`: what each call sends, as `Authorization: Bearer <token>`.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// The owner the core runs.
    pub fn device(&self) -> &Arc<Device> {
        &self.o
    }

    /// `listenLocked` listens again, on the port it had when it is free,
    /// else on a fresh one.
    fn listen_locked(self: &Arc<Self>, st: &mut State) {
        if st.ln.is_some() {
            return;
        }
        let addr = format!("127.0.0.1:{}", st.port);
        let ln = match std::net::TcpListener::bind(&addr) {
            Ok(ln) => ln,
            Err(e) => {
                (self.log)(
                    "WARN",
                    "previous local API port unavailable; binding a fresh port",
                    &[("port", st.port.to_string()), ("err", listen_error(&addr, &e))],
                );
                match std::net::TcpListener::bind("127.0.0.1:0") {
                    Ok(ln) => ln,
                    Err(e) => {
                        (self.log)("ERROR", "local API not served", &[("err", listen_error("127.0.0.1:0", &e))]);
                        return;
                    }
                }
            }
        };
        let ln = match ln.set_nonblocking(true).and_then(|_| tokio::net::TcpListener::from_std(ln)) {
            Ok(ln) => ln,
            Err(e) => {
                (self.log)("ERROR", "local API not served", &[("err", e.to_string())]);
                return;
            }
        };
        st.port = ln.local_addr().map(|a| a.port()).unwrap_or(st.port);
        self.serve_locked(st, ln);
    }

    /// `serveLocked` serves the local API on ln until it is closed.
    fn serve_locked(self: &Arc<Self>, st: &mut State, ln: tokio::net::TcpListener) {
        let stop = CancellationToken::new();
        st.ln = Some(stop.clone());
        let c = self.clone();
        tokio::spawn(async move {
            loop {
                let conn = tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = c.srv.cancelled() => return,
                    a = ln.accept() => a,
                };
                match conn {
                    Ok((conn, _)) => {
                        let _ = conn.set_nodelay(true);
                        let (c2, srv) = (c.clone(), c.srv.clone());
                        c.conns.spawn(async move {
                            tokio::select! {
                                _ = srv.cancelled() => {}
                                _ = serve_conn(conn, c2.authorized()) => {}
                            }
                        });
                    }
                    Err(e) => {
                        // Go's Serve ends on an error accepting; a passing
                        // one (too many files) is retried there too.
                        if matches!(e.kind(), std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::Interrupted) {
                            continue;
                        }
                        (c.log)("ERROR", "local API stopped", &[("err", e.to_string())]);
                        return;
                    }
                }
            }
        });
    }

    /// The local API behind the token check (`authorize`).
    fn authorized(self: &Arc<Self>) -> LocalHandler {
        let want = format!("Bearer {}", self.token).into_bytes();
        self.h.clone().with_check(Arc::new(move |req: &http::request::Parts| {
            let got = req.headers.get(http::header::AUTHORIZATION).map(|v| v.as_bytes()).unwrap_or_default();
            if constant_time_eq(got, &want) {
                return None;
            }
            let mut res = http::Response::new(LocalBody::full(UNAUTHENTICATED));
            *res.status_mut() = http::StatusCode::UNAUTHORIZED;
            res.headers_mut().insert(http::header::CONTENT_TYPE, http::HeaderValue::from_static("application/json"));
            Some(res)
        }))
    }

    /// `Resume`: the app came to the front: the local API is served again
    /// and the owner runs.
    pub async fn resume(self: &Arc<Self>) {
        let _life = self.life.lock().await;
        let mut st = self.st.lock().unwrap();
        if st.closed {
            return;
        }
        self.listen_locked(&mut st);
        if st.run.is_some() {
            return;
        }
        let ctx = CancellationToken::new();
        let o = self.o.clone();
        let run = ctx.clone();
        let task = tokio::spawn(async move { o.run(run).await });
        st.run = Some((ctx, task));
    }

    /// `Pause`: the app left the front: the port is let go and the owner
    /// stops, once it has.
    pub async fn pause(&self) {
        let _life = self.life.lock().await;
        self.pause_locked().await;
    }

    async fn pause_locked(&self) {
        let run = {
            let mut st = self.st.lock().unwrap();
            if let Some(ln) = st.ln.take() {
                ln.cancel();
            }
            st.run.take()
        };
        self.o.pause();
        if let Some((ctx, task)) = run {
            ctx.cancel();
            let _ = task.await;
        }
    }

    /// `Close` stops the core for good. Twice is once.
    pub async fn close(&self) {
        let _life = self.life.lock().await;
        {
            let mut st = self.st.lock().unwrap();
            if st.closed {
                return;
            }
            st.closed = true;
        }
        self.pause_locked().await;
        self.srv.cancel();
        self.conns.close();
        self.conns.wait().await;
        self.o.close();
    }

    /// `Reconnect`: the network changed: the relay connection is made
    /// again now.
    pub fn reconnect(&self) {
        self.o.reconnect();
    }

    /// `PathChanged`: the network path changed (the app's monitor).
    pub fn path_changed(&self) {
        self.o.path_changed();
    }
}

/// `Logger` (logger.go): the core's log, as the app keeps it: slog's text
/// lines on stderr and in dataDir/logs/core.log (made 0600 in a folder made
/// 0700, appended to; set aside as core.log.1 once past 5 MiB, when the core
/// starts), so a phone's log can be read back after the fact.
pub fn logger(data_dir: impl AsRef<std::path::Path>) -> Log {
    use std::io::Write;
    let dir = data_dir.as_ref().join("logs");
    let _ = aide_base::gofile::mkdir_all(&dir, 0o700);
    let path = dir.join("core.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 5 << 20) {
        let mut old = path.clone().into_os_string();
        old.push(".1");
        let _ = std::fs::rename(&path, old);
    }
    let mut open = std::fs::OpenOptions::new();
    open.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let file = open.open(&path).ok().map(Mutex::new);
    Arc::new(move |level, msg, args| {
        if level == "DEBUG" {
            return; // below slog's default level
        }
        let line = text_line(&slog_time(), level, msg, args);
        let _ = std::io::stderr().write_all(line.as_bytes());
        if let Some(f) = &file {
            let _ = f.lock().unwrap_or_else(|e| e.into_inner()).write_all(line.as_bytes());
        }
    })
}

/// The time as slog's text handler writes it: RFC 3339 with milliseconds,
/// in local time ("Z" for UTC).
fn slog_time() -> String {
    let now = jiff::Zoned::now();
    let off = now.offset().seconds();
    let zone = if off == 0 {
        "Z".to_string()
    } else {
        let a = off.unsigned_abs();
        format!("{}{:02}:{:02}", if off < 0 { '-' } else { '+' }, a / 3600, a / 60 % 60)
    };
    format!("{}{zone}", now.strftime("%Y-%m-%dT%H:%M:%S%.3f"))
}

/// One record as slog.TextHandler writes it: `time=… level=… msg=… k=v…`.
fn text_line(time: &str, level: &str, msg: &str, args: &[(&str, String)]) -> String {
    let mut line = format!("time={time} level={level} msg={}", text_value(msg));
    for (k, v) in args {
        line.push_str(&format!(" {}={}", text_value(k), text_value(v)));
    }
    line.push('\n');
    line
}

/// slog's text value: as is, or quoted (strconv.Quote) where its
/// needsQuoting says so: empty, a space, '=', '"', a control character, or
/// a rune that is a space or not printable.
fn text_value(s: &str) -> String {
    let quote = s.is_empty()
        || s.chars().any(|c| {
            if c.is_ascii() {
                c != '\\' && (c == ' ' || c == '=' || c == '"' || (c as u32) < 0x20)
            } else {
                c.is_whitespace() || !aide_base::unicode::is_print(c)
            }
        });
    if quote { aide_base::goquote::quote(s) } else { s.to_string() }
}

/// `subtle.ConstantTimeCompare`: equal, in a time that depends on the
/// lengths alone.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quiet() -> Log {
        Arc::new(|_, _, _| {})
    }

    async fn get(port: u16, token: Option<&str>) -> std::io::Result<(u16, String)> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut c = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
        c.write_all(format!("GET / HTTP/1.1\r\nHost: x\r\n{auth}Connection: close\r\n\r\n").as_bytes()).await?;
        let mut b = String::new();
        c.read_to_string(&mut b).await?;
        let status = b.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        Ok((status, b))
    }

    /// logger.go's lines, as slog.TextHandler writes them.
    #[test]
    fn text_lines_as_slog_writes_them() {
        let line = text_line(
            "2026-12-28T10:00:00.000Z",
            "WARN",
            "relay connection lost",
            &[
                ("err", "dial tcp: i/o timeout".into()),
                ("n", "3".into()),
                ("empty", String::new()),
                ("q", "a=\"b\"".into()),
            ],
        );
        assert_eq!(
            line,
            "time=2026-12-28T10:00:00.000Z level=WARN msg=\"relay connection lost\" err=\"dial tcp: i/o timeout\" n=3 empty=\"\" q=\"a=\\\"b\\\"\"\n"
        );
        assert_eq!(text_value("plain"), "plain");
        assert_eq!(text_value("tab\there"), "\"tab\\there\"");
        assert_eq!(text_value("back\\slash"), "back\\slash");
    }

    /// Logger keeps core.log in dataDir/logs, and sets a big one aside.
    #[test]
    fn logger_writes_core_log() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join("core.log"), vec![b'x'; (5 << 20) + 1]).unwrap();
        let log = logger(dir.path());
        log("INFO", "core started", &[("port", "1234".into())]);
        log("DEBUG", "not written", &[]);
        assert_eq!(std::fs::metadata(logs.join("core.log.1")).unwrap().len(), (5 << 20) + 1);
        let got = std::fs::read_to_string(logs.join("core.log")).unwrap();
        assert!(got.contains(" level=INFO msg=\"core started\" port=1234\n"), "{got}");
        assert!(!got.contains("not written"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(logs.join("core.log")).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    /// TestResumeFallsBackWhenPreviousPortOccupied.
    #[tokio::test(flavor = "multi_thread")]
    async fn resume_falls_back_when_previous_port_occupied() {
        let dir = tempfile::tempdir().unwrap();
        let c = Core::start(dir.path(), quiet()).await.unwrap();
        let orig = c.port();
        c.pause().await;
        // Occupy the previous port while paused.
        let Ok(_blocker) = std::net::TcpListener::bind(("127.0.0.1", orig)) else {
            c.close().await;
            return; // could not occupy it
        };
        c.resume().await;
        let new = c.port();
        assert!(new != 0 && new != orig, "Resume did not switch to a fresh port: orig={orig} new={new}");
        let (status, _) = get(new, Some(c.token())).await.expect("new loopback port unreachable");
        assert_ne!(status, 0);
        c.close().await;
    }

    /// TestConcurrentPauseResumeAndClose.
    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_pause_resume_and_close() {
        let dir = tempfile::tempdir().unwrap();
        let c = Core::start(dir.path(), quiet()).await.unwrap();
        let c2 = c.clone();
        let other = tokio::spawn(async move {
            for _ in 0..5 {
                c2.pause().await;
                c2.resume().await;
            }
        });
        for _ in 0..5 {
            c.pause().await;
            c.resume().await;
        }
        other.await.unwrap();
        assert_ne!(c.port(), 0, "expected active loopback port after Pause/Resume cycles");
        c.close().await;
        c.close().await; // idempotent
    }

    /// The token check (`authorize`): none or a wrong one is refused as Go
    /// refuses it; the right one reaches the service.
    #[tokio::test(flavor = "multi_thread")]
    async fn token_is_checked() {
        let dir = tempfile::tempdir().unwrap();
        let c = Core::start(dir.path(), quiet()).await.unwrap();
        for bad in [None, Some("nope")] {
            let (status, body) = get(c.port(), bad).await.unwrap();
            assert_eq!(status, 401, "{body}");
            assert!(body.contains("Content-Type: application/json") || body.contains("content-type: application/json"));
            assert!(body.ends_with(UNAUTHENTICATED), "{body}");
        }
        let (status, _) = get(c.port(), Some(c.token())).await.unwrap();
        assert_ne!(status, 401);
        c.close().await;
    }
}
