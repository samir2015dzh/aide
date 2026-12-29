//! banner_test.go's TestStreamedFailure and TestBackendFailure
//! (TestStreamedFailureBanner runs the fake agent: tests/acp.rs).

use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::FailureKind;

use super::*;
use crate::acp::set_time_now;

#[test]
fn streamed_failure_kinds() {
    for (text, kind, after) in [
        (ANTIGRAVITY_NETWORK_NOTICE, FailureKind::FAILURE_KIND_NETWORK, 0),
        (
            "⚠\u{fe0f} There was a network issue connecting to the server, please try again.",
            FailureKind::FAILURE_KIND_NETWORK,
            0,
        ),
        (ANTIGRAVITY_TRAFFIC_NOTICE, FailureKind::FAILURE_KIND_RATE_LIMIT, 60),
        (ANTIGRAVITY_IMAGE_QUOTA_NOTICE, FailureKind::FAILURE_KIND_QUOTA, 0),
        (&format!("{ANTIGRAVITY_QUOTA_NOTICE} Resets in 2h30m.") as &str, FailureKind::FAILURE_KIND_QUOTA, 150 * 60),
        ("⚠ Weekly quota exceeded. Try tomorrow.", FailureKind::FAILURE_KIND_QUOTA, 0),
    ] {
        let f = streamed_failure(&format!(" {text}\n"));
        assert!(
            f.as_ref().is_some_and(|f| f.kind == kind && f.retry_after == Duration::from_secs(after)),
            "{text:?}: {f:?}"
        );
    }
    // Antigravity 1.5's own words for a used-up quota (工单 #185).
    set_time_now(Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_790_842_920))); // 2026-10-01 08:22 UTC
    for (text, after) in [
        (
            "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 4 days, 23 hours.",
            (4 * 24 + 23) * 3600,
        ),
        (
            "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 1 minute, 5 seconds.",
            65,
        ),
        (
            "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset on Oct 2, 2026 08:22 UTC.",
            24 * 3600,
        ),
        ("Usage Limit Reached\n\nYou have reached your current quota for this period.", 0),
    ] {
        let f = streamed_failure(text);
        assert!(
            f.as_ref().is_some_and(|f| f.kind == FailureKind::FAILURE_KIND_QUOTA
                && f.retry_after == Duration::from_secs(after)
                && f.message == text),
            "{text:?}: {f:?}"
        );
        for i in 1..=text.len() {
            assert!(maybe_banner(&text[..i]), "{text:?} not held at {i}");
        }
    }
    set_time_now(None);
    for text in [
        "Usage Limit Reached\n\nYou have reached your current quota for this period. Here is more.\nAnd more.",
        "Usage is fine.",
        "Usage Limit Reached is a heading I wrote",
        "⚠ careful: this deletes files",
        "⚠ There was a network issue connecting to the server, please try again.\nand more",
        "All done.",
    ] {
        assert_eq!(streamed_failure(text), None, "{text:?}");
    }
}

#[test]
fn backend_failure_says_how_far_it_got() {
    let f = backend_failure("Requested entity was not found.\n", "", 5, "gh pr view 94").unwrap();
    assert_eq!(f.kind, FailureKind::FAILURE_KIND_PROVIDER_ERROR);
    assert_eq!(
        f.message,
        r#"Antigravity's backend failed mid-turn (after 5 tool call(s), the last: gh pr view 94) and gave its error as the reply: "Requested entity was not found.""#
    );
    assert!(
        backend_failure("Internal error encountered.", "", 0, "").unwrap().message.contains("before any tool call")
    );
    assert_eq!(backend_failure("  ", "", 0, "").unwrap().kind, FailureKind::FAILURE_KIND_PROVIDER_ERROR);
    for (text, said, calls) in [
        ("", "done earlier in the turn", 0),
        ("", "", 2),
        ("The requested entity was not found in the docs, so I made one.", "", 1),
        ("Done.", "", 0),
    ] {
        assert_eq!(backend_failure(text, said, calls, ""), None, "{text:?} {said:?} {calls}");
    }
}
