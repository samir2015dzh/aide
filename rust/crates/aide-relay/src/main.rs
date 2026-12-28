//! Command aide-relay runs the self-hosted Aide relay: the Rust build of
//! `cmd/aide-relay` (工单 #320). Its commands, flags, environment and
//! texts are the Go command's.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_relay::{Config, Server, env, gofmt, log};
use clap::{Args, Parser, Subcommand};
use tokio::net::TcpListener;

#[derive(Parser)]
#[command(name = "aide-relay", about = "Aide server: the owner's account, and where devices, machines and agents meet")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the relay
    Serve(ServeArgs),
    /// Print the setup code of a server not set up yet
    #[command(name = "setup-code", alias = "claim-code")]
    SetupCode(SetupCodeArgs),
    /// Set the account's password here on the server, for when it is forgotten: every device and agent that logged in is signed out
    #[command(
        long_about = "Set the account's password on the server's own computer, for when it\nis forgotten. It reads the new password from stdin. Every device and agent\nthat logged in is signed out (machines stay); log in again with the new\npassword. Restart the server afterwards, so that it signs them out at once.",
        after_help = "Example:\n  docker exec -i aide-relay aide-relay password --account me < new-password.txt"
    )]
    Password(PasswordArgs),
    /// Print the MCP address of a relay serving MCP (serve --mcp), with its key
    #[command(name = "mcp-url")]
    McpUrl(McpUrlArgs),
}

#[derive(Args)]
struct DataDir {
    /// data directory
    #[arg(long = "data-dir")]
    data_dir: Option<PathBuf>,
}

impl DataDir {
    fn get(&self) -> PathBuf {
        self.data_dir.clone().unwrap_or_else(|| PathBuf::from(env::or("RELAY_DATA", "./relay-data")))
    }
}

#[derive(Args)]
struct Ttl {
    /// how long a new setup code is taken; then aide-relay setup-code prints a new one, and the old one is refused (0: forever; or AIDE_RELAY_SETUP_CODE_TTL)
    #[arg(long = "setup-code-ttl")]
    setup_code_ttl: Option<String>,
}

impl Ttl {
    /// The flag, else the environment's (ignored if it is not a duration),
    /// else 1h. A flag that is not a duration is cobra's error.
    fn get(&self) -> Result<Duration, String> {
        match &self.setup_code_ttl {
            Some(v) => gofmt::parse_duration(v)
                .map_err(|e| format!("invalid argument {} for \"--setup-code-ttl\" flag: {e}", gofmt::go_quote(v))),
            None => Ok(env::duration("RELAY_SETUP_CODE_TTL", Duration::from_secs(3600))),
        }
    }
}

#[derive(Args)]
struct ServeArgs {
    #[command(flatten)]
    data: DataDir,
    /// listen address (plain HTTP or with --tls-cert)
    #[arg(long, default_value = ":8080")]
    listen: String,
    /// serve HTTPS on :443 with an automatic Let's Encrypt certificate for this domain (or AIDE_RELAY_DOMAIN)
    #[arg(long)]
    domain: Option<String>,
    /// TLS certificate file
    #[arg(long = "tls-cert", default_value = "")]
    tls_cert: String,
    /// TLS key file
    #[arg(long = "tls-key", default_value = "")]
    tls_key: String,
    /// serve /metrics on this loopback address
    #[arg(long = "debug-addr", default_value = "")]
    debug_addr: String,
    /// also serve MCP at <public URL>/mcp/<key> for remote agent products (Claude, ChatGPT, Codex, ...); this server then holds the keys of the MCP connections made with your account (or AIDE_RELAY_MCP=1)
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    mcp: Option<bool>,
    /// the URL people reach this relay at, behind a proxy that serves HTTPS (default: from --domain, else the listen address; or AIDE_RELAY_PUBLIC_URL)
    #[arg(long = "public-url")]
    public_url: Option<String>,
    /// addresses or CIDR prefixes, comma-separated, of the reverse proxies in front of this relay: the MCP gateway's per-address limits then count the caller they name in X-Forwarded-For (default none: the peer's address; or AIDE_RELAY_TRUSTED_PROXIES)
    #[arg(long = "trusted-proxy")]
    trusted_proxy: Option<String>,
    /// write notifications to files in this directory instead of sending them (tests)
    #[arg(long = "push-spool", default_value = "", hide = true)]
    push_spool: String,
    #[command(flatten)]
    ttl: Ttl,
}

