//! A command's failure as the output contract shows it (docs/cli-output.md
//! §2): its exit code, kind, message, hint and whether to retry, worked out
//! as Go's exitCode, errorKind and errorView do.

use std::fmt;
use std::time::SystemTime;

use connectrpc::{ConnectError, ErrorCode};

use crate::json::Json;
use crate::obj;

pub const EXIT_OK: i32 = 0;
pub const EXIT_GENERIC: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_DENIED: i32 = 3;
pub const EXIT_UNAVAILABLE: i32 = 4;
pub const EXIT_FAILED: i32 = 5;
pub const EXIT_TIMEOUT: i32 = 6;
pub const EXIT_RETRYABLE: i32 = 7;
pub const EXIT_NEEDS_INPUT: i32 = 8;

/// What an error is, where Go tells by errors.Is or connect.CodeOf.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Class {
    Plain,
    NotLoggedIn,
    Revoked,
    /// transport.ErrAdmission.
    Admission,
    /// context.DeadlineExceeded.
    Deadline,
    Connect(ErrorCode),
}

/// Go's exitError, or an error that is none: code and kind are then
/// worked out from its class.
#[derive(Clone, Debug)]
pub(crate) struct Failure {
    /// err.Error() of the error inside (an exitError's err).
    pub msg: String,
    pub class: Class,
    /// The error inside is a *connect.Error: its Message().
    pub connect_message: Option<String>,
    /// Set for an exitError.
    pub exit: Option<Box<Exit>>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Exit {
    pub code: i32,
    pub kind: String,
    pub hint: String,
    pub retryable: bool,
    pub reported: bool,
    /// An unreachable machine's: its name, why, and when it was last heard
    /// from.
    pub machine: String,
    pub why: String,
    pub heard: Option<SystemTime>,
}

impl fmt::Display for Failure {
    /// err.Error(): an exitError's with its hint in brackets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.exit {
            Some(e) if !e.hint.is_empty() => write!(f, "{} ({})", self.msg, e.hint),
            _ => f.write_str(&self.msg),
        }
    }
}

impl Failure {
    pub fn plain(msg: impl Into<String>) -> Failure {
        Failure { msg: msg.into(), class: Class::Plain, connect_message: None, exit: None }
    }

    /// &exitError{code, kind, err: errors.New(msg)}.
    pub fn exit(code: i32, kind: &str, msg: impl Into<String>) -> Failure {
        Failure {
            msg: msg.into(),
            class: Class::Plain,
            connect_message: None,
            exit: Some(Box::new(Exit { code, kind: kind.into(), ..Default::default() })),
        }
    }

