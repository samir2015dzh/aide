//! The service's texts as Go wrote them (tests/golden), byte for byte: the
//! launchd job, the systemd unit, the Task Scheduler task, and what Task
//! Scheduler says of the task.

use std::path::Path;

use aide_base::legacy;
use aide_sys::service::{NEW_LABEL, text};
use serde_json::{Value, json};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().map(|s| s.as_str().unwrap().to_string()).collect()).unwrap_or_default()
}

fn rust_answer(c: &Value) -> Value {
    let s = |k: &str| c[k].as_str().unwrap_or("").to_string();
    let args = strings(&c["args"]);
    match c["fn"].as_str().unwrap() {
        "plist" => {
            let label = if c["legacy"] == true { legacy::LAUNCH_AGENT } else { NEW_LABEL };
            json!(text::plist_text(label, &s("bin"), &s("data"), &s("log"), &args))
        }
        "unit" => json!(text::unit_text(&s("bin"), &s("data"), &args)),
        "quote" => {
            let i = s("in");
            json!({"systemd": text::systemd_quote(&i), "escapeArg": text::escape_arg(&i), "xml": text::xml_escape(&i)})
        }
        "task" => {
            let x = text::task_xml(&s("bin"), &args, &s("data"));
            json!({"xml": x, "file": hex(&text::utf16_file(&x)), "back": text::from_utf16(&text::utf16_file(&x))})
        }
        "utf16" => json!(text::from_utf16(&unhex(&s("in")))),
        "state" => {
            let t = text::parse_task_state(&s("in"));
            json!({"state": t.state, "program": t.program, "lastResult": t.last_result, "lastRun": t.last_run,
                "willStart": t.will_start(), "lastRunText": t.last_run_text()})
        }
        f => panic!("no case {f}"),
    }
}

fn cases() -> Vec<Value> {
    let mut out = Vec::new();
    let arg_sets: [&[&str]; 4] =
        [&[], &["--owner", "--no-machine"], &["a<b", "&", ""], &["x y", "%", "q\"uote", "back\\slash\\"]];
    let plist = |bin: &str, data: &str, log: &str, args: &[&str], legacy: bool| json!({"fn": "plist", "bin": bin, "data": data, "log": log, "args": args, "legacy": legacy});
    for bin in ["/bin/aided", "/opt/my <app>&/aided", "/Applications/Aide.app/Contents/MacOS/aided"] {
        for data in ["/data", "/Users/a b/Library/Application Support/Aide", "rel/dir", "&<>"] {
            out.push(plist(bin, data, "/logs", arg_sets[1], false));
        }
    }
    for log in ["/logs", "/logs/", "logs/../x", "", "/a//b/./c", "../../up", "/.."] {
        out.push(plist("/bin/aided", "/data", log, arg_sets[0], false));
    }
    for args in &arg_sets[..3] {
        for legacy in [false, true] {
            out.push(plist("/bin/aided", "/data", "/logs", args, legacy));
        }
    }
    let odd = [
        "",
        "a",
        "/data",
        "a b",
        "a\tb",
        "a\rb",
        "a\"b",
        "a'b",
        "a\\b",
        "a\\\"b",
        "\\\\",
        "a;b",
        "a:b",
        "%",
        "%h",
        "100%",
        "<&>",
        "C:\\Program Files\\x\\",
        "C:\\Users\\A B\\AppData\\Local\\Aide",
        "tail\\ ",
        "x\\\\\"y z",
        "\"",
        "\\\"",
        " ",
        "\t",
        "é ü",
        "\u{1F600}",
        "a\\\\b c\\\\",
        "end\\",
        "two  spaces",
    ];
    for bin in ["/bin/aided", "/opt/my bin/aided", "/a%b/aided", "C:\\x"] {
        for args in arg_sets {
            out.push(json!({"fn": "unit", "bin": bin, "data": "/data", "args": args}));
        }
    }
    for data in odd {
        out.push(json!({"fn": "unit", "bin": "/bin/aided", "data": data, "args": arg_sets[3]}));
    }
    for i in odd {
        out.push(json!({"fn": "quote", "in": i}));
    }
    for bin in ["C:\\Users\\A B\\AppData\\Local\\Programs\\Aide\\bin\\aidedw.exe", "C:\\a&b<c>\\aided.exe", "aided.exe"]
    {
        for data in
            ["C:\\Users\\A B\\AppData\\Local\\Aide", "D:\\data", "C:\\with \"quote\"\\", "\u{4E2D}\u{6587}\\\u{1F600}"]
        {
            for sid in ["S-1-5-21-1", "S-1-5-21-<x>&"] {
                for extra in &arg_sets[..2] {
                    let mut argv = vec!["run", "--supervise"];
                    argv.extend_from_slice(extra);
                    argv.extend(["--data-dir", data]);
                    out.push(json!({"fn": "task", "bin": bin, "args": argv, "data": sid}));
                }
            }
        }
    }
    for h in [
        "",
        "fffe",
        "fffefffe",
        "fffe610062006300",
        "610062006300",
        "6100620063",
        "616200",
        "00d8",
        "3dd800de",
        "00dc6100",
        "3dd8",
        "fffe00d83dd800de",
    ] {
        out.push(json!({"fn": "utf16", "in": h}));
    }
    let prog = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let prog = prog.to_str().unwrap();
    let mut states = vec![
        format!("Ready\r\n{prog}\r\n1\r\n2026-11-26 08:41:30\r\n"),
        format!("Disabled\r\n{prog}\r\n0\r\n"),
        format!("Running\n{prog}.gone\n267011\n"),
        format!("Ready\n{prog}\n267014\n2026-01-01 00:00:00"),
        format!("  Ready  \n  {prog}  \n 0x41303 \n"),
        String::new(),
        "Ready".into(),
        "Ready\n\n\n\n".into(),
    ];
    for r in [
        "0",
        "-2147024894",
        "0o17",
        "0O17",
        "017",
        "08",
        "1_000",
        "_1",
        "1__0",
        "1_",
        "0x1_f",
        "0x_1f",
        "0_17",
        "99999999999999999999",
        "9223372036854775807",
        "-9223372036854775808",
        "-9223372036854775809",
        "4294967297",
        "12abc",
        "+5",
        "-",
        "+",
        "0x",
        "0b101",
        "0b2",
        "0X1F",
        "0xg",
        "abc",
        " 7",
        "1 2",
        "\u{00a0}3",
        "1e3",
    ] {
        states.push(format!("Ready\n{prog}\n{r}\n2026-12-28 10:00:00\n"));
    }
    for st in states {
        out.push(json!({"fn": "state", "in": st}));
    }
    out
}

