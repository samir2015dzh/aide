//! `sessionMeta`: a session's auxiliary metadata, kept in kv
//! ("session_meta/<id>") as Go's encoding/json writes it, field for field
//! and in Go's order, with the types of the files that own its parts
//! (the outputs' check, the unfinished and the receipt, the
//! result read, the draft); and the serde helpers that write JSON
//! as Go does (time.Time, []byte, nil slices, HTML escapes).
//!
//! Also the start scope (`resolveStartAutoAllow`) and the
//! project's (`ProjectAutoAllow`), which a start reads; the rest of
//! the call is autoallow.rs's.

use std::collections::BTreeMap;
use std::time::SystemTime;

use connectrpc::ErrorCode;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::sessions::Sessions;
use crate::store::{Store, project_auto_allow_key, session_meta_key};
use crate::{Error, cerr};

/// JSON as Go's `json.Marshal` writes it from serde's: the same bytes but
/// for the characters Go escapes in strings (`<`, `>`, `&`, U+2028,
/// U+2029), which JSON's syntax never has outside them.
pub(crate) fn go_marshal(v: &impl Serialize) -> Vec<u8> {
    let s = serde_json::to_string(v).unwrap_or_default();
    s.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
        .into_bytes()
}

/// For `deserialize_with`: a JSON null reads as the zero value, as Go's
/// json.Unmarshal leaves a field it finds null.
pub(crate) fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// A Go `time.Time` in JSON: RFC 3339 with nanoseconds, its zero value
/// ("0001-01-01T00:00:00Z") None.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GoTime(pub(crate) Option<SystemTime>);

/// Go's zero time as its JSON says it.
const GO_ZERO_TIME: &str = "0001-01-01T00:00:00Z";

impl GoTime {
    pub(crate) fn now() -> GoTime {
        GoTime(Some(SystemTime::now()))
    }

    /// `IsZero`, for `omitzero`.
    pub(crate) fn is_zero(&self) -> bool {
        self.0.is_none()
    }
}

impl Serialize for GoTime {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Some(t) => s.serialize_str(&crate::go_time_json(t)),
            None => s.serialize_str(GO_ZERO_TIME),
        }
    }
}

impl<'de> Deserialize<'de> for GoTime {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = Option::<String>::deserialize(d)?.unwrap_or_default();
        if s.is_empty() || s == GO_ZERO_TIME {
            return Ok(GoTime(None));
        }
        crate::parse_go_time(&s).map(|t| GoTime(Some(t))).ok_or_else(|| serde::de::Error::custom("not a time"))
    }
}

/// Go's `[][]byte` in JSON: each base64 (standard, padded); null for nil.
pub(crate) mod bytes_list {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(crate) fn serialize<S: Serializer>(v: &[Vec<u8>], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(v.iter().map(|b| STANDARD.encode(b)))
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Vec<u8>>, D::Error> {
        let v = Option::<Vec<Option<String>>>::deserialize(d)?.unwrap_or_default();
        v.into_iter().map(|s| STANDARD.decode(s.unwrap_or_default()).map_err(serde::de::Error::custom)).collect()
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

/// `provider.MCPServer` as Go's JSON writes it: no tags, so its field names;
/// nil slices and maps are null.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct MetaMcpServer {
    #[serde(default, deserialize_with = "nullable")]
    pub(crate) name: String,
    #[serde(default, deserialize_with = "nullable")]
    pub(crate) command: String,
    #[serde(default)]
    pub(crate) args: Option<Vec<String>>,
    #[serde(default)]
    pub(crate) env: Option<BTreeMap<String, String>>,
}

impl MetaMcpServer {
    pub(crate) fn of(m: &aide_provider::McpServer) -> MetaMcpServer {
        MetaMcpServer {
            name: m.name.clone(),
            command: m.command.clone(),
            args: (!m.args.is_empty()).then(|| m.args.clone()),
            env: (!m.env.is_empty()).then(|| m.env.clone()),
        }
    }

    pub(crate) fn server(&self) -> aide_provider::McpServer {
        aide_provider::McpServer {
            name: self.name.clone(),
            command: self.command.clone(),
            args: self.args.clone().unwrap_or_default(),
            env: self.env.clone().unwrap_or_default(),
        }
    }
}

/// `outputCheckMeta`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OutputCheckMeta {
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "nullable")]
    pub(crate) missing: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub(crate) turn: u32,
    #[serde(default, skip_serializing_if = "GoTime::is_zero")]
    pub(crate) at: GoTime,
}

