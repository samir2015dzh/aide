//! Why a turn or a session start failed, told from what the
//! provider or its CLI said.

use std::sync::LazyLock;
use std::time::Duration;

use aide_proto::aide::session::v1::{Failure as PbFailure, FailureKind};
use regex::Regex;

use crate::Error;
use crate::proc::truncate;

/// `Failure`: why a turn or a session start failed.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub kind: FailureKind,
    pub message: String,
    pub http_status: i32,
    pub retry_after: Duration,
}

impl Default for Failure {
    fn default() -> Self {
        Failure {
            kind: FailureKind::FAILURE_KIND_UNSPECIFIED,
            message: String::new(),
            http_status: 0,
            retry_after: Duration::ZERO,
        }
    }
}

impl Failure {
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Failure {
        Failure { kind, message: message.into(), ..Default::default() }
    }

    /// `GetKind`: the kind (UNSPECIFIED for none).
    pub fn kind_of(f: Option<&Failure>) -> FailureKind {
        f.map_or(FailureKind::FAILURE_KIND_UNSPECIFIED, |f| f.kind)
    }

    /// `Proto`: f for the API, its message redacted and cut to 2 KiB.
    pub fn proto(&self) -> PbFailure {
        let k = if self.kind == FailureKind::FAILURE_KIND_UNSPECIFIED {
            FailureKind::FAILURE_KIND_UNKNOWN
        } else {
            self.kind
        };
        let (msg, _) = truncate(&redact(self.message.trim()), 2 << 10);
        let (retryable, hint) = kind_info(k);
        PbFailure {
            kind: k.into(),
            message: msg,
            retryable,
            hint: hint.to_string(),
            retry_after_seconds: self.retry_after.as_secs() as u32,
            http_status: self.http_status as u32,
            provider: provider_of(&self.message),
            ..Default::default()
        }
    }
}

/// `Fail`: an error of the given kind.
pub fn fail(kind: FailureKind, msg: impl Into<String>) -> Error {
    Error::from_failure(Failure::new(kind, msg))
}

/// `FailureOf`: err's own failure when it carries one, otherwise by its
/// text, with fallback for what is not recognized.
pub fn failure_of(err: &Error, fallback: FailureKind) -> Failure {
    if let Some(f) = err.failure() {
        return f.clone();
    }
    let text = err.to_string();
    let mut kind = classify(&text);
    if kind == FailureKind::FAILURE_KIND_UNKNOWN {
        kind = fallback;
    }
    Failure::new(kind, text)
}

