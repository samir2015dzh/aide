//! `probe.go`: checking an agent: running its CLI and telling why it
//! could not run.

use std::sync::LazyLock;
use std::time::Instant;

use regex::Regex;


/// `Problem`: why an agent is not available: not found, or found but
/// unable to run, and why (Info::detail says what was printed).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Problem {
    #[default]
    None,
    NotFound,
    /// Its desktop app is installed, not the command line tool (detail:
    /// the app).
    AppWithoutCli,
    /// The machine can't start new programs (out of processes).
    NoProcesses,
    TimedOut,
    /// What runs it is missing (detail: e.g. "node").
    MissingRuntime,
    Failed,
}

impl Problem {
    /// Go's value of the constant (iota).
    pub fn code(self) -> i32 {
        self as i32
    }
}

/// `SearchPath`: the PATH agents are looked for on: the given one, or the
/// login shell's when it is "".
pub fn search_path(path_env: &str) -> String {
    if !path_env.is_empty() {
        return path_env.to_string();
    }
    aide_proc::shellenv::path()
}

/// `ProbeEnv`: the environment for checking an agent: a new terminal's,
/// with the PATH it was looked for on, so a script finds its interpreter.
pub fn probe_env(path_env: &str) -> Vec<String> {
    let mut env = aide_proc::shellenv::without(&aide_proc::shellenv::environ(), &["PATH"]);
    env.push(format!("PATH={}", search_path(path_env)));
    env
}

/// `Probe`: runs bin with args in env and gives what it printed; when it
/// fails, why, as a Problem and a short detail. Past deadline (the check's
/// ctx) it is killed with its group: TimedOut.
pub async fn probe(
    env: &[String],
    bin: &str,
    args: &[String],
    deadline: Option<Instant>,
) -> (Vec<u8>, Problem, String) {
    let run = crate::proc::run_command(bin, args, "", Some(env));
    let out = match deadline {
        Some(d) => match tokio::time::timeout_at(d.into(), run).await {
            Ok(o) => o,
            Err(_) => return (Vec::new(), Problem::TimedOut, String::new()),
        },
        None => run.await,
    };
    match out.result {
        Ok(()) => (out.stdout, Problem::None, String::new()),
        Err(e) => {
            let printed = format!("{}\n{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
            let (p, d) = why_failed(bin, &e, &printed);
            (out.stdout, p, d)
        }
    }
}

static NO_PROCESSES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)resource temporarily unavailable|fork failed|cannot fork|too many processes").unwrap()
});
// "env: node: No such file or directory", "/usr/bin/env: ‘node’: No such file or directory"
static ENV_MISSING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"env: ['‘]?([0-9A-Za-z_.+-]+)['’]?: No such file or directory").unwrap());
// "bad interpreter: /usr/local/bin/node: no such file or directory"
static BAD_INTERPRETER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"bad interpreter: ([^:\t\n\f\r ]+)").unwrap());
// What a launcher prints when the agent it starts is not installed.
static LAUNCHER_ONLY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is-u)\b(?:was|is) not (?:found|installed)\b(?u:.)*\binstall").unwrap());

/// `whyFailed`: why running bin failed, from the error and what it
/// printed.
pub(crate) fn why_failed(bin: &str, err: &crate::Error, printed: &str) -> (Problem, String) {
    let text = err.to_string();
    if err.is_deadline() {
        return (Problem::TimedOut, String::new());
    }
    if text.contains("resource temporarily unavailable") || NO_PROCESSES.is_match(printed) {
        return (Problem::NoProcesses, first_line(printed, err));
    }
    if text.contains("no such file or directory") {
        // The script is there (it was found): what is missing is the
        // interpreter its first line names.
        let run = interpreter(bin);
        if !run.is_empty() {
            return (Problem::MissingRuntime, run);
        }
    }
    if let Some(m) = ENV_MISSING.captures(printed) {
        return (Problem::MissingRuntime, m[1].to_string());
    }
    if let Some(m) = BAD_INTERPRETER.captures(printed) {
        let p = &m[1];
        return (Problem::MissingRuntime, p.rsplit('/').next().unwrap_or(p).to_string());
    }
    // A launcher with no agent behind it: what was found only says the
    // agent itself is not installed (VS Code's copilot shim).
    if LAUNCHER_ONLY.is_match(printed) {
        return (Problem::NotFound, first_line(printed, err));
    }
    (Problem::Failed, first_line(printed, err))
}

/// `interpreter`: the program a script's "#!" line runs ("node" for
/// "#!/usr/bin/env node"), or "".
fn interpreter(script: &str) -> String {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(script) else { return String::new() };
    let mut b = [0u8; 256];
    let n = f.read(&mut b).unwrap_or(0);
    let s = String::from_utf8_lossy(&b[..n]);
    let line = s.split('\n').next().unwrap_or("");
    let Some(rest) = line.strip_prefix("#!") else { return String::new() };
    let words: Vec<&str> = rest.split_whitespace().collect();
    if words.is_empty() {
        return String::new();
    }
    let base = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
    if base(words[0]) == "env" && words.len() > 1 {
        return words[words.len() - 1].to_string();
    }
    base(words[0])
}

/// `firstLine`: the first line printed, or the error when nothing was,
/// cut to a length a screen can show.
fn first_line(printed: &str, err: &crate::Error) -> String {
    let mut line = printed.split('\n').map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string();
    if line.is_empty() {
        line = err.to_string();
    }
    let r: Vec<char> = line.chars().collect();
    if r.len() > 200 {
        line = r[..200].iter().collect::<String>() + "…";
    }
    line
}

/// `Exists`: bin is a path to a file.
pub fn exists(bin: &str) -> bool {
    // On Windows a program named without its extension exists too.
    #[cfg(windows)]
    let there = !crate::shim::executable(bin).is_empty();
    #[cfg(not(windows))]
    let there = crate::proc::file_exists(bin);
    !bin.is_empty() && there
}

/// `AppWithoutCLI`: the first of apps (bundle names) installed in
/// /Applications or ~/Applications, or "".
pub fn app_without_cli(apps: &[&str]) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    for a in apps {
        for dir in ["/Applications".to_string(), format!("{home}/Applications")] {
            if std::fs::metadata(format!("{dir}/{a}")).is_ok_and(|m| m.is_dir()) {
                return a.to_string();
            }
        }
    }
    String::new()
}

#[cfg(test)]
mod tests;
