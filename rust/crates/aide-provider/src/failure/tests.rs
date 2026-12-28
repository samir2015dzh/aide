use super::*;
use FailureKind::*;

/// What DSH said, through ACP, of a model with no key (工单 #105).
const DSH_NO_KEY: &str = concat!(
    r#"Internal error: turn failed: llm-deepseek: no API key for provider route "deepseek-official"; store DEEPSEEK_API_KEY "#,
    "through the credentials service (the web Models page writes it), or export DEEPSEEK_API_KEY in the launching environment (code -32603)"
);

#[test]
fn classify_as_go() {
    for (text, want) in [
        ("No conversation found with session ID: 00000000-0000-4000-8000-000000000000", FAILURE_KIND_RESUME_REJECTED),
        ("no rollout found for thread id 019a0000-0000-7000-8000-000000000000", FAILURE_KIND_RESUME_REJECTED),
        (
            "Invalid params: session is not resumable: 019a0000-0000-7000-8000-000000000000 (code -32602)",
            FAILURE_KIND_RESUME_REJECTED,
        ),
        (
            "There's an issue with the selected model (claude-no-such-model). It may not exist or you may not have access to it.",
            FAILURE_KIND_MODEL_UNAVAILABLE,
        ),
        ("There was a network issue connecting to the server, please try again.", FAILURE_KIND_NETWORK),
        ("Our servers are experiencing high traffic right now, please try again in a minute.", FAILURE_KIND_RATE_LIMIT),
        (r#"request failed: Post "https://api.example.com/v1/messages": EOF"#, FAILURE_KIND_NETWORK),
        ("write |1: broken pipe", FAILURE_KIND_NETWORK),
        (
            "Internal error: Claude Code skipped the invalid settings file /home/u/503/.claude/settings.json (Invalid or malformed JSON), so its permission rules, sandbox settings and hooks would not apply. Fix the file and start the session again. (code -32603)",
            FAILURE_KIND_SETTINGS_INVALID,
        ),
        (r#"API Error: 429 {"type":"error","error":{"type":"rate_limit_error"}}"#, FAILURE_KIND_RATE_LIMIT),
        ("API Error: 529 Overloaded", FAILURE_KIND_RATE_LIMIT),
        ("Selected model is at capacity. Please try a different model.", FAILURE_KIND_RATE_LIMIT),
        ("403 concurrent request limit exceeded; access token", FAILURE_KIND_RATE_LIMIT),
        ("API Error: 403 You've reached your monthly usage limit", FAILURE_KIND_QUOTA),
        ("You've hit your limit · resets 5pm", FAILURE_KIND_QUOTA),
        ("Credit balance is too low", FAILURE_KIND_QUOTA),
        ("API Error: 401 Invalid authentication credentials", FAILURE_KIND_AUTH),
        ("Invalid API key · Please run /login", FAILURE_KIND_AUTH),
        ("Not logged in · Please run /login", FAILURE_KIND_AUTH),
        ("prompt is too long: 213456 tokens > 200000 maximum", FAILURE_KIND_CONTEXT_OVERFLOW),
        ("model_context_window_exceeded", FAILURE_KIND_CONTEXT_OVERFLOW),
        ("API Error: 500 Internal server error", FAILURE_KIND_PROVIDER_ERROR),
        ("502 Bad Gateway", FAILURE_KIND_PROVIDER_ERROR),
        ("API Error: Connection closed mid-response. Please retry.", FAILURE_KIND_NETWORK),
        ("stream disconnected before completion: error sending request", FAILURE_KIND_NETWORK),
        ("dial tcp: lookup api.anthropic.com: no such host", FAILURE_KIND_NETWORK),
        ("Request timed out.", FAILURE_KIND_NETWORK),
        ("API Error: 400 invalid_request_error: messages.3: empty content", FAILURE_KIND_INVALID_REQUEST),
        (r#"exec: "claude": executable file not found in $PATH"#, FAILURE_KIND_START_FAILED),
        (DSH_NO_KEY, FAILURE_KIND_MISSING_CREDENTIALS),
        ("OPENAI_API_KEY is not set", FAILURE_KIND_MISSING_CREDENTIALS),
        ("Missing API key: set ANTHROPIC_API_KEY", FAILURE_KIND_MISSING_CREDENTIALS),
        ("api key is required for this provider", FAILURE_KIND_MISSING_CREDENTIALS),
        ("Could not load credentials: credentials not found", FAILURE_KIND_MISSING_CREDENTIALS),
        ("API Error: 429 Too Many Requests", FAILURE_KIND_RATE_LIMIT),
        ("connect ECONNREFUSED 127.0.0.1:443", FAILURE_KIND_NETWORK),
        ("the model call timed out after 120s", FAILURE_KIND_TIMEOUT),
        ("context deadline exceeded", FAILURE_KIND_TIMEOUT),
        ("processed 402913 tokens in 15290ms", FAILURE_KIND_UNKNOWN),
        ("exit status 4030", FAILURE_KIND_UNKNOWN),
        ("rate of 4291 lines", FAILURE_KIND_UNKNOWN),
        ("", FAILURE_KIND_UNKNOWN),
        ("something odd happened", FAILURE_KIND_UNKNOWN),
        ("Internal error: turn failed: tool registry corrupted (code -32603)", FAILURE_KIND_UNKNOWN),
    ] {
        assert_eq!(classify(text), want, "classify({text:?})");
    }
}

/// The provider a failure names goes with it, only a known one, never
/// guessed (工单 #105).
#[test]
fn failure_provider() {
    for (text, want) in [
        (DSH_NO_KEY, "DeepSeek"),
        ("OPENAI_API_KEY is not set", "OpenAI"),
        ("dial tcp: lookup api.anthropic.com: no such host", "Anthropic"),
        ("429 from openrouter", "OpenRouter"),
        ("no API key for provider route \"acme-llm\"", ""),
        ("something odd happened", ""),
        ("deepseeker went away", ""),
    ] {
        assert_eq!(provider_of(text), want, "provider_of({text:?})");
    }
    let f = Failure::new(classify(DSH_NO_KEY), DSH_NO_KEY).proto();
    assert!(
        f.kind == FAILURE_KIND_MISSING_CREDENTIALS
            && f.provider == "DeepSeek"
            && !f.hint.is_empty()
            && f.message == DSH_NO_KEY,
        "proto: {f:?}"
    );
}

#[test]
fn from_http_status_as_go() {
    for (status, text, want) in [
        (404, "There's an issue with the selected model", FAILURE_KIND_MODEL_UNAVAILABLE),
        (401, "", FAILURE_KIND_AUTH),
        (403, "monthly usage limit", FAILURE_KIND_QUOTA),
        (403, "concurrent request limit", FAILURE_KIND_RATE_LIMIT),
        (400, "prompt is too long", FAILURE_KIND_CONTEXT_OVERFLOW),
        (400, "messages: empty", FAILURE_KIND_INVALID_REQUEST),
        (429, "", FAILURE_KIND_RATE_LIMIT),
        (503, "", FAILURE_KIND_PROVIDER_ERROR),
        (0, "", FAILURE_KIND_UNSPECIFIED),
    ] {
        assert_eq!(from_http_status(status, text), want, "from_http_status({status}, {text:?})");
    }
}

#[test]
fn failure_proto() {
    let f = Failure {
        kind: FAILURE_KIND_RATE_LIMIT,
        message: "429 with key sk-ant-api03-abcdefghijklmnop".into(),
        http_status: 429,
        ..Default::default()
    }
    .proto();
    assert!(
        f.retryable && !f.hint.is_empty() && f.http_status == 429 && !f.message.contains("abcdefghijklmnop"),
        "{f:?}"
    );
    let f = Failure { message: "x".repeat(5000), ..Default::default() }.proto();
    assert!(f.kind == FAILURE_KIND_UNKNOWN && f.message.len() <= 2 << 10, "{:?} {}", f.kind, f.message.len());
    assert_eq!(Failure::kind_of(None), FAILURE_KIND_UNSPECIFIED);
}

#[test]
fn failure_of_as_go() {
    let err = fail(FAILURE_KIND_RESUME_REJECTED, "no rollout found").wrap("codex thread/resume");
    assert_eq!(err.to_string(), "codex thread/resume: no rollout found");
    assert_eq!(failure_of(&err, FAILURE_KIND_START_FAILED).kind, FAILURE_KIND_RESUME_REJECTED);
    assert_eq!(failure_of(&Error::new("weird"), FAILURE_KIND_START_FAILED).kind, FAILURE_KIND_START_FAILED);
    assert_eq!(failure_of(&Error::new("API Error: 401"), FAILURE_KIND_START_FAILED).kind, FAILURE_KIND_AUTH);
}

#[test]
fn redact_as_go() {
    for (input, gone, kept) in [
        ("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig", "eyJhbGciOiJIUzI1NiJ9", "Authorization"),
        ("ANTHROPIC_API_KEY=sk-ant-api03-ZZZZZZZZZZZZ", "ZZZZZZZZZZZZ", "ANTHROPIC_API_KEY"),
        (r#"{"api_key": "abcd1234efgh"}"#, "abcd1234efgh", "api_key"),
        ("token: ghp_aBcDeFgHiJkLmNoPqRsT1234", "aBcDeFgHiJkLmNoPqRsT", "token"),
        ("fetch https://user:hunter2@example.com/x", "hunter2", "example.com"),
        (
            "opaque Qm9vbXNoYWthbGFrYTEyMzQ1Njc4OTBBQkNERUZHSElK end",
            "Qm9vbXNoYWthbGFrYTEyMzQ1Njc4OTBBQkNERUZHSElK",
            "end",
        ),
        // Ordinary paths and words survive (real Codex 401 text).
        ("Missing bearer or basic authentication in header", "", "basic authentication in header"),
        (
            "/private/tmp/claude-501/-Users-alice-code-aide--worktrees-x/a.txt",
            "",
            "-Users-alice-code-aide--worktrees-x/a.txt",
        ),
        ("session 019a0000-0000-7000-8000-000000000000 not found", "", "019a0000-0000-7000-8000-000000000000"),
    ] {
        let out = redact(input);
        assert!((gone.is_empty() || !out.contains(gone)) && out.contains(kept), "redact({input:?}) = {out:?}");
    }
}