/// `unfinishedWhy`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UnfinishedWhy {
    /// `sessionv1.UnfinishedReason_Kind`, a number.
    #[serde(default)]
    pub(crate) kind: i32,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) detail: String,
}

/// `unfinishedMeta`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UnfinishedMeta {
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub(crate) turn: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "nullable")]
    pub(crate) reasons: Vec<UnfinishedWhy>,
    #[serde(default, skip_serializing_if = "GoTime::is_zero")]
    pub(crate) at: GoTime,
}

/// `receiptTo`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReceiptTo {
    #[serde(default, deserialize_with = "nullable")]
    pub(crate) inbox: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) name: String,
    /// `sessionv1.ReceiptRecipient_State`, a number.
    #[serde(default)]
    pub(crate) state: i32,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) reason: String,
    #[serde(default, skip_serializing_if = "GoTime::is_zero")]
    pub(crate) at: GoTime,
    #[serde(default, deserialize_with = "nullable")]
    pub(crate) message_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) redirected_from: String,
    /// Asker: written to as the agent that asked for the turn (not only as
    /// the session's creator); its acknowledgement counts as the owner told
    /// (工单 #285).
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) asker: bool,
}

/// `receiptMeta`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReceiptMeta {
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub(crate) turn: u32,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "nullable")]
    pub(crate) to: Vec<ReceiptTo>,
    /// Kept: the session was brought back from the archive since
    /// (Unarchive), so it is not archived for this turn's receipt again.
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) kept: bool,
}

/// `resultRead`: which agents fetched the last turn's whole
/// result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ResultRead {
    #[serde(default)]
    pub(crate) turn: u32,
    /// None: Go's nil (null).
    #[serde(default)]
    pub(crate) by: Option<Vec<String>>,
}

/// `draftMeta`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DraftMeta {
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) at: GoTime,
}

/// Until when the owner put a session off (later.rs), and whether that time
/// came.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PutOffMeta {
    #[serde(default)]
    pub(crate) until: GoTime,
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) due: bool,
}

/// `sessionMeta`: auxiliary per-session metadata in the kv table, kept out
/// of the sessions table's schema. Store::delete_session deletes it with
/// the session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMeta {
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) forked_from_session_id: String,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub(crate) forked_from_turn: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) fork_native: bool,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) rescued_from_session_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) acp_auto_allow: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) auto_warmup: bool,
    #[serde(default, skip_serializing_if = "GoTime::is_zero")]
    pub(crate) last_cache_at: GoTime,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub(crate) prev_context_tokens: u64,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) prev_model: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) last_drop_cause: String,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub(crate) last_drop_wasted_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub(crate) warmup_count: u32,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub(crate) warmup_input_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub(crate) warmup_output_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub(crate) auto_warmups_this_turn: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) cold_miss_tripped: bool,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub(crate) turn_epoch: u32,
    /// Continue On (工单 #250): where it came from, where it went on.
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) continued_from_session_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) continued_from_machine_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) continued_to_session_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) continued_to_machine_id: String,
    /// Cross-engine handoff (工单 #266).
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) handed_off_from_session_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) handed_off_from_agent: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) handed_off_to_session_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) handed_off_to_agent: String,
    /// Saved Agent recipe metadata & runtime overrides (工单 #267).
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) saved_agent_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) system_prompt: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "nullable")]
    pub(crate) skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "nullable")]
    pub(crate) mcp_servers: Vec<MetaMcpServer>,
    /// Expected outputs and their last check (工单 #274).
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "nullable")]
    pub(crate) expected_outputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) output_check: Option<OutputCheckMeta>,
    /// A pull request expected, why the last turn is not the end of the
    /// work, and where its receipt went (工单 #277).
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) expect_pull_request: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) unfinished: Option<UnfinishedMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) receipt: Option<ReceiptMeta>,
    /// Which agents fetched the last turn's whole result (工单 #317).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) result_read: Option<ResultRead>,
    /// What the client that started it asked for (工单 #280): its model,
    /// effort and mode, "" for one it named none of.
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) requested_model: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) requested_effort: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) requested_mode: String,
    /// Pinned to the top of the owner's lists (工单 #295, SetPinned).
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) pinned: bool,
    /// The owner put away what the last turn left broken off (工单 #306,
    /// interruptions.rs), until the next turn.
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) interruption_dismissed: bool,
    /// The owner put it off until a time (later.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) put_off: Option<PutOffMeta>,
    /// The owner's draft of its next message (工单 #296).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) draft: Option<DraftMeta>,
    /// Who titled it (titles.rs): "" Aide, by default, from its first
    /// prompt; `TITLE_SET` whoever started it, or the owner renaming it;
    /// `TITLE_AGENT` its agent.
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub title_by: String,
}

