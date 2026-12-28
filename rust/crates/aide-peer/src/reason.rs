//! `internal/reason`: an error with a key the apps say in the owner's
//! language (工单 #60). The message stays English, for logs and for apps
//! that don't know the key; the key, with its args, travels as an
//! `aide.local.v1.ErrorReason` detail of the Connect error.

use aide_proto::aide::local::v1::ErrorReason;
use buffa::Message as _;
use connectrpc::{ConnectError, ErrorCode, ErrorDetail};

/// The detail's type name, as connect-go's `NewErrorDetail` writes it.
pub const DETAIL_TYPE: &str = "aide.local.v1.ErrorReason";

/// `reason.New`: a Connect error with message msg and the reason key, its
/// args in (name, value) pairs.
pub fn new(code: ErrorCode, key: &str, msg: impl Into<String>, args: &[(&str, &str)]) -> ConnectError {
    let mut r = ErrorReason { reason: key.into(), ..Default::default() };
    for (k, v) in args {
        r.args.insert((*k).to_string(), (*v).to_string());
    }
    let mut d = ErrorDetail::from_message(DETAIL_TYPE, &r);
    d.debug = Some(debug_json(&r));
    ConnectError::new(code, msg).with_detail(d)
}

/// The detail as connect-go writes it beside its bytes, `debug`
/// (`connectWireDetail.MarshalJSON`: its protojson). The apps read an
/// error's key there, and a Go peer that reads the error keeps the JSON as
/// it came, so it is the machine's to write.
fn debug_json(r: &ErrorReason) -> serde_json::Value {
    let mut m = serde_json::Map::new();
    if !r.reason.is_empty() {
        m.insert("reason".into(), r.reason.clone().into());
    }
    if !r.args.is_empty() {
        let args: serde_json::Map<String, serde_json::Value> =
            r.args.iter().map(|(k, v)| (k.clone(), v.clone().into())).collect();
        m.insert("args".into(), args.into());
    }
    m.into()
}

/// The reason detail of e, if it has one (`reason.With`'s second value).
pub fn detail(e: &ConnectError) -> Option<ErrorReason> {
    e.details.iter().find_map(|d| {
        let name = d.type_url.rsplit('/').next().unwrap_or(&d.type_url);
        if name != DETAIL_TYPE {
            return None;
        }
        let v = d.value.as_deref()?;
        let b = decode_b64(v)?;
        ErrorReason::decode_from_slice(&b).ok()
    })
}

/// `reason.Of`: the reason key e carries, "" when none.
pub fn of(e: &ConnectError) -> String {
    detail(e).map(|r| r.reason).unwrap_or_default()
}

/// The standard alphabet, padded or not (as the Connect protocol takes it).
fn decode_b64(s: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
    STANDARD_NO_PAD.decode(s.trim_end_matches('=')).ok().or_else(|| STANDARD.decode(s).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    // TestReason: the English message and the code stay, the key and its
    // args travel; an error without one has "".
    #[test]
    fn keys_and_args_travel() {
        let msg = "no machine of yours is online to keep the conversation: start Aide on one";
        let e = new(ErrorCode::Unavailable, "no_host_online", msg, &[("machine", "work-pc")]);
        assert_eq!((e.code, e.message.as_deref()), (ErrorCode::Unavailable, Some(msg)));
        assert_eq!(of(&e), "no_host_online");
        assert_eq!(detail(&e).unwrap().args.get("machine").map(String::as_str), Some("work-pc"));
        assert_eq!(of(&ConnectError::new(ErrorCode::Internal, "x")), "");
        assert!(detail(&new(ErrorCode::Internal, "k", "m", &[])).unwrap().args.is_empty());
    }

    // The JSON of the error, as connect-go writes it: the detail's
    // protojson in "debug", where the apps read the key.
    #[test]
    fn debug_carries_the_key() {
        let e = new(ErrorCode::FailedPrecondition, "rollback_preview_stale", "m", &[]);
        let j = serde_json::to_string(&e.details[0]).unwrap();
        assert!(j.contains(r#""debug":{"reason":"rollback_preview_stale"}"#), "{j}");
        let e = new(ErrorCode::Unavailable, "no_host_online", "m", &[("machine", "work-pc")]);
        let j = serde_json::to_value(&e.details[0]).unwrap();
        assert_eq!(j["debug"], serde_json::json!({"reason": "no_host_online", "args": {"machine": "work-pc"}}));
    }
}