#[derive(Args)]
struct SetupCodeArgs {
    #[command(flatten)]
    data: DataDir,
    #[command(flatten)]
    ttl: Ttl,
}

#[derive(Args)]
struct PasswordArgs {
    #[command(flatten)]
    data: DataDir,
    /// the account (it may be renamed here)
    #[arg(long)]
    account: Option<String>,
}

#[derive(Args)]
struct McpUrlArgs {
    #[command(flatten)]
    data: DataDir,
    /// make a new key, for when the address got out
    #[arg(long)]
    new: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
    let r = rt.block_on(async {
        match cli.cmd {
            Cmd::Serve(a) => serve(a).await,
            Cmd::SetupCode(a) => setup_code(a),
            Cmd::Password(a) => password(a).await,
            Cmd::McpUrl(a) => mcp_url(a),
        }
    });
    // The relay's tasks that are left (keep-alive connections) go with the runtime.
    rt.shutdown_timeout(Duration::from_millis(100));
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn serve(a: ServeArgs) -> Result<(), String> {
    let data_dir = a.data.get();
    let domain = a.domain.clone().unwrap_or_else(|| env::get("RELAY_DOMAIN"));
    let public_url = a.public_url.clone().unwrap_or_else(|| env::get("RELAY_PUBLIC_URL"));
    let with_mcp = a.mcp.unwrap_or_else(|| env::bool("RELAY_MCP"));
    let n = raise_no_file();
    if n > 0 {
        log::info("open file limit", &[("soft", n.to_string())]);
    }
    if !a.debug_addr.is_empty() {
        let addr = a.debug_addr.clone();
        tokio::spawn(async move {
            let e = serve_debug(&addr).await;
            log::warn("debug server stopped", &[("err", e)]);
        });
    }
    let mut mcp = String::new();
    if with_mcp {
        let public = if public_url.is_empty() {
            default_public_url(&domain, &a.tls_cert, &a.listen)
        } else {
            public_url.clone()
        };
        mcp = mcp_address(&data_dir, public.trim_end_matches('/'), false)?;
    }
    let srv = Server::open(Config {
        data_dir: data_dir.clone(),
        push_spool: (!a.push_spool.is_empty()).then(|| PathBuf::from(&a.push_spool)),
        setup_code_ttl: a.ttl.get()?,
        mcp_url: mcp.clone(),
        ..Default::default()
    })?;
    let r = run(&a, &srv, &data_dir, &domain, &public_url, &mcp).await;
    if tokio::time::timeout(Duration::from_secs(5), srv.close()).await.is_err() {
        log::warn("relay: connections still open after 5s; exiting", &[]);
    }
    r
}

async fn run(
    a: &ServeArgs,
    srv: &Arc<Server>,
    data_dir: &Path,
    domain: &str,
    public_url: &str,
    mcp: &str,
) -> Result<(), String> {
    let public =
        if public_url.is_empty() { default_public_url(domain, &a.tls_cert, &a.listen) } else { public_url.to_string() };
    // Without a domain or an HTTPS proxy: say what that leaves open. (The Go
    // relay's text also speaks of sessions; this one says only what the
    // network sees.)
    if !public.starts_with("https://") {
        eprint!(
            "\n  Plain HTTP, not encrypted on the way: the setup code, the account's\n  password as it logs in, and which machines are online can be seen on the\n  network.\n  For HTTPS, give it a domain (AIDE_RELAY_DOMAIN, --domain), or put an HTTPS\n  proxy in front and set AIDE_RELAY_PUBLIC_URL (--public-url).\n"
        );
        if !mcp.is_empty() {
            eprintln!("  Claude, ChatGPT and other MCP apps need HTTPS: they won't connect.");
        }
    }
    let (code, until) = srv.setup_code_until()?;
    if !code.is_empty() {
        eprint!(
            "\n  This server is not set up yet.\n  Setup code: {code}{}\n  In the Aide app, choose Set Up a New Server, and type it with the account\n  and password the server will keep.\n\n",
            setup_code_valid(until)
        );
    }
    let stop = shutdown_signal();
    tokio::pin!(stop);
    let mut gw = None;
    if !mcp.is_empty() {
        let list = a.trusted_proxy.clone().unwrap_or_else(|| env::get("RELAY_TRUSTED_PROXIES"));
        let proxies = parse_prefixes(&list).map_err(|e| format!("--trusted-proxy: {e}"))?;
        gw = Some(srv.start_gateway(mcp, proxies)?);
    }
    // Each case binds its address before it says it listens: tests and
    // scripts wait for that line.
    if !domain.is_empty() {
        let tls = acme(domain, &data_dir.join("acme"))?;
        tokio::spawn(serve_http01(domain.to_string()));
        let ln = bind(":443").await?;
        log::info(
            "relay listening",
            &[("addr", ":443".into()), ("domain", domain.into()), ("relay", srv.relay_id().into())],
        );
        tokio::select! {
            _ = accept_tls(srv, ln, tls) => {}
            _ = &mut stop => {}
        }
    } else if !a.tls_cert.is_empty() {
        let tls = static_tls(&a.tls_cert, &a.tls_key)?;
        let ln = bind(&a.listen).await?;
        log::info("relay listening (tls)", &[("addr", a.listen.clone()), ("relay", srv.relay_id().into())]);
        tokio::select! {
            _ = accept_tls(srv, ln, Tls::Static(tls)) => {}
            _ = &mut stop => {}
        }
    } else {
        let ln = bind(&a.listen).await?;
        log::info("relay listening (plain HTTP)", &[("addr", a.listen.clone()), ("relay", srv.relay_id().into())]);
        tokio::select! {
            _ = srv.clone().serve(ln) => {}
            _ = &mut stop => {}
        }
    }
    if let Some(g) = gw {
        g.close().await;
    }
    Ok(())
}

/// SIGTERM or Ctrl-C; then the relay ends its connections (Go: Shutdown
/// with 5s, then Close).
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

/// Go's listen addresses: ":8080" is every interface.
async fn bind(addr: &str) -> Result<TcpListener, String> {
    let a = if addr.starts_with(':') { format!("[::]{addr}") } else { addr.to_string() };
    match TcpListener::bind(&a).await {
        Ok(l) => Ok(l),
        // No IPv6 here: every IPv4 interface.
        Err(_) if addr.starts_with(':') => {
            TcpListener::bind(format!("0.0.0.0{addr}")).await.map_err(|e| format!("listen tcp {addr}: {e}"))
        }
        Err(e) => Err(format!("listen tcp {addr}: {e}")),
    }
}

enum Tls {
    Static(Arc<tokio_rustls::rustls::ServerConfig>),
    Acme { challenge: Arc<tokio_rustls::rustls::ServerConfig>, default: Arc<tokio_rustls::rustls::ServerConfig> },
}

fn provider() -> Arc<tokio_rustls::rustls::crypto::CryptoProvider> {
    Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider())
}