impl SessionMeta {
    /// `isZero`: nothing to keep (its key is deleted).
    pub(crate) fn is_zero(&self) -> bool {
        *self == SessionMeta::default()
    }

    /// Go's JSON of it.
    pub(crate) fn to_json(&self) -> Vec<u8> {
        go_marshal(self)
    }

    /// What Go's json.Unmarshal reads of b; None when it is not JSON of it.
    pub(crate) fn from_json(b: &[u8]) -> Option<SessionMeta> {
        serde_json::from_slice(b).ok()
    }
}

impl Sessions {
    /// `loadSessionMeta`.
    pub(crate) fn load_session_meta(&self, id: &str) -> SessionMeta {
        load_session_meta(&self.st, id)
    }

    /// `saveSessionMeta`: kept, or its key deleted when there is nothing to
    /// keep.
    pub(crate) fn save_session_meta(&self, id: &str, m: &SessionMeta) {
        if id.is_empty() {
            return;
        }
        if m.is_zero() {
            let _ = self.st.delete(&session_meta_key(id));
            return;
        }
        if let Err(e) = self.st.set(&session_meta_key(id), &m.to_json()) {
            self.warn("storing session metadata", &[("session", id.into()), ("err", crate::go_text(&e))]);
        }
    }

    /// `metaOfRow`.
    pub(crate) fn meta_of_row(&self, r: &crate::store::SessionRow) -> SessionMeta {
        if r.meta_loaded { r.meta.clone() } else { self.load_session_meta(&r.id) }
    }

    /// `editMeta`: changes session id's metadata with f, which says whether
    /// it changed it; kept and told when it did.
    pub(crate) fn edit_meta(&self, id: &str, f: impl FnOnce(&mut SessionMeta) -> bool) {
        let Some(l) = self.live(id) else {
            let _g = self.meta_mu.lock().unwrap();
            let mut m = self.load_session_meta(id);
            if f(&mut m) {
                self.save_session_meta(id, &m);
            }
            return;
        };
        // Kept while it is held (工单 #297 #2): what is stored is never an
        // older copy than what was stored before it.
        let changed = {
            let mut st = l.mu.lock().unwrap();
            if !st.row.meta_loaded {
                st.row.meta = self.load_session_meta(id);
                st.row.meta_loaded = true;
            }
            let changed = f(&mut st.row.meta);
            if changed {
                self.save_session_meta(id, &st.row.meta);
            }
            changed
        };
        if changed {
            self.changed(id);
        }
    }
}

/// `loadSessionMeta` of the store: the zero value when none is kept or it
/// does not read.
pub(crate) fn load_session_meta(st: &Store, id: &str) -> SessionMeta {
    if id.is_empty() {
        return SessionMeta::default();
    }
    match st.get(&session_meta_key(id)) {
        Ok(Some(b)) if !b.is_empty() => SessionMeta::from_json(&b).unwrap_or_default(),
        _ => SessionMeta::default(),
    }
}

/// `normalizeAutoAllowScope`.
pub(crate) fn normalize_auto_allow_scope(raw: &str) -> Result<String, Error> {
    let v = raw.trim().to_lowercase();
    match v.as_str() {
        "" | "off" => Ok(String::new()),
        "once" | "session" => Ok(v),
        _ => Err(cerr(
            ErrorCode::InvalidArgument,
            format!(
                "acp_auto_allow must be \"\", \"off\", \"once\" or \"session\" (got {})",
                aide_base::goquote::quote(raw)
            ),
        )),
    }
}