/// Whether a kind may succeed on a retry, and the advice for it.
fn kind_info(k: FailureKind) -> (bool, &'static str) {
    use FailureKind::*;
    match k {
        FAILURE_KIND_AUTH => (
            false,
            "the agent is not logged in on this machine; ask the owner to sign it in: Claude Code from the Aide app (the machine's Claude Code row: Sign in, which opens the browser there), another agent by running its CLI once as the same user",
        ),
        FAILURE_KIND_QUOTA => {
            (false, "the agent's usage limit is reached; retry after it resets, or use another agent or model")
        }
        FAILURE_KIND_RATE_LIMIT => {
            (true, "the provider is rate limiting or over capacity; send the message again later")
        }
        FAILURE_KIND_PROVIDER_ERROR => (true, "the provider returned a server error; send the message again later"),
        FAILURE_KIND_NETWORK => (true, "the connection to the provider failed; send the message again"),
        FAILURE_KIND_CONTEXT_OVERFLOW => (
            false,
            "the conversation no longer fits the model's context; the next message continues in a fresh context (work in the worktree is kept)",
        ),
        FAILURE_KIND_MODEL_UNAVAILABLE => (
            false,
            "the model does not exist or this account cannot use it; start a session with another model, one `aide agent list` shows for the agent",
        ),
        FAILURE_KIND_INVALID_REQUEST => (false, "the provider rejected the request; change the message"),
        FAILURE_KIND_REFUSED => (false, "the model refused the task; rephrase it"),
        FAILURE_KIND_LIMIT_REACHED => {
            (false, "the turn hit the agent's step or token limit; send \"continue\" to go on")
        }
        FAILURE_KIND_RESUME_REJECTED => (
            false,
            "the provider session could not be resumed; the next message continues in a fresh context (work in the worktree is kept)",
        ),
        FAILURE_KIND_AGENT_CRASHED => {
            (true, "the agent process exited unexpectedly; send the message again to resume the session")
        }
        FAILURE_KIND_STALLED => (
            true,
            "the agent made no progress for too long and was stopped; send the message again to resume the session",
        ),
        FAILURE_KIND_TIMEOUT => {
            (false, "the turn or a request in it took too long and was stopped; send the message again to continue")
        }
        FAILURE_KIND_START_FAILED => (false, "the agent could not be started; run `aided doctor` on the machine"),
        FAILURE_KIND_INTERRUPTED => (false, "the turn was stopped on purpose; send a message to go on in this session"),
        FAILURE_KIND_BASE_REF_UNAVAILABLE => (
            false,
            "check the base ref name, and that the branch or tag is on the project's remote (the machine fetches it from there), then send another message in the same session to retry the original task",
        ),
        FAILURE_KIND_MISSING_CREDENTIALS => (
            false,
            "no API key is configured for the model provider; set one in the agent's model settings, then send the message again",
        ),
        FAILURE_KIND_SETTINGS_INVALID => (
            false,
            "one of the agent's own settings files on that machine is invalid (the message names it); fix the file, then send the message again",
        ),
        FAILURE_KIND_MEMORY_LIMIT => (
            false,
            "the agent and the programs it ran went over its memory limit on this machine, and the memory guard stopped it alone (the machine and other sessions kept running); send a message to go on (the worktree is kept), and if it happens again ask it to use less memory, e.g. fewer parallel jobs",
        ),
        _ => (false, ""),
    }
}

/// `Retryable`: retrying the same request later may succeed.
pub fn retryable(k: FailureKind) -> bool {
    kind_info(k).0
}

/// Model providers by the word a message names them with, each with how
/// the apps say it.
const PROVIDER_WORDS: &[(&str, &str)] = &[
    ("deepseek", "DeepSeek"),
    ("openai", "OpenAI"),
    ("anthropic", "Anthropic"),
    ("openrouter", "OpenRouter"),
    ("gemini", "Gemini"),
    ("moonshot", "Moonshot"),
    ("kimi", "Kimi"),
    ("dashscope", "DashScope"),
    ("qwen", "Qwen"),
    ("zhipu", "Zhipu"),
    ("bigmodel", "Zhipu"),
    ("minimax", "MiniMax"),
    ("mistral", "Mistral"),
    ("groq", "Groq"),
    ("xai", "xAI"),
    ("siliconflow", "SiliconFlow"),
    ("volcengine", "Volcengine"),
];

static PROVIDER_WORD: LazyLock<Regex> = LazyLock::new(|| {
    let words: Vec<&str> = PROVIDER_WORDS.iter().map(|(w, _)| *w).collect();
    Regex::new(&format!("(?i)(?:^|[^a-z])({})(?:[^a-z]|$)", words.join("|"))).unwrap()
});

/// `ProviderOf`: the model provider text names first, "" when it names
/// none this build knows (工单 #105).
pub fn provider_of(text: &str) -> String {
    let Some(m) = PROVIDER_WORD.captures(text) else { return String::new() };
    let w = m[1].to_lowercase();
    PROVIDER_WORDS.iter().find(|(k, _)| *k == w).map(|(_, v)| v.to_string()).unwrap_or_default()
}

