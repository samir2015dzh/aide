//! Answers kept beside a test, one a line: `{"case": …, "is": …}`. Most
//! were Go's, checked against the Go code before it went (工单 #320 S4).
//! AIDE_UPDATE_GOLDEN=1 writes the ones the code gives now.

use std::path::PathBuf;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// A long text kept whole in `path`: panics at the first line that is not
/// as kept. AIDE_UPDATE_GOLDEN=1 writes it.
#[track_caller]
pub fn text(path: &str, got: &str) {
    if std::env::var_os("AIDE_UPDATE_GOLDEN").is_some() {
        return std::fs::write(path, got).unwrap_or_else(|e| panic!("{path}: {e}"));
    }
    let want = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}")).replace("\r\n", "\n");
    if want == got {
        return;
    }
    let same = want.lines().zip(got.lines()).take_while(|(w, g)| w == g).count();
    let some = |s: &str| s.lines().skip(same.saturating_sub(8)).take(24).collect::<Vec<_>>().join("\n  ");
    panic!("{path}:{}\nwant\n  {}\ngot\n  {}", same + 1, some(&want), some(got));
}

/// Asks `answer` each case kept in `path` and panics with the answers that
/// are not the ones kept. A case is added as a line with no "is", then
/// AIDE_UPDATE_GOLDEN=1. `names` are what the cases call this run's folders.
#[track_caller]
pub fn replay(path: &str, names: &[(&str, &'static str)], mut answer: impl FnMut(&Value) -> Value) {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut g = Golden::open(path);
    names.iter().for_each(|(what, name)| g.hide(what, name));
    for line in text.lines() {
        let kept: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("{path}: {e}: {line}"));
        let case =
            renamed(&kept["case"], &|s| names.iter().fold(s.to_string(), |s, (what, name)| s.replace(name, what)));
        let got = answer(&case);
        g.check(&case, &got);
    }
    g.done();
}

/// `v` with each string in it put through `f`.
fn renamed(v: &Value, f: &dyn Fn(&str) -> String) -> Value {
    match v {
        Value::String(s) => f(s).into(),
        Value::Array(a) => a.iter().map(|v| renamed(v, f)).collect(),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), renamed(v, f))).collect()),
        v => v.clone(),
    }
}

/// An answer longer than this many bytes is kept as its hash.
const LONG: usize = 600;

pub struct Golden {
    path: PathBuf,
    want: std::vec::IntoIter<String>,
    /// Update: what to write instead of comparing.
    new: Option<Vec<String>>,
    hidden: Vec<(String, &'static str)>,
    bad: Vec<String>,
    asked: usize,
}

impl Golden {
    /// The answers in `path`, a file of the test's crate:
    /// `concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/x.jsonl")`.
    pub fn open(path: &str) -> Golden {
        let new = (std::env::var_os("AIDE_UPDATE_GOLDEN").is_some()).then(Vec::new);
        let text = match &new {
            Some(_) => String::new(),
            None => std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}")),
        };
        let want: Vec<String> = text.lines().map(String::from).collect();
        Golden { path: path.into(), want: want.into_iter(), new, hidden: vec![], bad: vec![], asked: 0 }
    }

    /// `what`, a folder of this run say, is kept as `name`.
    pub fn hide(&mut self, what: &str, name: &'static str) {
        self.hidden.push((what.into(), name));
    }

    /// The code answers `case` with `got`: the next answer kept must be it.
    pub fn check(&mut self, case: &Value, got: &Value) {
        self.asked += 1;
        let mut is = self.hiding(got);
        let text = is.to_string();
        if text.len() > LONG {
            let sum: String = Sha256::digest(&text).iter().map(|b| format!("{b:02x}")).collect();
            is = json!({"sha256": sum, "bytes": text.len()});
        }
        let line = json!({"case": self.hiding(case), "is": is}).to_string();
        if let Some(new) = &mut self.new {
            return new.push(line);
        }
        let want = self.want.next().unwrap_or_else(|| "nothing".into());
        if line != want {
            self.bad.push(format!(
                "  want {want}\n  got  {line}\n  that is {}",
                got.to_string().chars().take(4000).collect::<String>()
            ));
        }
    }

    fn hiding(&self, v: &Value) -> Value {
        renamed(v, &|s| self.hidden.iter().fold(s.to_string(), |s, (what, name)| s.replace(what, name)))
    }

    /// All cases asked: panics with those that differ.
    #[track_caller]
    pub fn done(self) {
        if let Some(new) = self.new {
            std::fs::create_dir_all(self.path.parent().expect("a folder")).expect("the folder of the answers");
            return std::fs::write(&self.path, new.join("\n") + "\n").expect("write the answers");
        }
        let left = self.want.len();
        assert!(
            self.bad.is_empty() && left == 0,
            "{}: {} of {} differ, {left} not asked:\n{}",
            self.path.display(),
            self.bad.len(),
            self.asked,
            self.bad.join("\n")
        );
    }
}