#[test]
fn texts_as_go_writes_them() {
    let cases = cases();
    let mut kept = aide_fakes::golden::Golden::open(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/service.jsonl"));
    kept.hide(env!("CARGO_MANIFEST_DIR"), "$CRATE");
    cases.iter().for_each(|c| kept.check(c, &rust_answer(c)));
    kept.done();
}

/// TestTaskXML and TestTaskState, which Go runs on Windows only: the task
/// runs the windowless daemon with its arguments quoted for the command
/// line, its file reads back as written, and what Task Scheduler says of
/// the task reads back (工单 #128).
#[test]
fn task_xml_and_state() {
    let argv: Vec<String> = ["run", "--supervise", "--data-dir", "C:\\Users\\A B\\AppData\\Local\\Aide"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let x = text::task_xml("C:\\Users\\A B\\AppData\\Local\\Programs\\Aide\\bin\\aidedw.exe", &argv, "S-1-5-21-1");
    for want in [
        "<Command>C:\\Users\\A B\\AppData\\Local\\Programs\\Aide\\bin\\aidedw.exe</Command>",
        "<Arguments>run --supervise --data-dir \"C:\\Users\\A B\\AppData\\Local\\Aide\"</Arguments>",
        "<UserId>S-1-5-21-1</UserId>",
        "<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>",
    ] {
        assert!(x.contains(want), "no {want} in\n{x}");
    }
    assert_eq!(text::from_utf16(&text::utf16_file(&x)), x);

    let prog = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let prog = prog.to_str().unwrap();
    let s = text::parse_task_state(&format!("Ready\r\n{prog}\r\n1\r\n2026-11-26 08:41:30\r\n"));
    assert_eq!(
        (s.state.as_str(), s.program.as_str(), s.last_result, s.last_run.as_str()),
        ("Ready", prog, 1, "2026-11-26 08:41:30")
    );
    assert_eq!(s.will_start(), "");
    assert_eq!(s.last_run_text(), "its logon task's last run (2026-11-26 08:41:30) ended with 0x1");
    let s = text::parse_task_state(&format!("Ready\r\n{prog}.gone\r\n267011\r\n"));
    assert!(s.will_start().contains("missing") && s.last_result == 0x41303, "{s:?}");
    let s = text::parse_task_state(&format!("Disabled\r\n{prog}\r\n0\r\n"));
    assert_eq!(s.will_start(), "its logon task is disabled");
}