// No API key or credentials set up at all, as opposed to ones the provider
// rejected (auth). Go's \b and \s are ASCII.
static NO_CREDENTIALS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?-u:\b)(?:no|missing|without an?)[\t\n\f\r ]+(?:[a-z]+[\t\n\f\r ]+)?(?:api[ _-]?key|credentials?)(?-u:\b)",
        r"|(?-u:\b)api[ _-]?key[\t\n\f\r ]+(?:is[\t\n\f\r ]+)?(?:not[\t\n\f\r ]+(?:set|configured|found|provided)|missing|required|empty)(?-u:\b)",
        r"|_api_key[\t\n\f\r ]+(?:is[\t\n\f\r ]+)?(?:not[\t\n\f\r ]+set|unset|missing|required|empty)(?-u:\b)",
        r"|(?-u:\b)credentials?[\t\n\f\r ]+(?:(?:are|is|were|was)[\t\n\f\r ]+)?(?:not[\t\n\f\r ]+(?:found|configured|set)|missing)(?-u:\b)",
    ))
    .unwrap()
});

/// What the bridge plugin says of a turn DSH quit under, lowercase
/// (apps/dsh-bridge native.ts CLOSED).
const DSH_STOPPED: &str = "dsh stopped before the turn ended";

const CONCURRENT_LIMIT: &str = "concurrent request limit";

/// `FromHTTPStatus`: a provider HTTP status; text refines the ambiguous
/// ones (403 can be a usage limit, 400 a context overflow).
pub fn from_http_status(status: i32, text: &str) -> FailureKind {
    use FailureKind::*;
    let lower = text.to_lowercase();
    match status {
        0 => FAILURE_KIND_UNSPECIFIED,
        _ if lower.contains(CONCURRENT_LIMIT) => FAILURE_KIND_RATE_LIMIT,
        401 | 403 => {
            if lower.contains("usage limit") {
                FAILURE_KIND_QUOTA
            } else {
                FAILURE_KIND_AUTH
            }
        }
        402 => FAILURE_KIND_QUOTA,
        404 => FAILURE_KIND_MODEL_UNAVAILABLE,
        408 => FAILURE_KIND_NETWORK,
        413 => FAILURE_KIND_CONTEXT_OVERFLOW,
        400 if is_context_overflow(&lower) => FAILURE_KIND_CONTEXT_OVERFLOW,
        429 | 529 => FAILURE_KIND_RATE_LIMIT,
        s if s >= 500 => FAILURE_KIND_PROVIDER_ERROR,
        s if s >= 400 => FAILURE_KIND_INVALID_REQUEST,
        _ => FAILURE_KIND_UNSPECIFIED,
    }
}

// HTTP status codes only when not part of a longer number.
static CODE_AUTH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[^0-9])(401|403)([^0-9]|$)").unwrap());
static CODE_FORBID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[^0-9])403([^0-9]|$)").unwrap());
static CODE_QUOTA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[^0-9])402([^0-9]|$)").unwrap());
static CODE_CAPACITY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[^0-9])(429|529)([^0-9]|$)").unwrap());
static CODE_5XX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[^0-9])5[0-9]{2}([^0-9]|$)").unwrap());
static CODE_400: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[^0-9])400([^0-9]|$)").unwrap());

fn is_context_overflow(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "context length",
            "context_length_exceeded",
            "maximum context",
            "prompt is too long",
            "prompt_too_long",
            "context window",
            "context_window",
            "contextwindowexceeded",
            "context size has been exceeded",
            "too many tokens",
        ],
    ) || (lower.contains("token") && lower.contains("limit") && !lower.contains("rate"))
}

/// Provider messages that positively identify a refused resume (a
/// missing transcript). Kept tight: a false positive throws away a
/// recoverable conversation.
const RESUME_REJECTED: &[&str] = &[
    "no conversation found",      // Claude Code: --resume with a missing transcript
    "no rollout found",           // Codex: thread/resume of an unknown thread
    "no saved session found",     // Qwen Code
    "session not found",          // ACP agents
    "thread not found",           //
    "conversation not found",     //
    "unknown session",            //
    "session does not exist",     //
    "invalid session id",         // Codex: malformed thread id
    "invalid session identifier", // Qoder
    "session is not resumable",   // DeepSeek Harness: no saved session
];

