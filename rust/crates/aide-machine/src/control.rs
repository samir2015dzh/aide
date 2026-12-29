//! `control.go`: the control socket, where `aided project …`, `aided roots
//! …` and `aided config …` change a running machine's projects and
//! workspace roots. Projects are the machine's own settings: whoever has a
//! shell as this user can do as much already, so only this user may
//! connect.
//!
//! GET /projects (MachineService's projects, M1.5), GET /check (with the
//! aided bin's doctor and status, M1.7), GET /power and GET /her-data come
//! with the batches that have what they answer.

use std::convert::Infallible;
use std::sync::Arc;

use aide_identity::pb::AdminCommand;
use bytes::Bytes;
use http::{Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use tokio_util::sync::CancellationToken;

use crate::config::ConfigFile;
use crate::{Machine, Result, go_text, plain};

/// What a request's body may be.
const MAX_BODY: usize = 1 << 20;

/// `Roots`: the machine's workspace roots, for `aided roots`, as Go's
/// JSON has it (none: null).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Roots {
    /// None: any folder.
    pub roots: Option<Vec<String>>,
    /// Projects outside them, "id (path)".
    pub outside: Option<Vec<String>>,
}

fn none_if_empty(v: Vec<String>) -> Option<Vec<String>> {
    if v.is_empty() { None } else { Some(v) }
}

/// Go's `http.Error`: the text and a newline, as text/plain.
fn http_error(code: StatusCode, msg: &str) -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(Bytes::from(format!("{msg}\n"))));
    *r.status_mut() = code;
    r.headers_mut().insert(http::header::CONTENT_TYPE, http::HeaderValue::from_static("text/plain; charset=utf-8"));
    r.headers_mut().insert("X-Content-Type-Options", http::HeaderValue::from_static("nosniff"));
    r
}

fn ok(b: impl Into<Bytes>) -> Response<Full<Bytes>> {
    Response::new(Full::new(b.into()))
}

/// json.NewEncoder(w).Encode: the JSON and a newline.
fn json_line(v: &impl serde::Serialize) -> Response<Full<Bytes>> {
    let mut b = serde_json::to_vec(v).unwrap_or_default();
    b.push(b'\n');
    ok(b)
}

impl Machine {
    /// `Roots`.
    pub fn roots(&self) -> Roots {
        Roots { roots: none_if_empty(self.workspace_roots()), outside: none_if_empty(self.projects_outside_roots()) }
    }

    /// `serveControl`: the control socket, until ctx is cancelled.
    pub(crate) async fn serve_control(self: Arc<Self>, ctx: CancellationToken) {
        let path = aide_base::paths::control(&self.cfg.data_dir.to_string_lossy());
        let ln = match aide_local::listen(&path) {
            Ok(ln) => ln,
            Err(e) => {
                self.warn("control socket", &[("err", e.to_string())]);
                return;
            }
        };
        let conns = tokio_util::task::TaskTracker::new();
        loop {
            let c = tokio::select! {
                _ = ctx.cancelled() => break,
                c = ln.accept() => c,
            };
            let Ok(c) = c else { continue };
            let (n, ctx) = (self.clone(), ctx.clone());
            conns.spawn(async move {
                let service = hyper::service::service_fn(move |req| {
                    let n = n.clone();
                    async move { Ok::<_, Infallible>(n.control_call(req).await) }
                });
                let conn = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(c), service);
                tokio::select! {
                    _ = ctx.cancelled() => {}
                    _ = conn => {}
                }
            });
        }
        drop(ln);
        let _ = std::fs::remove_file(&path);
        conns.close();
        conns.wait().await;
    }

    async fn control_call<B>(self: &Arc<Self>, req: Request<B>) -> Response<Full<Bytes>>
    where
        B: http_body::Body<Data = Bytes> + Send,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let (parts, body) = req.into_parts();
        let body = match Limited::new(body, MAX_BODY).collect().await {
            Ok(b) => b.to_bytes(),
            Err(e) => return http_error(StatusCode::BAD_REQUEST, &e.to_string()),
        };
        match (&parts.method, parts.uri.path()) {
            (&Method::POST, "/settings") => {
                let cmd: AdminCommand = match serde_json::from_slice(&body) {
                    Ok(c) => c,
                    Err(e) => return http_error(StatusCode::BAD_REQUEST, &e.to_string()),
                };
                match self.apply_local(cmd).await {
                    Ok(msg) => ok(msg),
                    Err(e) => http_error(StatusCode::UNPROCESSABLE_ENTITY, &go_text(&e)),
                }
            }
            (&Method::GET, "/config") => match self.export_config() {
                Ok(c) => json_line(&c),
                Err(e) => http_error(StatusCode::INTERNAL_SERVER_ERROR, &go_text(&e)),
            },
            (&Method::POST, "/config") => {
                let c: ConfigFile = match serde_json::from_slice(&body) {
                    Ok(c) => c,
                    Err(e) => return http_error(StatusCode::BAD_REQUEST, &e.to_string()),
                };
                let dry = parts.uri.query().is_some_and(|q| q.split('&').any(|kv| kv == "dry_run=1"));
                json_line(&self.apply_config(&c, dry).await)
            }
            (&Method::GET, "/roots") => json_line(&self.roots()),
            (&Method::GET, "/projects") => match self.projects(&crate::sessions::Principal::owner(), false).await {
                Ok(res) => ok(serde_json::to_vec(&res).unwrap_or_default()),
                Err(e) => http_error(StatusCode::INTERNAL_SERVER_ERROR, &go_text(&e)),
            },
            (&Method::GET, "/check") => {
                let c = self.check().await;
                json_line(&c)
            }
            (&Method::GET, "/her-data") => {
                let kept = crate::erase::her_kept_of(self);
                json_line(&serde_json::json!({"Home": crate::erase::her_home(), "Kept": kept}))
            }
            _ => http_error(StatusCode::NOT_FOUND, "404 page not found"),
        }
    }
}

