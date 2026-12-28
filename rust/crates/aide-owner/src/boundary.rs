//! `boundary.go`: the owner's information boundary
//! (docs/agent-messages.md §15.5): what must not flow between their
//! agents, to which kinds of recipient. The rules are the owner's own,
//! written to boundary.json in this device's data directory (never in
//! Aide's repository); this device signs them with its device key and
//! publishes them, and every sender and recipient of the owner's messages
//! checks against them. An absent file changes nothing; {"rules": []}
//! clears the boundary.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use aide_identity::pb::{BoundaryPolicy, BoundaryRule};
use aide_proto::aide::relay::v1::{Boundary as RelayBoundary, PublishBoundaryPolicyRequest};
use buffa::MessageField;
use sha2::{Digest, Sha256};

use crate::login::now_ts;
use crate::owner::Owner;

/// What `boundaryMu` guards: what was last published, and the run its
/// two-minute look belongs to (`boundaryRunCtx`).
#[derive(Default)]
pub(crate) struct Boundary {
    pub sent: Option<[u8; 32]>,
    /// The run's id (State's `run_id`), 0 for none.
    pub run: u64,
}

/// How often the file is looked at while the owner runs.
const BOUNDARY_EVERY: Duration = Duration::from_secs(120);

/// `boundaryFile`, read as Go's encoding/json reads it: field names match
/// whatever their case, other fields are left, a
/// field given twice is the last, null leaves a string as it was and
/// empties a list, and the first value of the wrong type, in the file's
/// order, is the error, in Go's words. JSON that is not JSON is refused
/// too, in serde_json's words but for its end ("unexpected end of JSON
/// input").
pub fn parse_boundary(b: &[u8]) -> Result<Vec<BoundaryRule>, String> {
    let v: J = serde_json::from_slice(b)
        .map_err(|e| if e.is_eof() { "unexpected end of JSON input".to_string() } else { e.to_string() })?;
    let mut d = Decode { err: None };
    let mut rules = Vec::new();
    match &v {
        J::Obj(fields) => {
            for (k, val) in fields {
                if fold(k, "rules") {
                    d.rules(val, k, &mut rules);
                }
            }
        }
        J::Null => {}
        other => d.fail(other, "", "owner.boundaryFile"),
    }
    match d.err {
        Some(e) => Err(e),
        None => Ok(rules),
    }
}

/// The type of a rule, as Go names it.
const RULE: &str = r#"struct { Category string "json:\"category\""; Patterns []string "json:\"patterns\""; RecipientKinds []string "json:\"recipient_kinds\"" }"#;

/// Whether key k of an object is Go's field name, whatever its case (Go's
/// folding also takes the Kelvin sign for k and the long s for s, which no
/// boundary.json written by hand has).
fn fold(k: &str, name: &str) -> bool {
    k.eq_ignore_ascii_case(name)
}

/// What encoding/json keeps of a decode: its first type error.
struct Decode {
    err: Option<String>,
}

impl Decode {
    /// An UnmarshalTypeError at path (a struct field's, or else a list
    /// element's), kept if it is the first.
    fn fail(&mut self, v: &J, path: &str, ty: &str) {
        if self.err.is_some() {
            return;
        }
        let what = match v {
            J::Bool(_) => "bool",
            J::Num => "number",
            J::Str(_) => "string",
            J::Arr(_) => "array",
            J::Obj(_) => "object",
            J::Null => "null",
        };
        let last = path.rsplit('.').next().unwrap_or("");
        self.err = Some(if path.is_empty() {
            format!("json: cannot unmarshal {what} into Go value of type {ty}")
        } else if last.parse::<usize>().is_ok() {
            format!("json: cannot unmarshal {what} into boundaryFile.{path} of type {ty}")
        } else {
            format!("json: cannot unmarshal {what} into Go struct field boundaryFile.{path} of type {ty}")
        });
    }

    fn rules(&mut self, v: &J, path: &str, out: &mut Vec<BoundaryRule>) {
        match v {
            J::Null => out.clear(),
            J::Arr(items) => {
                out.clear();
                for (i, item) in items.iter().enumerate() {
                    let at = format!("{path}.{i}");
                    let mut r = BoundaryRule::default();
                    match item {
                        J::Obj(fields) => {
                            for (k, val) in fields {
                                let at = format!("{at}.{k}");
                                if fold(k, "category") {
                                    self.string(val, &at, &mut r.category);
                                } else if fold(k, "patterns") {
                                    self.strings(val, &at, &mut r.patterns);
                                } else if fold(k, "recipient_kinds") {
                                    self.strings(val, &at, &mut r.recipient_kinds);
                                }
                            }
                        }
                        J::Null => {}
                        other => self.fail(other, &at, RULE),
                    }
                    out.push(r);
                }
            }
            other => self.fail(other, path, &format!("[]{RULE}")),
        }
    }

    fn string(&mut self, v: &J, path: &str, out: &mut String) {
        match v {
            J::Str(s) => *out = s.clone(),
            J::Null => {}
            other => self.fail(other, path, "string"),
        }
    }

    fn strings(&mut self, v: &J, path: &str, out: &mut Vec<String>) {
        match v {
            J::Null => out.clear(),
            J::Arr(xs) => {
                out.clear();
                for (i, x) in xs.iter().enumerate() {
                    let mut s = String::new();
                    self.string(x, &format!("{path}.{i}"), &mut s);
                    out.push(s);
                }
            }
            other => self.fail(other, path, "[]string"),
        }
    }
}

