//! The test runner: tests one after the other, each reported in the words
//! of `go test -v` ("--- PASS: TestName (1.23s)"), which scripts/e2e_shards.py
//! reads and people know. Not cargo's harness, which knows no skipping, no
//! cleanups in order, no subtests and no time limit.

use std::any::Any;
use std::fmt::Display;
use std::io::Write;
use std::panic::{AssertUnwindSafe, Location, catch_unwind, panic_any, resume_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use regex::Regex;

/// A test, as the table of them has it.
pub struct Test {
    pub name: &'static str,
    pub run: fn(&T),
}

/// The test that runs: how it fails, skips, says things and cleans up.
#[derive(Clone)]
pub struct T(Arc<Inner>);

struct Inner {
    name: String,
    parent: Option<T>,
    failed: AtomicBool,
    skipped: AtomicBool,
    cleanups: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
    temp: Mutex<Option<PathBuf>>,
    temps: AtomicUsize,
    /// The results of its subtests, told after its own.
    results: Mutex<String>,
}

/// A subtest, for `run_parallel`.
pub type Subtest<'a> = Box<dyn FnOnce(&T) + Send + 'a>;

/// What `fatal` and `skip` end a test with; whatever went wrong is told.
struct Ended;

impl T {
    fn new(name: String, parent: Option<T>) -> T {
        T(Arc::new(Inner {
            name,
            parent,
            failed: AtomicBool::new(false),
            skipped: AtomicBool::new(false),
            cleanups: Mutex::default(),
            temp: Mutex::default(),
            temps: AtomicUsize::new(0),
            results: Mutex::default(),
        }))
    }

    pub fn name(&self) -> &str {
        &self.0.name
    }

    /// Whether it failed so far, or one of its subtests did.
    pub fn failed(&self) -> bool {
        self.0.failed.load(Ordering::SeqCst)
    }

    fn fail(&self) {
        self.0.failed.store(true, Ordering::SeqCst);
        if let Some(p) = &self.0.parent {
            p.fail();
        }
    }

    #[track_caller]
    pub fn log(&self, what: impl Display) {
        say(Location::caller(), &what.to_string());
    }

    /// Fails the test, which goes on.
    #[track_caller]
    pub fn error(&self, what: impl Display) {
        say(Location::caller(), &what.to_string());
        self.fail();
    }

    /// Fails the test and ends it (from its own thread or one it joins).
    #[track_caller]
    pub fn fatal(&self, what: impl Display) -> ! {
        self.error(what);
        panic_any(Ended)
    }

    /// Ends the test here if it failed.
    pub fn stop_if_failed(&self) {
        if self.failed() {
            panic_any(Ended)
        }
    }

    #[track_caller]
    pub fn skip(&self, why: impl Display) -> ! {
        say(Location::caller(), &why.to_string());
        self.0.skipped.store(true, Ordering::SeqCst);
        panic_any(Ended)
    }

    /// Skips a test that can't run on Windows.
    #[track_caller]
    pub fn unix_only(&self, why: &str) {
        if cfg!(windows) {
            self.skip(format!("Unix only: {why}"));
        }
    }

    /// Has f run when the test is over, the last one given first.
    pub fn cleanup(&self, f: impl FnOnce() + Send + 'static) {
        self.0.cleanups.lock().unwrap().push(Box::new(f));
    }

    /// A folder of its own, removed after the test: which fails when that
    /// can't be done, for then something it started still writes there.
    #[track_caller]
    pub fn temp_dir(&self) -> String {
        let mut temp = self.0.temp.lock().unwrap();
        let root = temp.get_or_insert_with(|| {
            let short: String = self.0.name.chars().filter(|c| c.is_alphanumeric()).collect();
            let dir = tempfile::Builder::new().prefix(&short).tempdir().or_fatal(self, "a temp folder").keep();
            let (t, d) = (self.clone(), dir.clone());
            self.cleanup(move || {
                let end = Instant::now() + Duration::from_secs(2);
                while let Err(e) = std::fs::remove_dir_all(&d) {
                    if !cfg!(windows) || Instant::now() > end {
                        t.error(format_args!("removing its temp folder: {e}"));
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            });
            dir
        });
        let n = self.0.temps.fetch_add(1, Ordering::SeqCst) + 1;
        let dir = root.join(format!("{n:03}"));
        std::fs::create_dir(&dir).or_fatal(self, "a temp folder");
        dir.into_os_string().into_string().expect("a temp folder's name")
    }

    /// Runs f as the subtest `name`, if -run names it; whether it passed.
    pub fn run(&self, name: &str, f: impl FnOnce(&T)) -> bool {
        let full = format!("{}/{}", self.0.name, name.replace(' ', "_"));
        if !options().selects(&full) {
            return true;
        }
        let t = T::new(full, Some(self.clone()));
        t.go(f);
        !t.failed()
    }

    /// Runs subtests side by side, as many at once as -parallel says.
    pub fn run_parallel(&self, tests: Vec<(String, Subtest<'_>)>) {
        let queue = Mutex::new(tests.into_iter());
        std::thread::scope(|s| {
            for _ in 0..options().parallel {
                s.spawn(|| {
                    loop {
                        let next = queue.lock().unwrap().next();
                        let Some((name, f)) = next else { return };
                        self.run(&name, f);
                    }
                });
            }
        });
    }

    /// Runs f as this test, with its cleanups, and tells how it went.
    fn go(&self, f: impl FnOnce(&T)) {
        out(&format!("=== RUN   {}\n", self.0.name));
        let began = Instant::now();
        self.guard(|| f(self));
        loop {
            let next = self.0.cleanups.lock().unwrap().pop();
            let Some(f) = next else { break };
            self.guard(f);
        }
        let how = match (self.failed(), self.0.skipped.load(Ordering::SeqCst)) {
            (true, _) => "FAIL",
            (_, true) => "SKIP",
            _ => "PASS",
        };
        let depth = self.0.name.matches('/').count();
        let line = format!(
            "{}--- {how}: {} ({:.2}s)\n{}",
            "    ".repeat(depth),
            self.0.name,
            began.elapsed().as_secs_f64(),
            self.0.results.lock().unwrap()
        );
        match &self.0.parent {
            Some(p) => p.0.results.lock().unwrap().push_str(&line),
            None => out(&line),
        }
    }

    /// Runs f; a panic in it (the hook told of it) fails the test.
    fn guard(&self, f: impl FnOnce()) {
        if let Err(e) = catch_unwind(AssertUnwindSafe(f))
            && !e.is::<Ended>()
        {
            self.fail();
        }
    }
}

/// Fails the test, which goes on: `error!(t, "format", …)`.
#[macro_export]
macro_rules! error {
    ($t:expr, $($arg:tt)+) => { $t.error(format_args!($($arg)+)) };
}

/// Fails the test and ends it: `fatal!(t, "format", …)`.
#[macro_export]
macro_rules! fatal {
    ($t:expr, $($arg:tt)+) => { $t.fatal(format_args!($($arg)+)) };
}

/// What must be there for the test to go on.
pub trait OrFatal<V> {
    /// The value, or the test's end, saying what it was.
    fn or_fatal(self, t: &T, what: impl Display) -> V;
}

impl<V, E: Display> OrFatal<V> for Result<V, E> {
    #[track_caller]
    fn or_fatal(self, t: &T, what: impl Display) -> V {
        match self {
            Ok(v) => v,
            Err(e) => t.fatal(format_args!("{what}: {e}")),
        }
    }
}

impl<V> OrFatal<V> for Option<V> {
    #[track_caller]
    fn or_fatal(self, t: &T, what: impl Display) -> V {
        match self {
            Some(v) => v,
            None => t.fatal(what),
        }
    }
}

/// Joins a thread a test started; its panic goes on in this one.
pub fn join<R>(h: std::thread::JoinHandle<R>) -> R {
    h.join().unwrap_or_else(|e: Box<dyn Any + Send>| resume_unwind(e))
}

/// What a panic says.
fn said(payload: &(dyn Any + Send)) -> &str {
    let text = payload.downcast_ref::<String>().map(String::as_str);
    text.or_else(|| payload.downcast_ref::<&str>().copied()).unwrap_or("?")
}

fn out(s: &str) {
    let mut o = std::io::stdout().lock();
    let _ = o.write_all(s.as_bytes());
    let _ = o.flush();
}

fn say(at: &Location, what: &str) {
    let file = at.file().rsplit(['/', '\\']).next().unwrap_or("");
    out(&format!("    {file}:{}: {}\n", at.line(), what.trim_end().replace('\n', "\n        ")));
}

/// The command line: go test's flags, with or without "test." before them.
pub struct Options {
    run: Vec<Regex>,
    skip: Option<Regex>,
    list: Option<Regex>,
    timeout: Duration,
    parallel: usize,
}

impl Options {
    /// Whether -run and -skip let the test (or the subtest a/b) run: each
    /// part of its name by the part of -run at its place.
    fn selects(&self, name: &str) -> bool {
        name.split('/').zip(&self.run).all(|(n, r)| r.is_match(n))
            && !self.skip.as_ref().is_some_and(|r| r.is_match(name))
    }
}

static OPTIONS: OnceLock<Options> = OnceLock::new();

fn options() -> &'static Options {
    OPTIONS.get().expect("the runner's options")
}

fn parse(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut o = Options { run: vec![], skip: None, list: None, timeout: Duration::from_secs(45 * 60), parallel: cpus };
    let re = |s: &str| Regex::new(s).map_err(|e| e.to_string());
    let mut args = args;
    while let Some(a) = args.next() {
        let flag = a.trim_start_matches('-').trim_start_matches("test.").to_string();
        let (flag, value) = match flag.split_once('=') {
            Some((f, v)) => (f.to_string(), Some(v.to_string())),
            None => (flag, None),
        };
        if flag == "v" {
            continue;
        }
        let value = value.or_else(|| args.next()).ok_or(format!("{a} needs a value"))?;
        match flag.as_str() {
            "run" => o.run = value.split('/').map(re).collect::<Result<_, _>>()?,
            "skip" => o.skip = if value.is_empty() { None } else { Some(re(&value)?) },
            "list" => o.list = Some(re(&value)?),
            "timeout" => {
                o.timeout = aide_cli::godur::parse(&value)
                    .map_err(|e| e.to_string())
                    .map(|d| Duration::from_nanos(u64::try_from(d).unwrap_or(0)))?
            }
            "parallel" => o.parallel = value.parse().map_err(|e| format!("{a}: {e}"))?,
            "count" => {}
            _ => return Err(format!("unknown flag {a}")),
        }
    }
    Ok(o)
}

/// Has a panic told as a test's failure; the end of a test is none.
fn tell_panics() {
    std::panic::set_hook(Box::new(|p| {
        if p.payload().is::<Ended>() {
            return;
        }
        let at = p.location().map(|l| (l.file(), l.line())).unwrap_or(("?", 0));
        out(&format!("    {}:{}: panic: {}\n", at.0, at.1, said(p.payload())));
        if std::env::var_os("RUST_BACKTRACE").is_some() {
            out(&format!("{}\n", std::backtrace::Backtrace::force_capture()));
        }
    }));
}

/// Runs f outside the table of tests, with a test's helpers and cleanups;
/// whether it went well (aide-bench).
pub fn alone(name: &str, f: impl FnOnce(&T)) -> bool {
    tell_panics();
    let t = T::new(name.into(), None);
    t.go(f);
    !t.failed()
}

/// Runs the tests the command line names; the program's exit status. setup
/// runs before the first one, and what it returns is dropped after the last.
pub fn main<S>(tests: &[Test], setup: impl FnOnce() -> S) -> i32 {
    let o = match parse(std::env::args().skip(1)) {
        Ok(o) => OPTIONS.get_or_init(|| o),
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    if let Some(l) = &o.list {
        for t in tests.iter().filter(|t| l.is_match(t.name)) {
            println!("{}", t.name);
        }
        return 0;
    }
    tell_panics();
    let _state = setup();
    static NOW: Mutex<&str> = Mutex::new("");
    let limit = o.timeout;
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        out(&format!("panic: test timed out after {limit:?}\n\trunning tests: {}\nFAIL\n", NOW.lock().unwrap()));
        crate::program::kill_all();
        std::process::exit(2);
    });
    let mut failed = false;
    for test in tests.iter().filter(|t| o.selects(t.name)) {
        *NOW.lock().unwrap() = test.name;
        let t = T::new(test.name.to_string(), None);
        let run = test.run;
        let of = t.clone();
        let h = std::thread::Builder::new().name(test.name.into()).stack_size(16 << 20).spawn(move || of.go(run));
        let _ = h.expect("a thread for the test").join();
        failed |= t.failed();
    }
    out(if failed { "FAIL\n" } else { "PASS\n" });
    failed as i32
}

#[cfg(test)]
/// Runs f as a test; how it went, with its subtests' results.
pub(crate) fn told(f: impl FnOnce(&T)) -> (T, String) {
    OPTIONS.get_or_init(|| parse(["-run=^TestX$/^(a|b)".to_string()].into_iter()).unwrap());
    let parent = T::new("TestP".into(), None);
    let t = T::new("TestX".into(), Some(parent.clone()));
    t.go(f);
    let said = parent.0.results.lock().unwrap().clone();
    assert_eq!(parent.failed(), t.failed());
    (t, said)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn results() {
        assert!(told(|_| {}).1.starts_with("--- PASS: TestX (0."));
        assert!(told(|t| t.skip("no")).1.starts_with("--- SKIP: TestX "));
        assert!(told(|t| t.fatal("no")).1.starts_with("--- FAIL: TestX "));
        assert!(told(|_| panic!("a bug")).1.starts_with("--- FAIL: TestX "));
        // An error does not end it, a cleanup's failure is the test's.
        let mut after = false;
        let (t, _) = told(|t| {
            t.error("no");
            after = true;
        });
        assert!(after && t.failed());
        assert!(told(|t| t.cleanup(|| panic!("a bug"))).0.failed());
        // A failure in another thread, too.
        assert!(told(|t| std::thread::scope(|s| drop(s.spawn(|| t.error("no"))))).0.failed());
    }

    #[test]
    fn cleanups_run_last_first_and_after_a_failure() {
        let order = Arc::new(Mutex::new(vec![]));
        let (o1, o2) = (order.clone(), order.clone());
        let mut dir = String::new();
        told(|t| {
            dir = t.temp_dir();
            let d = dir.clone();
            t.cleanup(move || o1.lock().unwrap().push(("first", Path::new(&d).exists())));
            t.cleanup(move || o2.lock().unwrap().push(("second", true)));
            t.fatal("no")
        });
        assert_eq!(*order.lock().unwrap(), [("second", true), ("first", true)]);
        assert!(!Path::new(&dir).exists());
    }

    #[test]
    fn subtests() {
        let ran = Mutex::new(vec![]);
        let (t, said) = told(|t| {
            assert!(t.run("a one", |t| ran.lock().unwrap().push(t.name().to_string())));
            assert!(t.run("not named", |_| panic!("not to run")));
            assert!(!t.run("b", |t| t.fatal("no")));
            let list = (0..4).map(|i| (format!("a{i}"), Box::new(|_: &T| {}) as Subtest));
            t.run_parallel(list.collect());
        });
        assert_eq!(*ran.lock().unwrap(), ["TestX/a_one"]);
        assert!(t.failed());
        let lines: Vec<&str> = said.lines().map(|l| l.split(" (").next().unwrap()).collect();
        assert_eq!(lines[..3], ["--- FAIL: TestX", "    --- PASS: TestX/a_one", "    --- FAIL: TestX/b"], "{said}");
        assert_eq!(lines.len(), 7, "{said}");
    }

    #[test]
    fn flags() {
        let of = |a: &[&str]| parse(a.iter().map(|s| s.to_string()));
        let o =
            of(&["-test.run", "^TestA$/^b$", "-test.v", "-count=1", "-test.timeout=20m", "-skip", "^TestA/x"]).unwrap();
        assert_eq!(o.timeout, Duration::from_secs(1200));
        assert!(o.selects("TestA") && o.selects("TestA/b") && !o.selects("TestA/c") && !o.selects("TestB"));
        assert!(of(&["-skip", "^(TestA|TestB)$"]).unwrap().selects("TestC"));
        assert!(!of(&["-skip", "^(TestA|TestB)$"]).unwrap().selects("TestB"));
        assert!(of(&["-nope=1"]).is_err() && of(&["-run"]).is_err());
    }
}
