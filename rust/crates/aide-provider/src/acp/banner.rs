//! `banner.go`: streamed failure banners (工单 #182): some ACP agents
//! (Antigravity's server) say a failure as one ⚠ line of reply and then
//! end the turn as if it went well. Such a line is held back while it
//! streams and, if the turn ends on it, the turn fails with its kind
//! instead of keeping it as the agent's reply.

use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::FailureKind;
use regex::Regex;

use super::{go_duration, go_quote, time_now};
use crate::Failure;

const ANTIGRAVITY_QUOTA_NOTICE: &str =
    "⚠ Individual quota reached. Please upgrade your subscription to increase your limits.";
const ANTIGRAVITY_NETWORK_NOTICE: &str = "⚠ There was a network issue connecting to the server, please try again.";
const ANTIGRAVITY_TRAFFIC_NOTICE: &str =
    "⚠ Our servers are experiencing high traffic right now, please try again in a minute.";
const ANTIGRAVITY_IMAGE_QUOTA_NOTICE: &str = "⚠ Your image generation quota has been exceeded. Please try again later.";

/// `maxBanner`: the longest line held back as a possible banner.
const MAX_BANNER: usize = 256;

/// `usageLimitReached`: how Antigravity's server (1.5 and later) says a
/// consumer account's quota ran out (工单 #185): two paragraphs, ended by
/// when it refills ("Your limit will reset in 4 days, 23 hours." or "…
/// reset on Oct 2, 2026 08:22 UTC.") or by nothing.
const USAGE_LIMIT_REACHED: &str = "Usage Limit Reached\n\nYou have reached your current quota for this period.";

/// `usageLimit`: the rest of that message: None when text is not it.
fn usage_limit(text: &str) -> Option<Duration> {
    let rest = text.strip_prefix(USAGE_LIMIT_REACHED)?;
    if rest.contains(['\r', '\n']) || rest.len() > MAX_BANNER {
        return None;
    }
    let rest = rest.trim();
    if rest.is_empty() {
        return Some(Duration::ZERO);
    }
    if let Some(in_) = rest.strip_prefix("Your limit will reset in ") {
        return Some(spelled_duration(in_.strip_suffix('.').unwrap_or(in_)));
    }
    if let Some(on) = rest.strip_prefix("Your limit will reset on ") {
        let at = parse_reset_time(on.strip_suffix('.').unwrap_or(on));
        return Some(at.and_then(|t| t.duration_since(time_now()).ok()).unwrap_or_default());
    }
    None
}

/// Go's `time.Parse("Jan 2, 2006 15:04 MST", s)`: a zone abbreviation it
/// does not know is taken as UTC, as Go does.
fn parse_reset_time(s: &str) -> Option<SystemTime> {
    let (month, rest) = s.split_once(' ')?;
    let m = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
        .iter()
        .position(|x| *x == month)? as u32
        + 1;
    let (day, rest) = rest.split_once(", ")?;
    let mut parts = rest.split(' ');
    let (year, hm, zone) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || zone.is_empty() || year.len() != 4 || day.len() > 2 {
        return None;
    }
    let (h, mi) = hm.split_once(':')?;
    if h.len() != 2 || mi.len() != 2 {
        return None;
    }
    let (y, d, h, mi): (i64, u32, i64, i64) =
        (year.parse().ok()?, day.parse().ok()?, h.parse().ok()?, mi.parse().ok()?);
    if !(1..=31).contains(&d) || h > 23 || mi > 59 {
        return None;
    }
    let secs = super::days_from_civil(y, m, d) * 86_400 + h * 3600 + mi * 60;
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(u64::try_from(secs).ok()?))
}

/// `spelledDuration`: a duration in words ("4 days, 23 hours", "1 minute,
/// 5 seconds"); zero when it is not one.
fn spelled_duration(s: &str) -> Duration {
    let mut d = Duration::ZERO;
    for part in s.split(',') {
        let mut words = part.split_whitespace();
        let (Some(n), Some(unit)) = (words.next(), words.next()) else { return Duration::ZERO };
        let Ok(n) = n.parse::<u64>() else { return Duration::ZERO };
        let secs = match unit.strip_suffix('s').unwrap_or(unit) {
            "day" => 86_400,
            "hour" => 3600,
            "minute" => 60,
            "second" => 1,
            _ => return Duration::ZERO,
        };
        d += Duration::from_secs(n * secs);
    }
    d
}