fn static_tls(cert: &str, key: &str) -> Result<Arc<tokio_rustls::rustls::ServerConfig>, String> {
    use tokio_rustls::rustls::pki_types::pem::{self, PemObject};
    use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let certs: Vec<_> = CertificateDer::pem_file_iter(cert)
        .map_err(|e| format!("open {cert}: {e}"))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("tls: {cert}: {e}"))?;
    if certs.is_empty() {
        return Err(format!("tls: failed to find any PEM data in certificate input ({cert})"));
    }
    let key = match PrivateKeyDer::from_pem_file(key) {
        Ok(k) => k,
        Err(pem::Error::NoItemsFound) => return Err(format!("tls: failed to find any PEM data in key input ({key})")),
        Err(pem::Error::Io(e)) => return Err(format!("open {key}: {e}")),
        Err(e) => return Err(format!("tls: {key}: {e}")),
    };
    let mut c = tokio_rustls::rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("tls: {e}"))?;
    c.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(c))
}

/// An automatic Let's Encrypt certificate for domain, kept in dir
/// (TLS-ALPN-01 on :443; Go's autocert also answers http-01 on :80).
fn acme(domain: &str, dir: &Path) -> Result<Tls, String> {
    use futures_util::StreamExt;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut state = rustls_acme::AcmeConfig::new_with_provider([domain], provider())
        .cache(rustls_acme::caches::DirCache::new(dir.to_path_buf()))
        .directory_lets_encrypt(true)
        .state();
    let challenge = state.challenge_rustls_config();
    let mut default = (*state.default_rustls_config()).clone();
    default.alpn_protocols = vec![b"http/1.1".to_vec()];
    tokio::spawn(async move {
        while let Some(ev) = state.next().await {
            match ev {
                Ok(ok) => log::info("relay: certificate", &[("event", format!("{ok:?}"))]),
                Err(e) => log::error("relay: certificate", &[("err", e.to_string())]),
            }
        }
    });
    Ok(Tls::Acme { challenge, default: Arc::new(default) })
}

