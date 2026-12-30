//! The texts the service is defined by, as Go writes them byte for byte:
//! the launchd job, the systemd unit, the Task Scheduler task and its
//! UTF-16 file, and what Task Scheduler says of the task. None of them
//! touches the system; `tests/service_texts.rs` compares them with Go's.

/// `xmlEscape`: &, < and > (what the texts' values may hold).
pub fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Go's `filepath.Join` on Unix: the elements joined with `/` and cleaned
/// (`path.Clean`).
pub fn join_unix(elems: &[&str]) -> String {
    let parts: Vec<&str> = elems.iter().copied().filter(|e| !e.is_empty()).collect();
    if parts.is_empty() {
        return String::new();
    }
    clean_unix(&parts.join("/"))
}

/// `path.Clean`.
pub fn clean_unix(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let rooted = p.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|l| *l != "..") {
                    out.pop();
                } else if !rooted {
                    out.push("..");
                }
            }
            x => out.push(x),
        }
    }
    let s = out.join("/");
    match (rooted, s.is_empty()) {
        (true, _) => format!("/{s}"),
        (false, true) => ".".into(),
        (false, false) => s,
    }
}

/// `plistText`: the launchd job Install writes, labelled `label`. It is
/// Interactive, as the Mac app's own job is, because git and the agents
/// aided starts inherit it and do what the person asked for: launchd's other
/// types hold them back (docs/technical-design.md §6.1).
pub fn plist_text(label: &str, bin: &str, data_dir: &str, log_dir: &str, args: &[String]) -> String {
    let log = xml_escape(&join_unix(&[log_dir, "aided.log"]));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{label}</string>
  <key>ProgramArguments</key>
  <array><string>{}</string><string>run</string>{}<string>--data-dir</string><string>{}</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ProcessType</key><string>Interactive</string>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#,
        xml_escape(bin),
        plist_args(args),
        xml_escape(data_dir)
    )
}

/// `delegateLine`.
pub const DELEGATE_LINE: &str = "Delegate=memory";

/// `unitText`: the systemd unit Install writes. Delegate=memory hands aided
/// its cgroup for the agents' memory guard (`memguard`, 工单 #249); systemd
/// before 236 ignores it, with a warning, and there is no guard.
pub fn unit_text(bin: &str, data_dir: &str, args: &[String]) -> String {
    format!(
        "[Unit]
Description=Aide daemon
After=network-online.target

[Service]
{DELEGATE_LINE}
ExecStart={} run {}--data-dir {}
Restart=always
RestartSec=5

[Install]
WantedBy=default.target
",
        systemd_quote(bin),
        unit_args(args),
        systemd_quote(data_dir)
    )
}

fn plist_args(args: &[String]) -> String {
    args.iter().map(|a| format!("<string>{}</string>", xml_escape(a))).collect()
}

fn unit_args(args: &[String]) -> String {
    args.iter().map(|a| systemd_quote(a) + " ").collect()
}

/// `systemdQuote`: an ExecStart= token, with % specifiers doubled, and in
/// C-style double quotes when it holds white space or quoting or escape
/// characters.
pub fn systemd_quote(s: &str) -> String {
    let escaped = s.replace('%', "%%");
    if escaped.is_empty() || escaped.contains([' ', '\t', '\r', '\n', '"', '\'', '\\', ';', ':']) {
        return format!("\"{}\"", escaped.replace('\\', "\\\\").replace('"', "\\\""));
    }
    escaped
}

/// `taskXML`: the task Install registers on Windows: at this user's logon,
/// as this user, with no time limit, even on battery.
pub fn task_xml(bin: &str, argv: &[String], sid: &str) -> String {
    let quoted: Vec<String> = argv.iter().map(|a| escape_arg(a)).collect();
    let sid = xml_escape(sid);
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Aide: runs coding agent sessions for your agents.</Description></RegistrationInfo>
  <Triggers>
    <LogonTrigger><Enabled>true</Enabled><UserId>{sid}</UserId></LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <IdleSettings><StopOnIdleEnd>false</StopOnIdleEnd><RestartOnIdle>false</RestartOnIdle></IdleSettings>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec><Command>{}</Command><Arguments>{}</Arguments></Exec>
  </Actions>
</Task>
"#,
        xml_escape(bin),
        xml_escape(&quoted.join(" "))
    )
}

/// Go's `syscall.EscapeArg` (Windows): s quoted for a command line as
/// CommandLineToArgvW reads it back.
pub fn escape_arg(s: &str) -> String {
    if s.is_empty() {
        return "\"\"".into();
    }
    let b = s.as_bytes();
    let needs_backslash = b.iter().any(|&c| c == b'"' || c == b'\\');
    let has_space = b.iter().any(|&c| c == b' ' || c == b'\t');
    if !needs_backslash && !has_space {
        return s.into();
    }
    if !needs_backslash {
        return format!("\"{s}\"");
    }
    let mut out = Vec::with_capacity(b.len() + 2);
    if has_space {
        out.push(b'"');
    }
    let mut slashes = 0;
    for &c in b {
        match c {
            b'\\' => slashes += 1,
            b'"' => {
                out.extend(std::iter::repeat_n(b'\\', slashes + 1));
                slashes = 0;
            }
            _ => slashes = 0,
        }
        out.push(c);
    }
    if has_space {
        out.extend(std::iter::repeat_n(b'\\', slashes));
        out.push(b'"');
    }
    String::from_utf8(out).expect("only ASCII was added")
}