/// `IsResumeRejected`: text says a resumed session is gone.
pub fn is_resume_rejected(text: &str) -> bool {
    contains_any(&text.to_lowercase(), RESUME_REJECTED)
}

/// `Classify`: a provider or CLI error text's failure kind. Rules go from
/// specific to generic: context overflow before quota (so "token limit"
/// is not a quota), auth before quota, provider errors before network.
pub fn classify(text: &str) -> FailureKind {
    use FailureKind::*;
    let lower = text.trim().to_lowercase();
    let l = lower.as_str();
    if l.is_empty() {
        return FAILURE_KIND_UNKNOWN;
    }
    // Before anything the agent's stderr after it may hold (工单 #249).
    if l.contains(aide_sys::memguard::STOPPED) {
        return FAILURE_KIND_MEMORY_LIMIT;
    }
    // The bridge plugin's word for a turn DSH quit under (工单 #323).
    if l.contains(DSH_STOPPED) {
        return FAILURE_KIND_AGENT_CRASHED;
    }
    // Before any code in it (a path may hold "503"): claude-agent-acp ≥ 0.113 (工单 #182).
    if contains_any(
        l,
        &["skipped the invalid settings file", "skipped an invalid settings file", "skipped invalid settings files"],
    ) {
        return FAILURE_KIND_SETTINGS_INVALID;
    }
    if l.contains(CONCURRENT_LIMIT) {
        return FAILURE_KIND_RATE_LIMIT;
    }
    if CODE_FORBID.is_match(l) && l.contains("usage limit") {
        return FAILURE_KIND_QUOTA;
    }
    if is_resume_rejected(l) {
        return FAILURE_KIND_RESUME_REJECTED;
    }
    if is_context_overflow(l) {
        return FAILURE_KIND_CONTEXT_OVERFLOW;
    }
    if NO_CREDENTIALS.is_match(l) {
        return FAILURE_KIND_MISSING_CREDENTIALS;
    }
    if CODE_AUTH.is_match(l)
        || contains_any(
            l,
            &[
                "unauthorized",
                "authentication required",
                "authentication_error",
                "login required",
                "not logged in",
                "please log in",
                "please login",
                "please run /login",
                "invalid api key",
                "invalid x-api-key",
                "invalid_api_key",
                "api key not valid",
                "refresh token",
                "token expired",
                "access token",
                "auth_required",
                "does not have access",
            ],
        )
    {
        return FAILURE_KIND_AUTH;
    }
    if CODE_QUOTA.is_match(l)
        || contains_any(
            l,
            &[
                "usage limit",
                "usagelimitexceeded",
                "insufficient_quota",
                "insufficient balance",
                "insufficient_balance",
                "credit balance",
                "out of credits",
                "quota",
                "billing",
                "you've hit your limit",
                "you’ve hit your limit",
            ],
        )
    {
        return FAILURE_KIND_QUOTA;
    }
    if CODE_CAPACITY.is_match(l)
        || contains_any(
            l,
            &[
                "rate limit",
                "rate_limit",
                "ratelimitexceeded",
                "too many requests",
                "overloaded",
                "serveroverloaded",
                "no capacity",
                "at capacity",
                "capacity exceeded",
                "resource_exhausted",
                "resource exhausted",
                "experiencing high traffic",
            ],
        )
    {
        return FAILURE_KIND_RATE_LIMIT;
    }
    if CODE_5XX.is_match(l)
        || contains_any(
            l,
            &[
                "internal server error",
                "internalservererror",
                "server had an error",
                "service unavailable",
                "bad gateway",
                "gateway timeout",
            ],
        )
    {
        return FAILURE_KIND_PROVIDER_ERROR;
    }
    if l == "eof"
        || l.ends_with(": eof")
        || contains_any(
            l,
            &[
                "stream disconnected",
                "connection closed",
                "connection reset",
                "connection refused",
                "connection error",
                "connecting to the server",
                "mid-response",
                "error sending request",
                "unable to connect",
                "dial tcp",
                "no such host",
                "dns",
                "i/o timeout",
                "network error",
                "network issue",
                "network is unreachable",
                "econnreset",
                "econnrefused",
                "etimedout",
                "socket hang up",
                "fetch failed",
                "request timed out",
                "tls handshake",
                "unexpected eof",
                "broken pipe",
            ],
        )
    {
        return FAILURE_KIND_NETWORK;
    }
    if l.contains("model")
        && contains_any(
            l,
            &[
                "not found",
                "not exist",
                "unknown",
                "unrecognized",
                "not available",
                "not supported",
                "issue with the selected model",
                "may not exist",
                "no access",
            ],
        )
    {
        return FAILURE_KIND_MODEL_UNAVAILABLE;
    }
    if CODE_400.is_match(l) || contains_any(l, &["invalid_request_error", "bad request", "badrequest"]) {
        return FAILURE_KIND_INVALID_REQUEST;
    }
    if contains_any(l, &["executable file not found", "exec format error"]) {
        return FAILURE_KIND_START_FAILED;
    }
    if contains_any(l, &["timed out", "timeout", "deadline exceeded"]) {
        return FAILURE_KIND_TIMEOUT;
    }
    FAILURE_KIND_UNKNOWN
}