/// An agent as `Check` has it: provider.Info's fields that `aided status`,
/// `doctor` and `login` read, under Go's names.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct CheckAgent {
    pub name: String,
    pub available: bool,
    pub binary: String,
    pub version: String,
    pub logged_in: bool,
    pub login_unconfirmed: bool,
}

/// `HerStatus` as Go's encoding/json writes the proto struct.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct CheckHer {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub unsupported: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub data: bool,
}

/// `Check`: how the machine is, for `aided status`, `doctor` and `login`
/// (GET /check). Power is the Windows saver's (M6), not given yet.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Check {
    #[serde(rename = "MachineID")]
    pub machine_id: String,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "OwnerID")]
    pub owner_id: String,
    #[serde(rename = "RelayURL")]
    pub relay_url: String,
    #[serde(rename = "Version")]
    pub version: String,
    #[serde(rename = "Paired")]
    pub paired: bool,
    #[serde(rename = "Connected")]
    pub connected: bool,
    #[serde(rename = "Agents")]
    pub agents: std::collections::BTreeMap<String, CheckAgent>,
    #[serde(rename = "Busy")]
    pub busy: usize,
    #[serde(rename = "Her")]
    pub her: Option<CheckHer>,
}

impl Machine {
    /// `Busy`: the sessions a restart would stop.
    pub fn busy(&self) -> usize {
        self.sessions.busy()
    }

    /// `Check`.
    pub async fn check(self: &Arc<Self>) -> Check {
        let agents = self
            .discover_all()
            .await
            .into_iter()
            .map(|(k, i)| {
                let a = CheckAgent {
                    name: i.name.clone(),
                    available: i.available,
                    binary: i.binary.clone(),
                    version: i.version.clone(),
                    logged_in: i.logged_in,
                    login_unconfirmed: i.login_unconfirmed,
                };
                (k, a)
            })
            .collect();
        Check {
            machine_id: self.machine_id.clone(),
            name: self.name(),
            owner_id: self.owner_id(),
            relay_url: self.relay_url(),
            version: aide_cli::VERSION.to_string(),
            paired: self.paired(),
            connected: self.connected(),
            agents,
            busy: self.busy(),
            her: Some(CheckHer { unsupported: "removed".into(), data: crate::erase::her_kept_of(self) }),
        }
    }
}

/// `ControlRequest`: sends a running machine's control socket a request;
/// None when no machine listens there.
pub async fn control_request(
    data_dir: &std::path::Path,
    method: &str,
    path: &str,
    body: Vec<u8>,
) -> Result<Option<Vec<u8>>> {
    let sock = aide_base::paths::control(&data_dir.to_string_lossy());
    if std::fs::metadata(&sock).is_err() {
        return Ok(None);
    }
    let call = async {
        let c = aide_local::dial(&sock).await.ok()?;
        let (mut send, conn) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(c)).await.ok()?;
        tokio::spawn(conn);
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header(http::header::HOST, "machine")
            .body(Full::new(Bytes::from(body)))
            .ok()?;
        let res = send.send_request(req).await.ok()?;
        let status = res.status();
        let out = res.into_body().collect().await.ok()?.to_bytes().to_vec();
        Some((status, out))
    };
    // A stale socket, or nobody answering in time: nobody listens.
    let Ok(Some((status, out))) = tokio::time::timeout(std::time::Duration::from_secs(30), call).await else {
        return Ok(None);
    };
    if status != StatusCode::OK {
        return Err(plain(String::from_utf8_lossy(&out).trim().to_string()));
    }
    Ok(Some(out))
}