/// `utf16File`: s as Task Scheduler reads a task file: UTF-16LE, with a BOM.
pub fn utf16_file(s: &str) -> Vec<u8> {
    std::iter::once(0xFEFF).chain(s.encode_utf16()).flat_map(u16::to_le_bytes).collect()
}

/// `fromUTF16`.
pub fn from_utf16(b: &[u8]) -> String {
    let u: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    let s = String::from_utf16_lossy(&u);
    s.strip_prefix('\u{FEFF}').map(str::to_string).unwrap_or(s)
}

/// `taskState`: the installed task as Task Scheduler has it: its state
/// (Ready, Running, Disabled…: the enum's names, not the system's language),
/// the program it starts, and how its last run ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskState {
    pub state: String,
    pub program: String,
    pub last_result: u32,
    pub last_run: String,
}

/// `parseTaskState`: the lines the query prints.
pub fn parse_task_state(out: &str) -> TaskState {
    let out = out.replace('\r', "");
    let lines: Vec<&str> = out.split('\n').collect();
    let line = |i: usize| lines.get(i).map(|l| l.trim().to_string()).unwrap_or_default();
    TaskState { state: line(0), program: line(1), last_result: sscan_int(&line(2)) as u32, last_run: line(3) }
}

/// `fmt.Sscan(s, &int64)`: the integer s starts with (Go's literal syntax:
/// a sign, 0b, 0o, 0x or 0 prefixes, underscores), 0 where there is none.
fn sscan_int(s: &str) -> i64 {
    let s = s.trim_start();
    let b = s.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let (digits, have): (&[u8], bool) = if b.get(i) == Some(&b'0') {
        i += 1;
        match b.get(i) {
            Some(b'b' | b'B') => {
                i += 1;
                (b"01_", true)
            }
            Some(b'o' | b'O') => {
                i += 1;
                (b"01234567_", true)
            }
            Some(b'x' | b'X') => {
                i += 1;
                (b"0123456789aAbBcCdDeEfF_", true)
            }
            _ => (b"01234567_", true),
        }
    } else {
        (b"0123456789_", false)
    };
    let start = i;
    while i < b.len() && digits.contains(&b[i]) {
        i += 1;
    }
    if !have && i == start {
        return 0;
    }
    parse_int_base0(&s[..i]).unwrap_or(0)
}

/// `strconv.ParseInt(s, 0, 64)`.
fn parse_int_base0(s0: &str) -> Option<i64> {
    let (neg, s) = match s0.as_bytes().first()? {
        b'-' => (true, &s0[1..]),
        b'+' => (false, &s0[1..]),
        _ => (false, s0),
    };
    if s.is_empty() {
        return None;
    }
    let lower = |c: u8| c | 0x20;
    let b = s.as_bytes();
    let (base, rest) = if b[0] == b'0' {
        match (b.len() >= 3).then(|| lower(b[1])) {
            Some(b'b') => (2, &s[2..]),
            Some(b'o') => (8, &s[2..]),
            Some(b'x') => (16, &s[2..]),
            _ => (8, &s[1..]),
        }
    } else {
        (10, s)
    };
    let mut n: u64 = 0;
    let mut underscores = false;
    for c in rest.bytes() {
        if c == b'_' {
            underscores = true;
            continue;
        }
        let d = (c as char).to_digit(16)? as u64;
        if d >= base {
            return None;
        }
        n = n.checked_mul(base)?.checked_add(d)?;
    }
    if underscores && !underscore_ok(s0) {
        return None;
    }
    if neg {
        if n > 1 << 63 {
            return None;
        }
        Some((n as i64).wrapping_neg())
    } else {
        i64::try_from(n).ok()
    }
}

/// `strconv.underscoreOK`: underscores only between digits, or after a base
/// prefix.
fn underscore_ok(s: &str) -> bool {
    let mut b = s.as_bytes();
    if let Some(b'-' | b'+') = b.first() {
        b = &b[1..];
    }
    let mut saw = b'^';
    let mut i = 0;
    let mut hex = false;
    if b.len() >= 2 && b[0] == b'0' && matches!(b[1] | 0x20, b'b' | b'o' | b'x') {
        i = 2;
        saw = b'0';
        hex = b[1] | 0x20 == b'x';
    }
    while i < b.len() {
        let c = b[i];
        i += 1;
        if c.is_ascii_digit() || (hex && (b'a'..=b'f').contains(&(c | 0x20))) {
            saw = b'0';
            continue;
        }
        if c == b'_' {
            if saw != b'0' {
                return false;
            }
            saw = b'_';
            continue;
        }
        if saw == b'_' {
            return false;
        }
        saw = b'!';
    }
    saw != b'_'
}

impl TaskState {
    /// `willStart`: why the task cannot start the daemon at logon, or "".
    pub fn will_start(&self) -> String {
        if self.state == "Disabled" {
            return "its logon task is disabled".into();
        }
        if std::fs::metadata(&self.program).is_err() {
            return format!("its logon task's program is missing: {}", self.program);
        }
        String::new()
    }

    /// `lastRunText`: how its last run ended.
    pub fn last_run_text(&self) -> String {
        match self.last_result {
            0x41303 => "its logon task has not run since it was registered".into(), // SCHED_S_TASK_HAS_NOT_RUN
            0x41306 => format!("its logon task was ended ({})", self.last_run),     // SCHED_S_TASK_TERMINATED
            0 => format!("its supervisor stopped cleanly ({})", self.last_run),
            r => format!("its logon task's last run ({}) ended with {r:#x}", self.last_run),
        }
    }
}
