//! Where a command's words go: the document of one run for a caller that
//! holds the credentials, or this process's own stdout and stderr, in the
//! person's language.

use std::io::Write;
use std::sync::Mutex;

use crate::lang::Translator;

pub(crate) enum Sink {
    /// Kept for the caller.
    Kept(String),
    /// Said to nobody (a caller without a terminal).
    Unheard,
    Stdout(Option<Translator>),
    Stderr(Option<Translator>),
}

/// One of the two streams; translated is whether what is written now is for
/// a person to read (Go's translator.on).
pub(crate) struct Stream(Mutex<Sink>);

impl Stream {
    pub fn new(s: Sink) -> Stream {
        Stream(Mutex::new(s))
    }

    pub fn write(&self, s: &str, translated: bool) {
        match &mut *self.0.lock().unwrap() {
            Sink::Kept(b) => b.push_str(s),
            Sink::Unheard => {}
            Sink::Stdout(t) => put(&mut std::io::stdout(), &through(t, s, translated)),
            Sink::Stderr(t) => put(&mut std::io::stderr(), &through(t, s, translated)),
        }
    }

    /// Writes out a line begun and not ended.
    pub fn flush(&self, translated: bool) {
        self.write("", translated);
        match &mut *self.0.lock().unwrap() {
            Sink::Stdout(Some(t)) => put(&mut std::io::stdout(), &t.flush(translated)),
            Sink::Stderr(Some(t)) => put(&mut std::io::stderr(), &t.flush(translated)),
            _ => {}
        }
    }

    /// What was kept for the caller.
    pub fn kept(&self) -> String {
        match &*self.0.lock().unwrap() {
            Sink::Kept(s) => s.clone(),
            _ => String::new(),
        }
    }
}

fn through(t: &mut Option<Translator>, s: &str, translated: bool) -> String {
    match t {
        None => s.into(),
        Some(t) if translated => t.write(s),
        // Not for a person: a line begun goes out as it is, then this.
        Some(t) => t.flush(false) + s,
    }
}

/// Writes to a standard stream; a reader that went ends the program, as the
/// signal would (`aide … | head`).
fn put(w: &mut dyn Write, s: &str) {
    if s.is_empty() {
        return;
    }
    if let Err(e) = w.write_all(s.as_bytes()).and_then(|()| w.flush())
        && e.kind() == std::io::ErrorKind::BrokenPipe
    {
        #[cfg(unix)]
        // SAFETY: the default action of SIGPIPE ends the process.
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
            libc::raise(libc::SIGPIPE);
        }
        std::process::exit(1);
    }
}