async fn accept_tls(srv: &Arc<Server>, ln: TcpListener, tls: Tls) {
    let tls = Arc::new(tls);
    loop {
        let Ok((tcp, remote)) = ln.accept().await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let (srv, tls) = (srv.clone(), tls.clone());
        tokio::spawn(async move {
            // The TLS handshake has the header read's 15s.
            let hs = tokio::time::timeout(Duration::from_secs(15), handshake(tcp, &tls)).await;
            if let Ok(Some(conn)) = hs {
                srv.serve_conn_http(conn, remote).await;
            }
        });
    }
}

async fn handshake(
    tcp: tokio::net::TcpStream,
    tls: &Tls,
) -> Option<tokio_rustls::server::TlsStream<tokio::net::TcpStream>> {
    let start = tokio_rustls::LazyConfigAcceptor::new(Default::default(), tcp).await.ok()?;
    match tls {
        Tls::Static(c) => start.into_stream(c.clone()).await.ok(),
        Tls::Acme { challenge, default } => {
            if rustls_acme::is_tls_alpn_challenge(&start.client_hello()) {
                let mut s = start.into_stream(challenge.clone()).await.ok()?;
                let _ = tokio::io::AsyncWriteExt::shutdown(&mut s).await;
                return None;
            }
            start.into_stream(default.clone()).await.ok()
        }
    }
}

/// :80 sends to https (as autocert's HTTPHandler(nil) does for what is not
/// a challenge); what stops it is logged, as Go's serveHTTP01 does.
async fn serve_http01(domain: String) {
    let ln = match bind(":80").await {
        Ok(l) => l,
        Err(e) => {
            log::error(
                "relay: not serving certificate checks: the certificate may not renew",
                &[("addr", ":80".into()), ("err", e)],
            );
            return;
        }
    };
    let _ = domain;
    loop {
        let Ok((tcp, _)) = ln.accept().await else { continue };
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(|req: http::Request<hyper::body::Incoming>| async move {
                let resp = if req.method() != http::Method::GET && req.method() != http::Method::HEAD {
                    http::Response::builder()
                        .status(400)
                        .header("content-type", "text/plain; charset=utf-8")
                        .body(http_body_util::Full::new(bytes::Bytes::from_static(b"Use HTTPS\n")))
                } else {
                    let host = req.headers().get(http::header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
                    let host = host
                        .rsplit_once(':')
                        .map(|(h, p)| if p.chars().all(|c| c.is_ascii_digit()) { h } else { host })
                        .unwrap_or(host);
                    let pq = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/");
                    let to = format!("https://{host}{pq}");
                    http::Response::builder()
                        .status(302)
                        .header(http::header::LOCATION, to)
                        .body(http_body_util::Full::new(bytes::Bytes::new()))
                };
                Ok::<_, std::convert::Infallible>(resp.unwrap())
            });
            let _ = tokio::time::timeout(
                Duration::from_secs(30),
                hyper::server::conn::http1::Builder::new()
                    .timer(hyper_util::rt::TokioTimer::new())
                    .header_read_timeout(Duration::from_secs(15))
                    .serve_connection(hyper_util::rt::TokioIo::new(tcp), svc),
            )
            .await;
        });
    }
}

