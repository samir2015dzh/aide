//! The relay's image, as a person runs it.

use aide_e2e::docker::{self, Container, docker, unique};
use aide_e2e::mcp::mcp_address;
use aide_e2e::*;
use regex::Regex;

/// Runs the relay image as the README says, a volume of its own and
/// settings by -e, as a nonroot user:
///
///   - with a domain, it takes ports 80 and 443 and its MCP address is on
///     that domain (no certificate is asked for: nothing reaches it by
///     that name here);
///   - without a domain, by plain HTTP (or behind a proxy that serves
///     HTTPS), its log says what plain HTTP leaves open; the setup code is
///     in its log and by docker exec; the owner sets up with it, typing
///     the server's IP address and port as a person without a domain
///     would, and is shown the same MCP address as mcp-url prints;
///     restarted, it keeps its owner and that address.
///
/// AIDE_DOCKER=1; AIDE_E2E_RELAY_IMAGE names an image built already.
pub fn TestRelayImage(t: &T) {
    docker::needed(t);
    let image = env("AIDE_E2E_RELAY_IMAGE").unwrap_or_else(|| {
        let image = format!("aide-relay:{}", unique("e2e"));
        let mut build = command(NO_ENV, "docker", &["build", "-q", "-f", "deploy/relay/Dockerfile", "-t", &image, "."]);
        let r = run_command(t, 30 * MINUTE, build.current_dir(program::repo_root()));
        if r.code != 0 {
            t.fatal(format_args!("docker build: {r:?}"));
        }
        let (tag, of) = (image.clone(), t.clone());
        t.cleanup(move || drop(run(&of, NO_ENV, MINUTE, "docker", &["rmi", &tag])));
        image
    });
    let relay = |name: &str, ports: &[String], env: &[&str]| {
        let volume = unique(name);
        let mut args = strings(&["--restart", "unless-stopped", "-v", &format!("{volume}:/data")]);
        ports.iter().for_each(|p| args.extend(strings(&["-p", p])));
        env.iter().for_each(|e| args.extend(strings(&["-e", e])));
        args.push(image.clone());
        let of = t.clone();
        t.cleanup(move || drop(run(&of, NO_ENV, MINUTE, "docker", &["volume", "rm", &volume])));
        let c = Container::run(t, name, &args, "");
        let logs = c.name.clone();
        eventually(t, secs(20), &format!("{name} up"), || docker(t, &["logs", &logs]).contains("relay listening"));
        c
    };
    let exec = |c: &Container, what: &str| {
        let r = run(t, NO_ENV, MINUTE, "docker", &["exec", &c.name, "aide-relay", what]);
        if r.code != 0 {
            t.fatal(format_args!("aide-relay {what}: {r:?}"));
        }
        r.stdout.trim().to_string()
    };

    // With a domain.
    let (web, tls) = (free_port(t), free_port(t));
    let c = relay(
        "aide-e2e-domain",
        &[format!("127.0.0.1:{web}:80"), format!("127.0.0.1:{tls}:443")],
        &["AIDE_RELAY_DOMAIN=relay.example.test", "AIDE_RELAY_MCP=1"],
    );
    let url = exec(&c, "mcp-url");
    if !Regex::new(r"^https://relay\.example\.test/mcp/[0-9a-z]{26}$").unwrap().is_match(&url) {
        t.fatal(format_args!("mcp-url with a domain: {url:?}"));
    }
    // As a browser that typed the name asks.
    let a = http::ask("GET", &format!("http://127.0.0.1:{web}/"), &[("Host", "relay.example.test")], b"");
    let a = a.or_fatal(t, "port 80");
    if !a.header("location").starts_with("https://relay.example.test/") {
        t.fatal(format_args!("port 80: {} {:?}", a.status, a.header("location")));
    }

    // Behind a proxy.
    let port = free_port(t);
    let public = format!("AIDE_RELAY_PUBLIC_URL=http://127.0.0.1:{port}");
    let c = relay("aide-e2e-proxied", &[format!("127.0.0.1:{port}:8080")], &[&public, "AIDE_RELAY_MCP=1"]);
    let log = docker(t, &["logs", &c.name]);
    if !log.contains("Plain HTTP, not encrypted on the way") {
        t.fatal(format_args!("no word on plain HTTP in the log:\n{log}"));
    }
    let code = Regex::new(r"Setup code: (\S+)").unwrap().captures(&log).map(|m| m[1].to_string());
    let code = code.or_fatal(t, format_args!("no setup code in the log:\n{log}"));
    if exec(&c, "setup-code") != code {
        t.fatal(format_args!("setup-code {:?}, the log's {code:?}", exec(&c, "setup-code")));
    }
    let mcp_url = exec(&c, "mcp-url");
    let sock = join(&[&program::short_temp(t), "o.sock"]);
    let data = join(&[&t.temp_dir(), "owner"]);
    let aided = program(&bin_dir(t), "aided");
    start(t, "owner", NO_ENV, &aided, &["run", "--owner", "--data-dir", &data, "--socket", &sock]);
    let app = Local::connect(t, &sock);
    let setup = app.setup(lv1::SetupRequest {
        relay_url: format!("127.0.0.1:{port}"),
        setup_code: code,
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        label: "test-mac".into(),
        platform: "macos".into(),
        ..Default::default()
    });
    if let Err(e) = setup {
        t.fatal(format_args!("setup: {e}\n{}", docker(t, &["logs", &c.name])));
    }
    let shown = mcp_address(t, &app);
    if shown != mcp_url {
        t.fatal(format_args!("the MCP address on the Mac {shown:?}, mcp-url's {mcp_url:?}"));
    }

    docker(t, &["restart", &c.name]);
    if exec(&c, "setup-code") != "already set up" {
        t.fatal(format_args!("setup-code after a restart: {:?}", exec(&c, "setup-code")));
    }
    if exec(&c, "mcp-url") != mcp_url {
        t.fatal(format_args!("mcp-url after a restart {:?}, before {mcp_url:?}", exec(&c, "mcp-url")));
    }
    eventually(t, secs(30), "the owner back on the relay", || {
        app.get_status(Default::default()).is_ok_and(|s| s.relay_connected && s.mcp_url == mcp_url)
    });
}
