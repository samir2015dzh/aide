//! aide-base against Go: each case goes to the Go helper
//! (`testdata/gobase`, built once from the repository's own packages) and
//! to the Rust port, and the answers must be the same.

use std::io::{BufRead, BufReader, Write};
use std::net::IpAddr;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use aide_base::{brandenv, connaddr, goquote, gourl, legacy, netif, netip, paths};
use serde_json::{Value, json};

fn go_answers(cases: &[Value]) -> Vec<Value> {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aide-base-gobase");
    let st = Command::new("go")
        .current_dir(&repo)
        .args(["build", "-o"])
        .arg(&bin)
        .arg("./rust/crates/aide-base/tests/testdata/gobase")
        .status()
        .expect("go build");
    assert!(st.success(), "go build of gobase failed");
    let mut child = Command::new(&bin).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("gobase");
    let mut stdin = child.stdin.take().unwrap();
    for c in cases {
        writeln!(stdin, "{c}").unwrap();
    }
    drop(stdin);
    let out = BufReader::new(child.stdout.take().unwrap());
    let answers = out.lines().map(|l| serde_json::from_str(&l.unwrap()).unwrap()).collect();
    assert!(child.wait().unwrap().success());
    answers
}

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

fn rust_answer(c: &Value) -> Value {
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

fn cases() -> Vec<Value> {
    let mut out = Vec::new();
    let mut add = |f: &str, ins: &[&str]| {
        for s in ins {
            out.push(json!({"fn": f, "in": s}));
        }
    };
    add(
        "url",
        &[
            "https://Claude.AI:443/api/cb?a=1&b=2#x",
            "HTTP://h/p",
            "http://[::1]:3000/cb",
            "http://[fe80::1%25en0]:8080/",
            "http://[fe80::1%en0]/",
            "http://[1.2.3.4]/",
            "http://[::ffff:1.2.3.4]/",
            "http://[::1/",
            "http://[::1]x/",
            "http://a[::1]/",
            "http://[zz]/",
            "http://a b/",
            "http://host:x/",
            "http://host:80:90/",
            "foo://host:80:90/",
            "http://h/%zz",
            "http://h/%2",
            "http://h%41/",
            "http://h%2541/",
            ":nope",
            "1http://x",
            "x\n",
            "x\x7f",
            "a:b/c",
            "mailto:someone@example.com",
            "https://u:p@h/",
            "https://u%40x:p%3A@h/",
            "https://u p@h/",
            "https://u@a@h/",
            "https://@h/",
            "/a/b%2Fc?d",
            "/a b",
            "a:b",
            "./a:b",
            "",
            "*",
            "?",
            "http://h?",
            "http://h?a?b",
            "http://h/a#b%20c",
            "http://h/a#b c",
            "http://h/a#%zz",
            "http:///p",
            "http:p",
            "file:///etc/passwd",
            "///x",
            "//x/y",
            "https://h/%7Euser/a%2Fb",
            "https://relay.example.com/o_abcdefghijklmnopqrstuvwx",
            "https://h:/p",
            "https://h:443",
            "https://é.example/ü",
            "https://h/\u{2028}",
        ],
    );
    add(
        "query",
        &["b=2&a=x+y&a=%7E&c&d=%zz&e;f=1", "a=1&&b=", "=x", "x=%", "/a/../b/./c//", "", "a/..", "../x", "a b/c?d=é&"],
    );
    add(
        "addr",
        &[
            "1.2.3.4",
            "01.2.3.4",
            "1.2.3.256",
            "1.2.3",
            "1.2.3.4.5",
            "1..2.3",
            ".1.2.3",
            "1.2.3.",
            "1.2.3.x",
            "::",
            "::1",
            "fe80::1%en0",
            "fe80::1%",
            "%en0",
            "1:2:3:4:5:6:7:8",
            "1:2:3:4:5:6:7:8:9",
            "1::2::3",
            "12345::",
            "::ffff:1.2.3.4",
            "1:2:3:4:5:6:1.2.3.4",
            "1:2:3:4:5:6:7:1.2.3.4",
            "1:2:3:4:5:1.2.3.4",
            "1::1.2.3.4",
            "::ffff:1.2.3.04",
            "1:",
            "1:2:3:4:5:6:7::",
            "1:2:3:4:5:6:7:8::",
            "g::",
            "1:2",
            "hello",
            "",
            "::ffff:1.2.3.4%z",
            "FE80::A",
        ],
    );
    add(
        "quote",
        &[
            "plain",
            "a\"b\\c",
            "\n\r\t\x07\x08\x0c\x0b",
            "\x01\x1f\x7f",
            "é\u{a0}\u{ad}\u{85}\u{200b}\u{2028}\u{feff}\u{1F600}",
            "\u{e000}",
        ],
    );
    add(
        "netif",
        &[
            "en0",
            "eth0",
            "wlan0",
            "awdl0",
            "llw0",
            "anpi0",
            "anri1",
            "ap1",
            "nan0",
            "gif0",
            "stf0",
            "ipsec0",
            "bridge0",
            "vnic0",
            "vmnet8",
            "vboxnet0",
            "vmenet0",
            "virbr0",
            "docker0",
            "pdp_ip0",
            "pdp_ip1",
            "utun3",
            "lo0",
            "169.254.1.1",
            "224.0.0.251",
            "198.18.0.1",
            "198.19.255.255",
            "198.20.0.1",
            "192.168.1.2",
            "10.0.0.1",
            "fe80::1",
            "ff02::1",
            "fd00::1",
            "fc00::1",
            "2001:db8::1",
            "::ffff:169.254.1.1",
            "::ffff:198.18.0.1",
            "::ffff:192.168.1.2",
            "::1",
        ],
    );
    let o = "o_abcdefghijklmnopqrstuvwx";
    let addrs: Vec<String> = [
        format!("relay.example.com/{o}"),
        format!("https://relay.example.com/{o}"),
        format!("http://relay.example.com:8080/{o}/"),
        format!("relay.example.com/base/{o}?x=1#y"),
        format!("relay.example.com/a%2Fb/{o}"),
        format!("  relay.example.com/{o}  "),
        format!("ftp://relay.example.com/{o}"),
        format!("https:///{o}"),
        "relay.example.com/o_short".into(),
        "relay.example.com".into(),
        "https://relay.example.com/".into(),
        "https://relay.example.com/center?x#y".into(),
        "http://[::1]:8080".into(),
        "http://h:x/".into(),
        "".into(),
    ]
    .into();
    let addrs: Vec<&str> = addrs.iter().map(String::as_str).collect();
    add("parse", &addrs);
    add("parseAny", &addrs);
    add(
        "server",
        &[
            "relay.example.com",
            "relay.example.com/",
            "10.0.0.2",
            "10.0.0.2:8080",
            "[::1]:8080",
            "::1",
            "[::1]",
            "http://relay.example.com/",
            &format!("10.0.0.2:8080/{o}"),
            &format!("relay.example.com/{o}"),
            " relay.example.com ",
            "h:x/y",
        ],
    );
    for (a, b) in [("https://relay.example.com", o), ("https://relay.example.com/", o), ("http://h:80", o)] {
        out.push(json!({"fn": "format", "in": a, "arg": b}));
    }
    for (input, env) in [
        ("", json!({})),
        ("", json!({"AIDE_SERVER": "relay.example.com"})),
        ("", json!({"HERMESH_SERVER": "10.0.0.3"})),
        ("", json!({"AIDE_SERVER": " ", "HERMESH_SERVER": "old.example.com"})),
        ("arg.example.com", json!({"AIDE_SERVER": "relay.example.com"})),
    ] {
        out.push(json!({"fn": "server", "in": input, "env": env}));
    }
    for (input, env) in [
        ("", json!({})),
        (" c.example.com ", json!({"AIDE_CENTER": "x"})),
        ("", json!({"AIDE_CENTER": " center.example.com "})),
        ("", json!({"HERMESH_CENTER": "old.example.com"})),
        ("", json!({"AIDE_SERVER": "10.0.0.4"})),
    ] {
        out.push(json!({"fn": "center", "in": input, "env": env}));
    }
    for (input, env) in [
        ("X", json!({})),
        ("X", json!({"AIDE_X": "new"})),
        ("X", json!({"HERMESH_X": "old"})),
        ("X", json!({"AIDE_X": "new", "HERMESH_X": "old"})),
        ("X", json!({"AIDE_X": "", "HERMESH_X": "old"})),
    ] {
        out.push(json!({"fn": "brandenv", "in": input, "arg": "v=1", "env": env}));
    }
    for s in ["aide.v1.Message", "aide.", "other.v1.X", "aidex.Y"] {
        out.push(json!({"fn": "legacy", "in": s}));
    }
    out.extend(path_cases());
    out
}

/// Where Aide keeps its things, in homes made for the cases: new, and
/// from before the rename with and without an identity.
fn path_cases() -> Vec<Value> {
    let root = std::env::temp_dir().join(format!("aide-base-gobase-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let root = root.to_string_lossy().into_owned();
    let write = |f: &str| {
        let f = format!("{root}/{f}");
        std::fs::create_dir_all(std::path::Path::new(&f).parent().unwrap()).unwrap();
        std::fs::write(f, "x").unwrap();
    };
    let (old, old_title) = (legacy::DATA_DIR, legacy::DATA_DIR_TITLE);
    write(&format!("old/.local/share/{old}/owner/current"));
    write(&format!("old/.config/{old}/client.key"));
    write(&format!("xdg/data/{old}/machine/keys/machine.key"));
    write("xdg/data/aide/logs/setup.log");
    write(&format!("both/.local/share/{old}/owner/owner.db"));
    write("both/.local/share/aide/owner/current");
    write(&format!("bare/.local/share/{old}/logs/aided.log"));
    write(&format!("mac/Library/Application Support/{old_title}/owner/current"));
    std::fs::create_dir_all(format!("{root}/new")).unwrap();
    let home = |h: &str| json!({"HOME": format!("{root}/{h}"), "XDG_DATA_HOME": "", "XDG_CONFIG_HOME": "", "AIDE_DATA_DIR": "", "HERMESH_DATA_DIR": "", "AIDE_HOME": "", "HERMESH_HOME": ""});
    let mut envs = vec![
        home("new"),
        home("old"),
        home("both"),
        home("bare"),
        home("mac"),
        home("none"),
        json!({"HOME": format!("{root}/new"), "XDG_DATA_HOME": format!("{root}/xdg/data/"), "XDG_CONFIG_HOME": format!("{root}//xdg/./config")}),
        json!({"HOME": "", "XDG_DATA_HOME": "", "XDG_CONFIG_HOME": ""}),
        json!({"AIDE_DATA_DIR": "/srv/aide", "HERMESH_DATA_DIR": "/srv/old", "HERMESH_HOME": "/srv/old-home"}),
        json!({"AIDE_DATA_DIR": "", "HERMESH_DATA_DIR": "/srv/old/", "AIDE_HOME": "/srv/home"}),
    ];
    let long = "x".repeat(120);
    let dirs = [
        "/home/dev/.local/share/aide/machine".to_string(),
        "/home/dev/.config/aide".into(),
        format!("/tmp/{long}/a"),
        format!("/tmp/{long}/b"),
        format!("rel/{long}"),
        "rel/a/../b".into(),
        format!("{}/", "y".repeat(85)),
        "".into(),
    ];
    let mut out = Vec::new();
    for e in envs.drain(..) {
        out.push(json!({"fn": "paths", "in": dirs[0], "arg": "m_1", "env": e}));
    }
    for (i, d) in dirs.iter().enumerate() {
        for e in [
            json!({}),
            json!({"TMPDIR": format!("/{}/", "t".repeat(95))}),
            json!({"TMPDIR": "/var/tmp//x/"}),
            json!({"TMPDIR": ""}),
        ] {
            out.push(json!({"fn": "paths", "in": d, "arg": if i % 2 == 0 { "m_abc" } else { "" }, "env": e}));
        }
    }
    for (m, e) in [
        ("m_abcdefghijklmnopqrstuvwx", json!({"AIDE_LOCAL": "", "AIDE_LOCAL_DIR": ""})),
        ("m_abcdefghijklmnopqrstuvwx", json!({"AIDE_LOCAL": "off"})),
        ("m_abcdefghijklmnopqrstuvwx", json!({"HERMESH_LOCAL": "off"})),
        ("m_abcdefghijklmnopqrstuvwx", json!({"AIDE_LOCAL": "on", "AIDE_LOCAL_DIR": "/tmp/elsewhere/"})),
        ("m_abcdefghijklmnopqrstuvwx", json!({"HERMESH_LOCAL_DIR": "rel//dir"})),
        ("", json!({})),
    ] {
        out.push(json!({"fn": "paths", "in": m, "env": e}));
    }
    for p in [
        r"D:\Acme",
        "d:/Acme/",
        r"D:\acme",
        r"D:\\Acme\\",
        "D:/Acme/./",
        r"D:\",
        "d:/",
        "D:",
        r"d:\\",
        r"\\server\share\app",
        r"\\server/share/app/",
        r"\\SERVER\share\App",
        r"\server\share",
        "/home/me/App",
        "/home//me/./app/",
        "a",
        ".",
        "/",
        "x/../..",
        r"\\",
        "D:..",
        r"D:\..\..\x",
        r"D:\İx\Ω",
        "/İ",
        "c:x",
        "1:",
        r"a\b",
    ] {
        out.push(json!({"fn": "paths", "in": p, "env": {"HOME": format!("{root}/new")}}));
    }
    out
}

#[test]
fn answers_as_go() {
    let cases = cases();
    let want = go_answers(&cases);
    assert_eq!(want.len(), cases.len());
    let mut bad = Vec::new();
    for (c, w) in cases.iter().zip(&want) {
        let env = c["env"].as_object().cloned().unwrap_or_default();
        let was: Vec<(String, Option<String>)> = env.keys().map(|k| (k.clone(), std::env::var(k).ok())).collect();
        for (k, v) in &env {
            // SAFETY: this test is its binary's only one, and nothing else runs meanwhile.
            unsafe { std::env::set_var(k, v.as_str().unwrap()) };
        }
        let got = rust_answer(c);
        for (k, old) in was {
            match old {
                Some(v) => unsafe { std::env::set_var(k, v) },
                None => unsafe { std::env::remove_var(k) },
            }
        }
        if &got != w {
            bad.push(format!("{c}\n  go:   {w}\n  rust: {got}"));
        }
    }
    // The homes path_cases made are not left behind.
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("aide-base-gobase-{}", std::process::id())));
    assert!(bad.is_empty(), "{} of {} differ:\n{}", bad.len(), cases.len(), bad.join("\n"));
}
