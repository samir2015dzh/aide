//! The script language of scriptclaude, scriptcodex and scriptpi, the
//! stand-ins the provider conformance suite talks to: the fake provider's,
//! as much of it as the suite uses. A message is run line by line:
//!
//! ```text
//! say <text>            a reply
//! draft <a>|<b>|...     reply deltas
//! write <path> <text>   a tool call that writes a file
//! shell <command>       a tool call that runs sh -c
//! tool-sleep <d>        a tool call that sleeps d
//! sleep <d>             a pause
//! images                says the names of the images it was sent
//! ask <h>|<q>|<a>,<b>   a question, then says the answer
//! args                  says the arguments it was started with
//! fail <text>           the turn fails with text
//! ```

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::{Value, json};

use crate::{cut, duration, pause};

/// A tool call, for the agent to name in its own protocol.
pub enum Tool<'a> {
    Write { path: &'a Path, text: &'a str },
    Shell(&'a str),
}

pub struct Question<'a> {
    pub header: &'a str,
    pub question: &'a str,
    /// Each with a label and an empty description.
    pub options: Vec<Value>,
}

/// How an agent tells, in its own protocol, what the script does.
pub trait Agent {
    /// The next line of the turn's script, None when the turn is over.
    fn next(&mut self) -> Option<String>;
    fn delta(&mut self, text: &str);
    fn say(&mut self, text: &str);
    /// Announces the call, runs it (when it may) and reports its result:
    /// what it said, and whether it failed.
    fn tool(&mut self, tool: &Tool, run: &mut dyn FnMut() -> (String, bool));
    fn images(&mut self) -> Vec<String> {
        Vec::new()
    }
    fn ask(&mut self, _: &Question) -> String {
        String::new()
    }
    /// Where its tools work.
    fn dir(&self) -> PathBuf {
        std::env::current_dir().unwrap_or_default()
    }
}

/// Runs a turn; Err is what a `fail` line says.
pub fn run(a: &mut dyn Agent) -> Result<(), String> {
    while let Some(line) = a.next() {
        let (cmd, arg) = cut(line.trim());
        match cmd {
            "say" => a.say(&arg.replace("\\n", "\n")),
            "draft" => {
                for piece in arg.split('|') {
                    a.delta(piece);
                    std::thread::sleep(Duration::from_millis(30));
                }
            }
            "sleep" => std::thread::sleep(pause(duration(arg))),
            "write" => {
                let (path, text) = cut(arg);
                let path = a.dir().join(path);
                let text = format!("{text}\n");
                a.tool(&Tool::Write { path: &path, text: &text }, &mut || match std::fs::write(&path, &text) {
                    Ok(()) => (format!("wrote {}", path.display()), false),
                    Err(e) => (e.to_string(), true),
                });
            }
            "shell" => {
                let dir = a.dir();
                a.tool(&Tool::Shell(arg), &mut || {
                    let sh = Command::new("sh").arg("-c").arg(format!("exec 2>&1; {arg}")).current_dir(&dir).output();
                    match sh {
                        Ok(o) => (String::from_utf8_lossy(&o.stdout).trim().to_string(), !o.status.success()),
                        Err(e) => (e.to_string(), true),
                    }
                });
            }
            "tool-sleep" => a.tool(&Tool::Shell(&format!("sleep {arg}")), &mut || {
                std::thread::sleep(pause(duration(arg)));
                ("slept".into(), false)
            }),
            "images" => {
                let names = a.images().join(", ");
                a.say(&format!("images: {names}"));
            }
            "ask" => {
                let mut parts = arg.splitn(3, '|');
                let mut part = || parts.next().unwrap_or_default();
                let (header, question) = (part(), part());
                let options = part().split(',').filter(|o| !o.is_empty());
                let options = options.map(|o| json!({"label": o, "description": ""})).collect();
                let answer = a.ask(&Question { header, question, options });
                a.say(&answer);
            }
            "args" => a.say(&std::env::args().skip(1).collect::<Vec<_>>().join(" ")),
            "fail" => return Err(arg.to_string()),
            _ => {}
        }
    }
    Ok(())
}