/// A JSON value with its object's fields in the file's order (and every
/// one of a field given twice).
enum J {
    Null,
    Bool(#[allow(dead_code)] bool),
    Num,
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl<'de> serde::Deserialize<'de> for J {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<J, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = J;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("JSON")
            }
            fn visit_unit<E>(self) -> Result<J, E> {
                Ok(J::Null)
            }
            fn visit_none<E>(self) -> Result<J, E> {
                Ok(J::Null)
            }
            fn visit_bool<E>(self, b: bool) -> Result<J, E> {
                Ok(J::Bool(b))
            }
            fn visit_i64<E>(self, _: i64) -> Result<J, E> {
                Ok(J::Num)
            }
            fn visit_u64<E>(self, _: u64) -> Result<J, E> {
                Ok(J::Num)
            }
            fn visit_f64<E>(self, _: f64) -> Result<J, E> {
                Ok(J::Num)
            }
            fn visit_str<E>(self, s: &str) -> Result<J, E> {
                Ok(J::Str(s.to_string()))
            }
            fn visit_string<E>(self, s: String) -> Result<J, E> {
                Ok(J::Str(s))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut a: A) -> Result<J, A::Error> {
                let mut v = Vec::new();
                while let Some(x) = a.next_element()? {
                    v.push(x);
                }
                Ok(J::Arr(v))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut a: A) -> Result<J, A::Error> {
                let mut v = Vec::new();
                while let Some((k, x)) = a.next_entry::<String, J>()? {
                    v.push((k, x));
                }
                Ok(J::Obj(v))
            }
        }
        d.deserialize_any(V)
    }
}

impl Owner {
    /// `BoundaryFile` is where this device reads the owner's rules.
    pub fn boundary_file(&self) -> PathBuf {
        self.cfg.data_dir.join("boundary.json")
    }

    /// `syncBoundary` publishes the rules in BoundaryFile when they changed
    /// since this device last published them; it keeps looking every two
    /// minutes while this owner is running.
    pub(crate) async fn sync_boundary(self: &Arc<Self>) {
        let (run, run_id, signed_out) = {
            let s = self.state.lock().unwrap();
            (s.run.clone(), s.run_id, s.signed_out || s.device.is_none())
        };
        let start = {
            let mut b = self.boundary.lock().await;
            let start = run.is_some() && !signed_out && b.run != run_id;
            if start {
                b.run = run_id;
            }
            start
        };
        if start && let Some(ctx) = run {
            let o = self.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = ctx.cancelled() => break,
                        _ = tokio::time::sleep(BOUNDARY_EVERY) => {}
                    }
                    let signed_out = {
                        let s = o.state.lock().unwrap();
                        s.signed_out || s.device.is_none()
                    };
                    if signed_out {
                        break;
                    }
                    o.publish_boundary().await;
                }
                let mut b = o.boundary.lock().await;
                if b.run == run_id {
                    b.run = 0;
                }
            });
        }
        self.publish_boundary().await;
    }

    async fn publish_boundary(self: &Arc<Self>) {
        let mut g = self.boundary.lock().await;
        let file = self.boundary_file();
        let b = match aide_base::gofile::read_file(&file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                self.warn("reading the information boundary", &[("err", e.to_string())]);
                return;
            }
            Ok(b) => b,
        };
        let sum: [u8; 32] = Sha256::digest(&b).into();
        if g.sent == Some(sum) {
            return;
        }
        let rules = match parse_boundary(&b) {
            Ok(r) => r,
            Err(e) => {
                self.warn("the information boundary is not JSON", &[("file", file.display().to_string()), ("err", e)]);
                return;
            }
        };
        let (dev, owner_id, signed_out, run) = {
            let s = self.state.lock().unwrap();
            (s.device.clone(), s.owner_id.clone(), s.signed_out, s.run.clone())
        };
        let Some(dev) = dev.filter(|_| !signed_out) else {
            return;
        };
        let p = BoundaryPolicy { owner_id, rules, issued_at: MessageField::some(now_ts()), ..Default::default() };
        if let Err(e) = aide_identity::check_boundary_rules(&p.rules) {
            self.warn(
                "the information boundary is not published",
                &[("file", file.display().to_string()), ("err", e.to_string())],
            );
            return;
        }
        let Ok(signed) = aide_identity::sign(&p, &*dev) else {
            return;
        };
        let publish = async {
            let (ctl, _) = self.control().await.map_err(|_| None)?;
            ctl.publish_boundary_policy(PublishBoundaryPolicyRequest {
                boundary: MessageField::some(RelayBoundary {
                    policy: MessageField::some(signed),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .await
            .map_err(Some)
        };
        let r = tokio::select! {
            r = tokio::time::timeout(Duration::from_secs(30), publish) => r.unwrap_or(Err(None)),
            _ = async { match run { Some(r) => r.cancelled().await, None => std::future::pending().await } } => Err(None),
        };
        match r {
            Ok(_) => {
                g.sent = Some(sum);
                self.info("published the information boundary", &[("rules", p.rules.len().to_string())]);
            }
            Err(Some(e)) => self.warn("publishing the information boundary", &[("err", crate::go_text(&e))]),
            Err(None) => {}
        }
    }
}