/// `--debug-addr`: /metrics (no pprof in this build). It returns what
/// stopped it.
async fn serve_debug(addr: &str) -> String {
    let ln = match bind(addr).await {
        Ok(l) => l,
        Err(e) => return e,
    };
    loop {
        let (tcp, _): (_, SocketAddr) = match ln.accept().await {
            Ok(c) => c,
            Err(e) => return e.to_string(),
        };
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(|req: http::Request<hyper::body::Incoming>| async move {
                let resp = if req.uri().path() == "/metrics" {
                    http::Response::builder().header("content-type", "text/plain; version=0.0.4").body(
                        http_body_util::Full::new(bytes::Bytes::from(aide_relay::metrics::DEFAULT.write_prometheus())),
                    )
                } else {
                    http::Response::builder()
                        .status(404)
                        .header("content-type", "text/plain; charset=utf-8")
                        .body(http_body_util::Full::new(bytes::Bytes::from_static(b"404 page not found\n")))
                };
                Ok::<_, std::convert::Infallible>(resp.unwrap())
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(hyper_util::rt::TokioIo::new(tcp), svc)
                .await;
        });
    }
}

/// `rlimit.RaiseNoFile`: the soft open-file limit as high as the hard one
/// (and the kernel) allow.
fn raise_no_file() -> u64 {
    #[cfg(unix)]
    unsafe {
        let mut l = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) != 0 {
            return 0;
        }
        for want in [l.rlim_max, 1 << 20, 245760, 65536, 10240] {
            if want <= l.rlim_cur || want > l.rlim_max {
                continue;
            }
            let n = libc::rlimit { rlim_cur: want, rlim_max: l.rlim_max };
            if libc::setrlimit(libc::RLIMIT_NOFILE, &n) == 0 {
                return want;
            }
        }
        l.rlim_cur
    }
    #[cfg(not(unix))]
    0
}

/// Opens the relay for a command that is not serve: only errors are logged.
fn open_quiet(data_dir: PathBuf, ttl: Duration) -> Result<Arc<Server>, String> {
    Server::open(Config { data_dir, setup_code_ttl: ttl, ..Default::default() })
}

fn setup_code(a: SetupCodeArgs) -> Result<(), String> {
    let srv = open_quiet(a.data.get(), a.ttl.get()?)?;
    let (code, until) = srv.setup_code_until()?;
    if code.is_empty() {
        println!("already set up");
        return Ok(());
    }
    println!("{code}");
    let s = setup_code_valid(until);
    if !s.is_empty() {
        eprintln!("{}", s.trim_start_matches(' '));
    }
    Ok(())
}

async fn password(a: PasswordArgs) -> Result<(), String> {
    let Some(account) = a.account.clone() else {
        return Err("required flag(s) \"account\" not set".into());
    };
    let mut l = String::new();
    match std::io::stdin().read_line(&mut l) {
        Ok(0) => return Err("reading the new password from stdin: EOF".into()),
        Err(e) if l.is_empty() => return Err(format!("reading the new password from stdin: {e}")),
        _ => {}
    }
    let srv = open_quiet(a.data.get(), Duration::ZERO)?;
    let n = srv.set_password(&account, l.trim_end_matches(['\r', '\n'])).await?;
    println!("The password is set; {n} devices and agents were signed out. Restart the server.");
    Ok(())
}

fn mcp_url(a: McpUrlArgs) -> Result<(), String> {
    let data_dir = a.data.get();
    let p = data_dir.join("mcp-url");
    let b = match std::fs::read_to_string(&p) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err("this relay serves no MCP yet: start it with serve --mcp".into());
        }
        Err(e) => return Err(format!("open {}: {e}", p.display())),
    };
    let mut addr = b.trim().to_string();
    if a.new {
        let public = match addr.rfind("/mcp/") {
            Some(i) => addr[..i].to_string(),
            None => return Err(format!("{}: not an MCP address", p.display())),
        };
        addr = mcp_address(&data_dir, &public, true)?;
        eprintln!(
            "A new key: restart the relay to use it. Apps connected with the old address must connect again with this one."
        );
    }
    println!("{addr}");
    Ok(())
}

