use std::fmt;

/// Why a call to the relay or a machine did not go through, worded as Go's
/// errors are (the CLI's documents carry the message).
#[derive(Clone, Debug)]
pub enum Error {
    /// The relay refused the connection (`transport.ErrAdmission`):
    /// "relay refused admission: <why>".
    Admission(String),
    /// The relay did not take a stream, or ended the connection, saying why
    /// (a `reason` error, code unavailable): its reason key and message.
    Refused { reason: String, message: String },
    /// The client, or its relay connection, is closed (`net.ErrClosed`).
    Closed,
    /// A wait ran out (`context.DeadlineExceeded`).
    Timeout,
    /// Anything else, as Go words it.
    Other(String),
}

impl Error {
    pub fn other(s: impl Into<String>) -> Error {
        Error::Other(s.into())
    }

    /// The same error with Go's `fmt.Errorf("prefix: %w", err)` context.
    pub fn context(self, prefix: &str) -> Error {
        match self {
            Error::Other(s) => Error::Other(format!("{prefix}: {s}")),
            Error::Timeout => Error::Other(format!("{prefix}: context deadline exceeded")),
            Error::Closed => Error::Other(format!("{prefix}: use of closed network connection")),
            // The admission and the relay's refusals are kept as they are
            // (errors.Is and reason.Of see through the wrapping in Go).
            e => e,
        }
    }

    pub fn is_admission(&self) -> bool {
        matches!(self, Error::Admission(_))
    }

    /// `reason.Of`: the reason key of a refusal, "" for any other error.
    pub fn reason(&self) -> &str {
        match self {
            Error::Refused { reason, .. } => reason,
            _ => "",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Admission(why) => write!(f, "relay refused admission: {why}"),
            Error::Refused { message, .. } => f.write_str(message),
            Error::Closed => f.write_str("use of closed network connection"),
            Error::Timeout => f.write_str("context deadline exceeded"),
            Error::Other(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        // A refusal read in place of a tunnel's first bytes travels as an io
        // error (tlscert's handshake reads it).
        if let Some(r) = e.get_ref().and_then(|r| r.downcast_ref::<Error>()) {
            return r.clone();
        }
        match e.kind() {
            std::io::ErrorKind::TimedOut => Error::Timeout,
            _ => Error::Other(e.to_string()),
        }
    }
}