/// `resolveStartAutoAllow`: a start's scope, else its project's.
pub(crate) fn resolve_start_auto_allow(raw_req: &str, fallback: &str) -> Result<String, Error> {
    match raw_req.trim().to_lowercase().as_str() {
        "off" => Ok(String::new()),
        "" => Ok(fallback.to_string()),
        _ => normalize_auto_allow_scope(raw_req),
    }
}

/// `Store.ProjectAutoAllow`.
pub(crate) fn project_auto_allow(st: &Store, id: &str) -> String {
    if id.is_empty() {
        return String::new();
    }
    match st.get(&project_auto_allow_key(id)) {
        Ok(Some(b)) if !b.is_empty() => normalize_auto_allow_scope(&String::from_utf8_lossy(&b)).unwrap_or_default(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go's json.Marshal of a sessionMeta with one field of each kind, as
    // the machine writes it.
    const GO_META: &str = r#"{"forked_from_session_id":"s_a","forked_from_turn":2,"acp_auto_allow":"once","last_cache_at":"2026-12-01T10:00:00.5Z","skills":["x"],"mcp_servers":[{"Name":"m","Command":"c","Args":null,"Env":{"A":"1"}}],"output_check":{"missing":["out.md"],"turn":3},"unfinished":{"turn":3,"reasons":[{"kind":1}]},"receipt":{"turn":3,"kind":"turn_done","to":[{"inbox":"c_x","state":2,"message_id":"m1","asker":true}]},"result_read":{"turn":3,"by":null},"pinned":true,"draft":{"text":"\u003cb\u003e \u0026","at":"0001-01-01T00:00:00Z"},"title_by":"set"}"#;

    fn go_meta() -> SessionMeta {
        SessionMeta {
            forked_from_session_id: "s_a".into(),
            forked_from_turn: 2,
            acp_auto_allow: "once".into(),
            last_cache_at: GoTime(crate::parse_go_time("2026-12-01T10:00:00.5Z")),
            skills: vec!["x".into()],
            mcp_servers: vec![MetaMcpServer {
                name: "m".into(),
                command: "c".into(),
                args: None,
                env: Some([("A".to_string(), "1".to_string())].into()),
            }],
            output_check: Some(OutputCheckMeta { missing: vec!["out.md".into()], turn: 3, at: GoTime(None) }),
            unfinished: Some(UnfinishedMeta {
                turn: 3,
                reasons: vec![UnfinishedWhy { kind: 1, detail: String::new() }],
                at: GoTime(None),
            }),
            receipt: Some(ReceiptMeta {
                turn: 3,
                kind: "turn_done".into(),
                to: vec![ReceiptTo {
                    inbox: "c_x".into(),
                    state: 2,
                    message_id: "m1".into(),
                    asker: true,
                    ..Default::default()
                }],
                kept: false,
            }),
            result_read: Some(ResultRead { turn: 3, by: None }),
            pinned: true,
            draft: Some(DraftMeta { text: "<b> &".into(), at: GoTime(None) }),
            title_by: "set".into(),
            ..Default::default()
        }
    }

    #[test]
    fn meta_is_go_json() {
        assert_eq!(String::from_utf8(go_meta().to_json()).unwrap(), GO_META);
        assert_eq!(SessionMeta::from_json(GO_META.as_bytes()).unwrap(), go_meta());
        assert_eq!(SessionMeta::default().to_json(), b"{}");
        assert!(SessionMeta::default().is_zero() && !go_meta().is_zero());
        // What Go reads as zero values: nulls, unknown fields.
        let m = SessionMeta::from_json(br#"{"skills":null,"title_by":null,"later":1}"#).unwrap();
        assert!(m.is_zero());
    }

    #[test]
    fn auto_allow_scopes() {
        assert_eq!(resolve_start_auto_allow(" OFF ", "session").unwrap(), "");
        assert_eq!(resolve_start_auto_allow("", "session").unwrap(), "session");
        assert_eq!(resolve_start_auto_allow("Once", "").unwrap(), "once");
        assert_eq!(
            crate::text(&resolve_start_auto_allow("always", "").unwrap_err()),
            r#"acp_auto_allow must be "", "off", "once" or "session" (got "always")"#
        );
    }
}