/// `mcpAddress`: the relay's MCP address, <public URL>/mcp/<key>. The key
/// keeps anyone without the address from connecting; it is kept in
/// <data-dir>/mcp-url, made on first use, and made anew with renew.
fn mcp_address(data_dir: &Path, public: &str, renew: bool) -> Result<String, String> {
    let p = data_dir.join("mcp-url");
    let mut key = String::new();
    match std::fs::read_to_string(&p) {
        Ok(b) => {
            let old = b.trim();
            if let Some(i) = old.rfind("/mcp/") {
                key = old[i + "/mcp/".len()..].to_string();
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("open {}: {e}", p.display())),
    }
    if key.is_empty() || renew {
        key = aide_identity::random_code(26).to_lowercase();
    }
    let addr = format!("{public}/mcp/{key}");
    std::fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
    write_private(&p, format!("{addr}\n").as_bytes())?;
    Ok(addr)
}

/// `parsePrefixes`: a comma-separated list of addresses and CIDR prefixes.
fn parse_prefixes(list: &str) -> Result<Vec<(std::net::IpAddr, u8)>, String> {
    use std::net::IpAddr;
    let unmap = |a: IpAddr| match a {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(a),
        a => a,
    };
    let mut out = Vec::new();
    for f in list.split(',').map(str::trim).filter(|f| !f.is_empty()) {
        let bad = || format!("{f:?} is not an address or a CIDR prefix");
        if let Some((a, bits)) = f.split_once('/') {
            let a: IpAddr = a.parse().map_err(|_| bad())?;
            let max = if a.is_ipv4() { 32 } else { 128 };
            let ok =
                !bits.is_empty() && bits.bytes().all(|b| b.is_ascii_digit()) && (bits == "0" || !bits.starts_with('0'));
            let bits: u8 = bits.parse().ok().filter(|b| ok && *b <= max).ok_or_else(bad)?;
            out.push((a, bits));
        } else {
            // An IPv6 zone is dropped (netip.PrefixFrom).
            let bare = match f.split_once('%') {
                Some((a, zone)) if a.contains(':') && !zone.is_empty() => a,
                _ => f,
            };
            let a = unmap(bare.parse().map_err(|_| bad())?);
            out.push((a, if a.is_ipv4() { 32 } else { 128 }));
        }
    }
    Ok(out)
}

fn write_private(p: &Path, b: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(p).and_then(|mut f| f.write_all(b)).map_err(|e| format!("open {}: {e}", p.display()))
}

/// `defaultPublicURL`: the relay's URL as its flags give it.
fn default_public_url(domain: &str, cert: &str, listen: &str) -> String {
    if !domain.is_empty() {
        return format!("https://{domain}");
    }
    let scheme = if cert.is_empty() { "http" } else { "https" };
    let Some((host, port)) = listen.rsplit_once(':') else {
        return format!("{scheme}://{listen}");
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let host = if host.is_empty() || host == "0.0.0.0" || host == "::" { "localhost" } else { host };
    if host.contains(':') { format!("{scheme}://[{host}]:{port}") } else { format!("{scheme}://{host}:{port}") }
}

/// `setupCodeValid`: until when a setup code is taken ("" for always).
fn setup_code_valid(until: Option<SystemTime>) -> String {
    match until {
        None => String::new(),
        Some(t) => format!(" (valid until {}; then aide-relay setup-code prints a new one)", gofmt::utc_minute(t)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Go's parsePrefixes made of each (netip, probed).
    #[test]
    fn parses_prefixes_as_go() {
        let ok =
            parse_prefixes(" 10.1.2.3/8, ::1,::ffff:10.1.2.3 , ,fe80::1%eth0,1.2.3.4/0,::ffff:10.1.2.0/120").unwrap();
        let got: Vec<String> = ok.iter().map(|(a, b)| format!("{a}/{b}")).collect();
        assert_eq!(got, ["10.1.2.3/8", "::1/128", "10.1.2.3/32", "fe80::1/128", "1.2.3.4/0", "::ffff:10.1.2.0/120"]);
        for bad in ["1.2.3.4/33", "1.2.3.4/08", "1.2.3.4/", "x", "1.2.3.4/+8", "01.2.3.4", "fe80::1%eth0/64"] {
            assert_eq!(parse_prefixes(bad), Err(format!("{bad:?} is not an address or a CIDR prefix")), "{bad}");
        }
    }
}