fn contains_any(s: &str, subs: &[&str]) -> bool {
    subs.iter().any(|x| s.contains(x))
}

// Go's regexp: \b ASCII word boundary, \s [\t\n\f\r ], [a-z] with (?i)
// ASCII letters (and K, ſ: Go folds those too; kept ASCII here).
static REDACTIONS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    vec![
        // A credential after the scheme has a digit ("basic authentication" is prose).
        (
            Regex::new(r"(?i-u)\b(bearer|basic)[\t\n\f\r ]+[a-z._~+/=-]*[0-9][a-z0-9._~+/=-]{7,}").unwrap(),
            "$1 [redacted]",
        ),
        (
            Regex::new(
                r#"(?i-u)\b((?:api[_-]?key|access[_-]?token|auth[_-]?token|token|secret|password|passwd|authorization)["']?[\t\n\f\r ]*[:=][\t\n\f\r ]*["']?)(?u:[^\t\n\f\r "',;&]){4,}"#,
            )
            .unwrap(),
            "${1}[redacted]",
        ),
        (
            Regex::new(r"(?-u)\b(sk|pk|rk|sess|ghp|gho|ghs|github_pat|xox[abpr]|glpat|AKIA)[-_][A-Za-z0-9_-]{8,}")
                .unwrap(),
            "[redacted]",
        ),
        (Regex::new(r"(?i)(https?://)[^/\t\n\f\r :@]+:[^/\t\n\f\r @]+@").unwrap(), "${1}[redacted]@"),
    ]
});

static OPAQUE_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9+/_=]{32,}").unwrap());

/// `Redact`: text that leaves the machine, without credentials and long
/// opaque tokens.
pub fn redact(s: &str) -> String {
    let mut s = s.to_string();
    for (re, repl) in REDACTIONS.iter() {
        s = re.replace_all(&s, *repl).into_owned();
    }
    // Long runs mixing upper, lower and digits look like keys, not words
    // or paths.
    OPAQUE_RUN
        .replace_all(&s, |c: &regex::Captures| {
            let run = &c[0];
            let up = run.bytes().any(|b| b.is_ascii_uppercase());
            let low = run.bytes().any(|b| b.is_ascii_lowercase());
            let dig = run.bytes().any(|b| b.is_ascii_digit());
            if up && low && dig { "[redacted]".to_string() } else { run.to_string() }
        })
        .into_owned()
}

#[cfg(test)]
mod tests;