static STREAMED_QUOTA_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*⚠\x{fe0f}?\s*(?:individual |team |organization |weekly |daily |five[- ]hour |5[- ]hour |model |usage )?quota (?:reached|exceeded)[.!][^\r\n]*$").expect("streamedQuotaRE")
});

/// `normalizeWarning`: "⚠️" (with its variation selector) as "⚠".
fn normalize_warning(s: &str) -> String {
    match s.strip_prefix("⚠\u{fe0f}") {
        Some(rest) => format!("⚠{rest}"),
        None => s.to_string(),
    }
}

/// `maybeBanner`: what the agent said so far in this message may be a
/// banner still coming: one ⚠ line, short.
pub(crate) fn maybe_banner(text: &str) -> bool {
    let t = text.trim();
    if !t.is_empty() && USAGE_LIMIT_REACHED.starts_with(t) {
        return true; // the usage-limit message, so far
    }
    if let Some(rest) = t.strip_prefix(USAGE_LIMIT_REACHED)
        && !rest.contains(['\r', '\n'])
        && rest.len() <= MAX_BANNER
    {
        return true; // and when it refills, maybe, still coming
    }
    t.starts_with('⚠') && !t.contains(['\r', '\n']) && t.len() < MAX_BANNER
}

/// `streamedFailure`: the failure a turn's whole message says, when it is
/// a banner.
pub(crate) fn streamed_failure(text: &str) -> Option<Failure> {
    let msg = text.trim();
    let fail = |kind, retry_after| Some(Failure { kind, message: msg.to_string(), retry_after, ..Default::default() });
    if let Some(after) = usage_limit(msg) {
        return fail(FailureKind::FAILURE_KIND_QUOTA, after);
    }
    if !maybe_banner(msg) || !msg.starts_with('⚠') {
        return None;
    }
    let n = normalize_warning(msg);
    if let Some(suffix) = n.strip_prefix(ANTIGRAVITY_QUOTA_NOTICE) {
        let mut after = Duration::ZERO;
        if let Some(reset) = suffix.strip_prefix(" Resets in ")
            && let Ok(d) = go_duration(reset.strip_suffix('.').unwrap_or(reset))
        {
            after = d;
        }
        return fail(FailureKind::FAILURE_KIND_QUOTA, after);
    }
    match n.as_str() {
        ANTIGRAVITY_NETWORK_NOTICE => return fail(FailureKind::FAILURE_KIND_NETWORK, Duration::ZERO),
        ANTIGRAVITY_TRAFFIC_NOTICE => return fail(FailureKind::FAILURE_KIND_RATE_LIMIT, Duration::from_secs(60)),
        ANTIGRAVITY_IMAGE_QUOTA_NOTICE => return fail(FailureKind::FAILURE_KIND_QUOTA, Duration::ZERO),
        _ => {}
    }
    if STREAMED_QUOTA_RE.is_match(msg) {
        return fail(FailureKind::FAILURE_KIND_QUOTA, Duration::ZERO);
    }
    None
}

/// `backendErrors`: what Antigravity's backend says when it fails in the
/// middle of a turn, which its agent then gives as its whole reply (工单
/// #201).
const BACKEND_ERRORS: [&str; 3] =
    ["Requested entity was not found.", "Internal error encountered.", "The service is currently unavailable."];

/// `backendFailure`: a turn Antigravity ended as done that its backend
/// broke off (工单 #201): its reply (text, the message still streaming;
/// said, one it finished before) is only one of BACKEND_ERRORS, or it said
/// nothing and did nothing. None for a turn that answered.
pub(crate) fn backend_failure(text: &str, said: &str, calls: usize, last_tool: &str) -> Option<Failure> {
    let reply = text.trim();
    let fail = |message: String| {
        Some(Failure { kind: FailureKind::FAILURE_KIND_PROVIDER_ERROR, message, ..Default::default() })
    };
    if reply.is_empty() && said.trim().is_empty() && calls == 0 {
        return fail(
            "Antigravity ended its turn without a reply or any action: its backend may have dropped the conversation"
                .into(),
        );
    }
    if !BACKEND_ERRORS.contains(&reply.trim_matches(['"', '\'', '`', ' '])) {
        return None;
    }
    let mut step = "before any tool call".to_string();
    if calls > 0 {
        step = format!("after {calls} tool call(s)");
        if !last_tool.is_empty() {
            step += &format!(", the last: {last_tool}");
        }
    }
    fail(format!("Antigravity's backend failed mid-turn ({step}) and gave its error as the reply: {}", go_quote(reply)))
}

#[cfg(test)]
mod tests;
