//! aide-base answers as Go did (tests/golden): URLs, queries, addresses,
//! quoting, network interfaces, connection addresses, the names from before
//! the rename, and where Aide keeps its things.

use std::net::IpAddr;

use aide_base::{brandenv, connaddr, goquote, gourl, legacy, netif, netip, paths};
use aide_fakes::golden::replay;
use serde_json::{Value, json};

/// `net.IP.String`: an IPv4 address (mapped too) in dots.
fn go_ip(ip: IpAddr) -> String {
    match ip {
        IpAddr::V6(a) => match a.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => a.to_string(),
        },
        v4 => v4.to_string(),
    }
}

fn answer_here(c: &Value) -> Value {
    let s = c["in"].as_str().unwrap_or("");
    let arg = c["arg"].as_str().unwrap_or("");
    match c["fn"].as_str().unwrap() {
        "url" => match gourl::Url::parse(s) {
            Err(e) => json!({"err": e.to_string()}),
            Ok(u) => json!({"scheme": u.scheme, "opaque": u.opaque,
                "user": u.user.as_ref().map(|u| u.string()).unwrap_or_default(), "hasUser": u.has_user(),
                "host": u.host, "path": u.path, "rawPath": u.raw_path, "escapedPath": u.escaped_path(),
                "rawQuery": u.raw_query, "fragment": u.fragment, "string": u.string(), "hostname": u.hostname(),
                "port": u.port(), "requestURI": u.request_uri()}),
        },
        "query" => {
            let (v, bad) = gourl::parse_query(s);
            json!({"encoded": gourl::encode_query(&v), "bad": bad, "escaped": gourl::query_escape(s),
                "clean": gourl::clean_path(s)})
        }
        "addr" => match netip::parse_addr(s) {
            Err(e) => json!({"err": e}),
            Ok(a) => {
                let mut addr = a.ip().to_string();
                if !a.zone().is_empty() {
                    addr = format!("{addr}%{}", a.zone());
                }
                json!({"addr": addr, "is4": a.is4(), "zone": a.zone(),
                    "parseIP": netip::parse_ip(s).map(go_ip).unwrap_or_default()})
            }
        },
        "quote" => json!(goquote::quote(s)),
        "netif" => {
            let ip = netip::parse_ip(s);
            json!({"name": netif::usable_interface(s), "ip": ip.map(go_ip).unwrap_or_default(),
                "ipUsable": ip.is_some_and(netif::usable_interface_ip)})
        }
        "parse" | "parseAny" => {
            let r = if c["fn"] == "parse" { connaddr::parse(s) } else { connaddr::parse_any(s) };
            match r {
                Ok((relay, owner)) => json!({"relay": relay, "owner": owner, "err": ""}),
                Err(e) => json!({"relay": "", "owner": "", "err": e}),
            }
        }
        "format" => json!(connaddr::format(s, arg)),
        "server" => json!(connaddr::server(s)),
        "center" => json!(connaddr::center(s)),
        "brandenv" => json!({"get": brandenv::get(s), "both": brandenv::both(s, arg)}),
        "paths" => json!({"dataDir": paths::data_dir(), "cliHome": paths::cli_home(), "local": paths::local(s),
            "localAPI": paths::local_api(s), "control": paths::control(s), "tools": paths::tools(s, arg),
            "link": paths::link(s), "linkLock": paths::link_lock(s), "folderKey": paths::folder_key(s)}),
        "legacy" => json!({"signedType": legacy::signed_type(s), "consts": [
            legacy::SIGN_PREFIX, legacy::ADMIT, legacy::NOTICE, legacy::MESSAGE, legacy::AUDIT,
            legacy::AGENT_SECRET_ENTROPY, legacy::PASSWORD_KEY, legacy::MCP_KEY, legacy::MCP_DOORBELL,
            legacy::MCP_INBOX, legacy::MCP_SECRET, legacy::WAKE_LINK, legacy::DATA_DIR, legacy::DATA_DIR_TITLE,
            legacy::DAEMON, legacy::DAEMON_WINDOWLESS, legacy::CLI, legacy::SYSTEMD_UNIT, legacy::LAUNCH_AGENT,
            legacy::LOGON_TASK, legacy::BRANCH, legacy::DSH_BRIDGE_DIR, legacy::DSH_REQUEST, legacy::ENV_PREFIX,
            brandenv::PREFIX, brandenv::OLD_PREFIX, connaddr::ERR_NO_SERVER, connaddr::DISCOVERY_PATH]}),
        f => panic!("no case {f}"),
    }
}

/// Homes the cases name: new, and from before the rename with and without
/// an identity.
#[cfg(target_os = "linux")]
fn homes(root: &std::path::Path) {
    let (old, title) = (legacy::DATA_DIR, legacy::DATA_DIR_TITLE);
    std::fs::create_dir_all(root.join("new")).unwrap();
    for f in [
        format!("old/.local/share/{old}/owner/current"),
        format!("old/.config/{old}/client.key"),
        format!("xdg/data/{old}/machine/keys/machine.key"),
        "xdg/data/aide/logs/setup.log".into(),
        format!("both/.local/share/{old}/owner/owner.db"),
        "both/.local/share/aide/owner/current".into(),
        format!("bare/.local/share/{old}/logs/aided.log"),
        format!("mac/Library/Application Support/{title}/owner/current"),
    ] {
        let f = root.join(f);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, "x").unwrap();
    }
}

#[test]
fn answers_as_go() {
    replay(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/answers.jsonl"), &[], answer);
    // Where Aide keeps its things is each system's own.
    #[cfg(target_os = "linux")]
    {
        let root = tempfile::tempdir().unwrap();
        homes(root.path());
        // What this run's own environment says is no answer: a CI runner's
        // has XDG_CONFIG_HOME, and a relative folder is one of this folder's.
        std::env::set_current_dir("/").unwrap();
        // SAFETY: this binary has no other test.
        unsafe {
            ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "TMPDIR"].iter().for_each(|k| std::env::remove_var(k));
            std::env::set_var("HOME", "/home/me");
        }
        use std::os::unix::fs::MetadataExt;
        let mine = format!("/aide-{}/", std::fs::metadata(root.path()).unwrap().uid());
        let names = [(root.path().to_str().unwrap(), "$ROOT"), (&*mine, "/aide-$UID/")];
        replay(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/paths-linux.jsonl"), &names, answer);
    }
}

/// The answer in the case's environment.
fn answer(c: &Value) -> Value {
    let env = c["env"].as_object().cloned().unwrap_or_default();
    let was: Vec<_> = env.keys().map(|k| (k, std::env::var_os(k))).collect();
    for (k, v) in &env {
        // SAFETY: this test is its binary's only one, and nothing else runs meanwhile.
        unsafe { std::env::set_var(k, v.as_str().unwrap()) };
    }
    let got = answer_here(c);
    for (k, old) in was {
        match old {
            Some(v) => unsafe { std::env::set_var(k, v) },
            None => unsafe { std::env::remove_var(k) },
        }
    }
    got
}