    /// fail(code, …): an exitError of no kind.
    pub fn fail(code: i32, msg: impl Into<String>) -> Failure {
        Failure::exit(code, "", msg)
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Failure {
        if let Some(e) = &mut self.exit {
            e.hint = hint.into();
        }
        self
    }

    pub fn retryable(mut self) -> Failure {
        if let Some(e) = &mut self.exit {
            e.retryable = true;
        }
        self
    }

    /// This error inside an exitError (&exitError{code, kind, err: f}).
    pub fn wrap(self, code: i32, kind: &str) -> Failure {
        let msg = self.to_string();
        Failure {
            msg,
            class: self.class,
            connect_message: if self.exit.is_none() { self.connect_message } else { None },
            exit: Some(Box::new(Exit { code, kind: kind.into(), ..Default::default() })),
        }
    }

    /// fmt.Errorf("prefix%w"): the same error, said after prefix.
    pub fn prefixed(mut self, prefix: &str) -> Failure {
        let inner = self.to_string();
        self.msg = format!("{prefix}{inner}");
        self.connect_message = None;
        if let Some(e) = &mut self.exit {
            // Go wraps an exitError in a plain one: errors.As still finds it,
            // and its code and kind with it, but its hint is in the message.
            e.hint.clear();
        }
        self
    }

    pub fn exit_code(&self) -> i32 {
        if let Some(e) = &self.exit {
            return e.code;
        }
        match &self.class {
            Class::NotLoggedIn | Class::Revoked | Class::Admission => EXIT_DENIED,
            Class::Deadline => EXIT_TIMEOUT,
            Class::Connect(c) => match c {
                ErrorCode::PermissionDenied | ErrorCode::Unauthenticated => EXIT_DENIED,
                ErrorCode::Unavailable => EXIT_UNAVAILABLE,
                ErrorCode::InvalidArgument | ErrorCode::NotFound | ErrorCode::FailedPrecondition => EXIT_USAGE,
                ErrorCode::DeadlineExceeded => EXIT_TIMEOUT,
                ErrorCode::ResourceExhausted => EXIT_RETRYABLE,
                _ => EXIT_GENERIC,
            },
            Class::Plain => EXIT_GENERIC,
        }
    }

    pub fn kind(&self) -> String {
        if let Some(e) = &self.exit
            && !e.kind.is_empty()
        {
            return e.kind.clone();
        }
        match &self.class {
            Class::NotLoggedIn => return "not_paired".into(),
            Class::Revoked | Class::Admission => return "revoked".into(),
            Class::Deadline => return "wait_timeout".into(),
            Class::Connect(c) => {
                let k = match c {
                    ErrorCode::PermissionDenied | ErrorCode::Unauthenticated => Some("denied"),
                    ErrorCode::Unavailable => Some("unreachable"),
                    ErrorCode::InvalidArgument => Some("usage"),
                    ErrorCode::NotFound => Some("not_found"),
                    ErrorCode::FailedPrecondition => Some("invalid_state"),
                    ErrorCode::ResourceExhausted => Some("busy"),
                    ErrorCode::DeadlineExceeded => Some("wait_timeout"),
                    _ => None,
                };
                if let Some(k) = k {
                    return k.into();
                }
            }
            Class::Plain => {}
        }
        match self.exit_code() {
            EXIT_USAGE => "usage",
            EXIT_DENIED => "denied",
            EXIT_UNAVAILABLE => "unreachable",
            EXIT_TIMEOUT => "wait_timeout",
            EXIT_NEEDS_INPUT => "needs_input",
            _ => "internal",
        }
        .into()
    }

    /// The document's error object.
    pub fn view(&self) -> Json {
        let kind = self.kind();
        let mut retryable = self.exit_code() == EXIT_RETRYABLE || kind == "unreachable";
        let mut hint = String::new();
        if let Some(e) = &self.exit {
            hint = e.hint.clone();
            retryable = retryable || e.retryable;
        }
        let message = self.connect_message.clone().unwrap_or_else(|| self.msg.clone());
        obj! {"kind" => kind, "message" => message, "hint" => hint, "retryable" => retryable}
    }

    pub fn reported(mut self) -> Failure {
        if self.exit.is_none() {
            self.exit = Some(Box::new(Exit { code: self.exit_code(), kind: self.kind(), ..Default::default() }));
        }
        self.exit.as_mut().unwrap().reported = true;
        self
    }

    pub fn is_reported(&self) -> bool {
        self.exit.as_ref().is_some_and(|e| e.reported)
    }

    pub fn is_class(&self, c: &Class) -> bool {
        &self.class == c
    }
}

impl From<ConnectError> for Failure {
    fn from(e: ConnectError) -> Failure {
        Failure {
            msg: e.to_string(),
            class: Class::Connect(e.code),
            connect_message: Some(e.message.clone().unwrap_or_default()),
            exit: None,
        }
    }
}

impl From<aide_peer::Error> for Failure {
    fn from(e: aide_peer::Error) -> Failure {
        let class = match &e {
            aide_peer::Error::Admission(_) => Class::Admission,
            aide_peer::Error::Timeout => Class::Deadline,
            aide_peer::Error::Refused { .. } => Class::Connect(ErrorCode::Unavailable),
            _ => Class::Plain,
        };
        let connect_message = match &e {
            aide_peer::Error::Refused { message, .. } => Some(message.clone()),
            _ => None,
        };
        Failure { msg: e.to_string(), class, connect_message, exit: None }
    }
}

impl From<aide_identity::Error> for Failure {
    fn from(e: aide_identity::Error) -> Failure {
        Failure::plain(e.to_string())
    }
}

pub(crate) type Result<T, E = Failure> = std::result::Result<T, E>;

/// errNotLoggedIn.
pub(crate) fn not_logged_in() -> Failure {
    let mut f = Failure::exit(EXIT_DENIED, "not_paired", "not logged in yet").hint(
        "run `aide auth login`: with the Aide app logged in on this computer there is nothing to type; elsewhere `aide auth login <your server> --account <account>` logs in with the owner's account and password",
    );
    f.class = Class::NotLoggedIn;
    f
}

/// context.DeadlineExceeded.
pub(crate) fn deadline_exceeded() -> Failure {
    Failure { msg: "context deadline exceeded".into(), class: Class::Deadline, connect_message: None, exit: None }
}

/// context.Canceled, as a call that was under way says it.
pub(crate) fn canceled() -> Failure {
    Failure { msg: "context canceled".into(), class: Class::Plain, connect_message: None, exit: None }
}

/// errRevoked.
pub(crate) fn revoked() -> Failure {
    Failure {
        msg: "this client's access has been revoked by the owner".into(),
        class: Class::Revoked,
        connect_message: None,
        exit: None,
    }
}
