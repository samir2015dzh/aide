//! LocalService, the device's own API for its apps and its
//! CLI, served on a local endpoint only this user can open (`ServeLocal`)
//! or behind a caller's own listener and access check (`LocalHandler`: the
//! phone's core, [`crate::mobile`]). Each call goes to the current
//! profile's owner, or, on a computer that is only a machine,
//! to its machine in process; after a change the owner's
//! lists are brought up to date (`wrote`) and the screens look again
//! (`kickAfterWrites`). The windows of the app mark their calls
//! (`ViewerHeader`): while one holds a call open the device does not save
//! power, and what runs only for a window looking runs at its pace.
// The trait returns `impl Future + Send`; these `async fn`s are that, and
// clippy reads them as refining it.
#![allow(refining_impl_trait)]

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::SystemTime;

use aide_identity::pb::__buffa::oneof::admin_command::Command;
use aide_identity::pb::{self as idv1, AdminCommand};
use aide_proto::aide::local::v1::{self as lv1, LocalService, LocalServiceExt};
use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::session::v1 as sv1;
use buffa::MessageField;
use bytes::Bytes;
use connectrpc::{
    ConnectRpcBody, ConnectRpcService, ErrorCode, RequestContext, Response, Router, ServiceRequest, ServiceResult,
    ServiceStream,
};
use http::{Request, Response as HttpResponse};
use http_body::{Body, Frame, SizeHint};
use tokio_util::sync::CancellationToken;
use tower_service::Service as _;

use aide_session::call::{outlives, spawn_stream, while_called};

use crate::localmachine::{BoxFuture, LocalMachine};
use crate::machineonly::{
    only_machine_clients, only_machine_projects, only_machine_settings, only_machine_watch, only_this_machine,
};
use crate::machines::ts;
use crate::owner::Owner;
use crate::profiles::Device;
use crate::screens::Screen;
use crate::{Error, Result, retired_rpc};

/// `ViewerHeader` marks the calls of a window of the app (the desktop
/// app's gateway sets it; its main process's own Watch, for notifications
/// and the notification area, has none): while one holds a stream open,
/// the device does not save power (resident).
pub const VIEWER_HEADER: &str = "Aide-Viewer";

/// `AppHeader` is the desktop app's main process's pid, on its own Watch:
/// when power saving starts, the app's processes give back their idle
/// memory with the device's (resident).
pub const APP_HEADER: &str = "Aide-App-Pid";

// ---------------------------------------------------------------------
// The windows looking.

tokio::task_local! {
    /// `viewerKey`: the call comes from a window looking.
    pub(crate) static VIEWER: bool;
}

/// `fromWindow` says whether a call is a window's (ViewerHeader).
pub(crate) fn from_window() -> bool {
    VIEWER.try_with(|v| *v).unwrap_or(false)
}

/// The request extension marking a window's call.
#[derive(Clone, Copy)]
struct Viewer;

/// `windows`: the calls of windows in flight, and who waits for the first
/// (docs/resident.md §4: what runs only for a window looking runs at once,
/// then at its pace).
static WINDOWS: Mutex<(usize, Option<tokio::sync::watch::Sender<bool>>)> = Mutex::new((0, None));

/// A window's call in flight, until it goes (`windowViewing`'s done).
pub(crate) struct WindowViewing;

impl Drop for WindowViewing {
    fn drop(&mut self) {
        WINDOWS.lock().unwrap().0 -= 1;
    }
}

/// `windowViewing`: a window's call is in flight until the guard goes.
pub(crate) fn window_viewing() -> WindowViewing {
    let mut w = WINDOWS.lock().unwrap();
    w.0 += 1;
    if w.0 == 1 {
        // Closing it tells every waiter, also one that looks later.
        drop(w.1.take());
    }
    WindowViewing
}

/// `windowLooking`: whether a window looks now; if not, what ends (its
/// `changed` returns) when the first comes.
pub(crate) fn window_looking() -> (bool, Option<tokio::sync::watch::Receiver<bool>>) {
    let mut w = WINDOWS.lock().unwrap();
    if w.0 > 0 {
        return (true, None);
    }
    let rx = match &w.1 {
        Some(tx) => tx.subscribe(),
        None => {
            let (tx, rx) = tokio::sync::watch::channel(false);
            w.1 = Some(tx);
            rx
        }
    };
    (false, Some(rx))
}

/// What a call holds while it runs (the deferred calls of `viewers`): the
/// resident's done, called when it goes.
struct Resident(aide_sys::resident::Done);

impl Drop for Resident {
    fn drop(&mut self) {
        self.0.done();
    }
}

/// `writes` says whether a call (its method's name) may change something:
/// any but a read.
fn writes(method: &str) -> bool {
    !method.starts_with("get_") && !method.starts_with("list_")
}

// ---------------------------------------------------------------------
// Serving.

/// The body of a local answer: the service's, or one made here (the
/// phone's core refusing a call), with what the call holds until it is
/// sent.
pub struct LocalBody {
    inner: Inner,
    _held: Vec<Box<dyn Send + Sync>>,
}

enum Inner {
    Rpc(Pin<Box<ConnectRpcBody>>),
    Full(Option<Bytes>),
}

impl LocalBody {
    /// A body of these bytes.
    pub fn full(b: impl Into<Bytes>) -> LocalBody {
        LocalBody { inner: Inner::Full(Some(b.into())), _held: Vec::new() }
    }
}

impl Body for LocalBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<Frame<Bytes>, Infallible>>> {
        match &mut self.inner {
            Inner::Rpc(b) => b.as_mut().poll_frame(cx),
            Inner::Full(b) => Poll::Ready(b.take().map(|b| Ok(Frame::data(b)))),
        }
    }

    fn is_end_stream(&self) -> bool {
        match &self.inner {
            Inner::Rpc(b) => b.is_end_stream(),
            Inner::Full(b) => b.is_none(),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match &self.inner {
            Inner::Rpc(b) => b.size_hint(),
            Inner::Full(Some(b)) => SizeHint::with_exact(b.len() as u64),
            Inner::Full(None) => SizeHint::with_exact(0),
        }
    }
}

/// `LocalHandler`: LocalService over HTTP, for a caller that provides its
/// own listener and access control (the phone's core's loopback server).
#[derive(Clone)]
pub struct LocalHandler {
    svc: ConnectRpcService<Router>,
    check: Option<Check>,
}

/// A caller's access check: the answer to a call it refuses.
pub type Check = Arc<dyn Fn(&http::request::Parts) -> Option<HttpResponse<LocalBody>> + Send + Sync>;

impl Device {
    /// `LocalHandler`.
    pub fn local_handler(self: &Arc<Self>) -> LocalHandler {
        let router = LocalServiceExt::register(Arc::new(LocalSvc { d: self.clone() }), Router::new());
        // A local endpoint, as Go's: no limit on what a call sends.
        let svc = ConnectRpcService::new(router).with_limits(connectrpc::Limits::unlimited());
        LocalHandler { svc, check: None }
    }

    /// `ServeLocal` serves LocalService on a local endpoint that only the
    /// same user may connect to, until ctx is cancelled.
    pub async fn serve_local(self: &Arc<Self>, ctx: CancellationToken, sock_path: &str) -> std::io::Result<()> {
        *self.sock.lock().unwrap() = sock_path.to_string();
        let ln = aide_local::listen(sock_path)?;
        let h = self.local_handler();
        let conns = tokio_util::task::TaskTracker::new();
        loop {
            let c = tokio::select! {
                _ = ctx.cancelled() => break,
                c = ln.accept() => c?,
            };
            let (h, ctx) = (h.clone(), ctx.clone());
            conns.spawn(async move {
                tokio::select! {
                    _ = ctx.cancelled() => {}
                    _ = serve_conn(c, h) => {}
                }
            });
        }
        // srv.Close: the connections go with the listener.
        drop(ln);
        conns.close();
        conns.wait().await;
        Ok(())
    }

    /// `LocalMachine`: this device's own machine while it runs.
    pub fn local_machine(&self) -> Option<Arc<dyn LocalMachine>> {
        self.owner().local()
    }
}

/// Serves one connection: HTTP/1 or HTTP/2 without TLS, as Go's server
/// with both protocols.
pub(crate) async fn serve_conn<IO>(io: IO, h: LocalHandler)
where
    IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let service = hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
        let h = h.clone();
        async move { Ok::<_, Infallible>(h.call(req).await) }
    });
    let b = hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new());
    let _ = b.serve_connection(hyper_util::rt::TokioIo::new(io), service).await;
}

impl LocalHandler {
    /// The handler behind check, which answers the calls it refuses
    /// before they reach anything (the phone's core's token).
    pub fn with_check(mut self, check: Check) -> LocalHandler {
        self.check = Some(check);
        self
    }

    /// Serves one call (`viewers`, then the service).
    pub async fn call<B>(&self, mut req: Request<B>) -> HttpResponse<LocalBody>
    where
        B: Body<Data = Bytes> + Send + 'static,
        B::Error: std::error::Error + Send + Sync + 'static,
    {
        if let Some(check) = &self.check {
            let (parts, body) = req.into_parts();
            if let Some(refused) = check(&parts) {
                return refused;
            }
            req = Request::from_parts(parts, body);
        }
        let mut held: Vec<Box<dyn Send + Sync>> = Vec::new();
        let header = |name: &str| req.headers().get(name).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned());
        if let Some(pid) = header(APP_HEADER).and_then(|v| v.parse::<i32>().ok()) {
            held.push(Box::new(Resident(aide_sys::resident::set_app(pid))));
        }
        if header(VIEWER_HEADER).is_some_and(|v| !v.is_empty()) {
            held.push(Box::new(Resident(aide_sys::resident::viewing())));
            held.push(Box::new(window_viewing()));
            req.extensions_mut().insert(Viewer);
        }
        let res = match self.svc.clone().call(req).await {
            Ok(r) => r,
            Err(e) => match e {},
        };
        res.map(|b| LocalBody { inner: Inner::Rpc(Box::pin(b)), _held: held })
    }
}

// ---------------------------------------------------------------------
// The service.

/// `localService` serves the current profile.
#[derive(Clone)]
pub(crate) struct LocalSvc {
    pub(crate) d: Arc<Device>,
}

impl LocalSvc {
    fn o(&self) -> Arc<Owner> {
        self.d.owner()
    }

    /// Every profile's screens look again.
    fn kick(&self) {
        let profiles: Vec<Arc<Owner>> = self.d.inner.lock().unwrap().profiles.values().cloned().collect();
        for o in profiles {
            o.rep.kick();
        }
    }

    /// `onlyMachine`: this machine in process when the device is only a
    /// machine; None when it is not one.
    fn only(&self) -> Result<Option<Arc<dyn LocalMachine>>> {
        self.o().only_machine().transpose()
    }
}

/// A setting, as an admin command carries it.
fn setting(c: impl Into<Command>) -> AdminCommand {
    AdminCommand { command: Some(c.into()), ..Default::default() }
}

fn invalid(msg: &str) -> Error {
    Error::new(ErrorCode::InvalidArgument, msg)
}

/// `errRemoteDesktop` answers the remote desktop's calls, which the
/// protocol keeps.
fn err_remote_desktop() -> Error {
    Error::new(ErrorCode::Unimplemented, "remote desktop was removed")
}

/// `sessionResponse`.
fn session_response(s: Result<sv1::Session>) -> Result<lv1::SessionResponse> {
    Ok(lv1::SessionResponse { session: MessageField::some(s?), ..Default::default() })
}

/// The unary calls: `name(Request) -> Response |svc, req| body`, the body
/// a `Result` of the response. A call that may change something goes on to
/// its end though the app goes away (its window closed, the phone
/// suspended), so nothing is left half done; then the screens look again
/// (`kickAfterWrites`). A read ends with its caller.
macro_rules! unary {
    ($($name:ident($req:ty) -> $resp:ty |$s:ident, $r:ident| $body:expr;)*) => {
        $(
            async fn $name(&self, _ctx: RequestContext, req: ServiceRequest<'_, $req>) -> ServiceResult<$resp> {
                #[allow(unused_variables)]
                let ($s, $r) = (self.clone(), req.to_owned_message());
                let run = async move {
                    let out: Result<$resp> = $body;
                    Response::ok(out?)
                };
                if !writes(stringify!($name)) {
                    return run.await;
                }
                let me = self.clone();
                outlives(async move {
                    let res = run.await;
                    me.kick();
                    res
                })
                .await
            }
        )*
    };
}

/// The RPCs #270 retired: Unimplemented, the owner untouched.
macro_rules! retired {
    ($($name:ident($req:ty) -> $resp:ty = $go:literal;)*) => {
        $(
            async fn $name(&self, _ctx: RequestContext, _req: ServiceRequest<'_, $req>) -> ServiceResult<$resp> {
                Err(retired_rpc($go))
            }
        )*
    };
}

impl LocalSvc {
    async fn list_machines_now(&self) -> Result<Vec<lv1::Machine>> {
        let o = self.o();
        if let Some(m) = self.only()? {
            return Ok(o.only_machine_list(m.as_ref()));
        }
        let mut machines = o.machines().await?;
        o.machine_status(&mut machines);
        Ok(machines)
    }

    async fn list_clients_now(&self) -> Result<Vec<lv1::Client>> {
        if let Some(m) = self.only()? {
            return Ok(only_machine_clients(m.as_ref()));
        }
        self.o().list_clients().await
    }

    async fn list_projects_now(&self, machine_id: &str) -> Result<lv1::ListProjectsResponse> {
        if let Some(m) = self.only()? {
            only_this_machine(m.as_ref(), machine_id)?;
            return only_machine_projects(m.as_ref()).await;
        }
        self.o().list_projects(machine_id).await
    }

    async fn list_sessions_now(&self, req: lv1::ListSessionsRequest) -> Result<lv1::ListSessionsResponse> {
        if let Some(m) = self.only()? {
            let res = m
                .list_sessions(sv1::ListSessionsRequest {
                    limit: req.limit,
                    before: req.before,
                    view: req.view,
                    ..Default::default()
                })
                .await?;
            return Ok(lv1::ListSessionsResponse { sessions: res.sessions, next: res.next, ..Default::default() });
        }
        self.o().list_sessions(req).await
    }

    /// `GetDiagnostics`.
    fn diagnostics(&self) -> String {
        let o = self.o();
        let st = o.status();
        let role = if st.machine_only {
            "machine only"
        } else if st.initialized {
            "device"
        } else {
            "not set up"
        };
        let mut text = format!("this device  {role}, owner {}\n", st.owner_id);
        let m = match o.only_machine() {
            Some(m) => m.map(Some),
            None => Ok(o.local()),
        };
        match m {
            Err(e) => text += &format!("its machine  not running: {}\n", crate::go_text(&e)),
            Ok(None) => text += "its machine  none: it shares no coding agents\n",
            Ok(Some(m)) => text += &m.diagnostics(),
        }
        text
    }
}

/// `Screen`: what Watch shows, as the calls answer it.
impl Screen for LocalSvc {
    fn owner(&self) -> Arc<Owner> {
        self.o()
    }

    fn list_machines(&self) -> BoxFuture<'_, Result<Vec<lv1::Machine>>> {
        Box::pin(self.list_machines_now())
    }

    fn list_clients(&self) -> BoxFuture<'_, Result<Vec<lv1::Client>>> {
        Box::pin(self.list_clients_now())
    }

    fn list_projects(&self) -> BoxFuture<'_, Result<Vec<lv1::Project>>> {
        Box::pin(async { Ok(self.list_projects_now("").await?.projects) })
    }

    fn list_devices(&self) -> BoxFuture<'_, Result<Vec<lv1::Device>>> {
        Box::pin(async { self.o().list_devices().await })
    }

    fn list_sessions(&self, req: lv1::ListSessionsRequest) -> BoxFuture<'_, Result<lv1::ListSessionsResponse>> {
        Box::pin(self.list_sessions_now(req))
    }
}

/// An only-machine branch of a setting: `onlyMachineSettings`, or the
/// owner's call and `wrote` for its machine.
macro_rules! set {
    ($s:ident, $r:ident, $cmd:expr, $owner:expr) => {{
        let machine_id = $r.machine_id.clone();
        if let Some(m) = $s.only()? {
            only_machine_settings(m.as_ref(), &machine_id, setting($cmd)).await?;
        } else {
            let o = $s.o();
            let res = $owner(o.clone()).await;
            o.wrote(res.is_ok(), false, std::slice::from_ref(&machine_id)).await;
            res?;
        }
        Ok(Default::default())
    }};
}

/// An owner's change the relay keeps: the call, then `wrote`.
macro_rules! relay_write {
    ($s:ident, |$o:ident| $call:expr) => {{
        let $o = $s.o();
        let res = $call;
        $o.wrote(res.is_ok(), true, &[]).await;
        res
    }};
}

/// A call that goes to this machine when the device is only one, else to
/// the owner.
macro_rules! either {
    ($s:ident, |$m:ident| $only:expr, |$o:ident| $owner:expr) => {{
        match $s.only()? {
            Some($m) => $only,
            None => {
                let $o = $s.o();
                $owner
            }
        }
    }};
}

impl LocalService for LocalSvc {
    unary! {
        get_status(lv1::GetStatusRequest) -> lv1::GetStatusResponse |s, r| Ok(s.o().status());
        list_profiles(lv1::ListProfilesRequest) -> lv1::ListProfilesResponse |s, r| {
            Ok(lv1::ListProfilesResponse { profiles: s.d.list_profiles(), ..Default::default() })
        };
        switch_profile(lv1::SwitchProfileRequest) -> lv1::SwitchProfileResponse |s, r| {
            s.d.switch_profile(&r.id).await.map(|_| Default::default())
        };
        add_profile(lv1::AddProfileRequest) -> lv1::AddProfileResponse |s, r| {
            Ok(lv1::AddProfileResponse { id: s.d.add_profile().await?, ..Default::default() })
        };
        sign_out(lv1::SignOutRequest) -> lv1::SignOutResponse |s, r| s.d.sign_out().await.map(|_| Default::default());
        sign_in(lv1::SignInRequest) -> lv1::SignInResponse |s, r| s.d.sign_in(&r).await.map(|_| Default::default());
        setup(lv1::SetupRequest) -> lv1::SetupResponse |s, r| s.o().setup(&r).await;
        log_in(lv1::LogInRequest) -> lv1::LogInResponse |s, r| {
            let o = s.o();
            let owner = o.server_owner(&r.relay_url).await;
            if !owner.is_empty() {
                s.d.check_new_owner(&owner)?;
            }
            o.log_in(&r).await
        };
        get_login(lv1::GetLoginRequest) -> lv1::GetLoginResponse |s, r| s.o().get_login().await;
        set_login(lv1::SetLoginRequest) -> lv1::SetLoginResponse |s, r| relay_write!(s, |o| o.set_login(&r).await);
        list_devices(lv1::ListDevicesRequest) -> lv1::ListDevicesResponse |s, r| {
            Ok(lv1::ListDevicesResponse { devices: s.o().list_devices().await?, ..Default::default() })
        };
        remove_device(lv1::RemoveDeviceRequest) -> lv1::RemoveDeviceResponse |s, r| {
            relay_write!(s, |o| o.remove_device(&r.key_id, r.erase_her).await)
        };
        leave(lv1::LeaveRequest) -> lv1::LeaveResponse |s, r| s.d.leave().await.map(|_| Default::default());
        erase_everything(lv1::EraseEverythingRequest) -> lv1::EraseEverythingResponse |s, r| {
            Ok(lv1::EraseEverythingResponse { erase_id: s.d.erase_everything().await?, ..Default::default() })
        };
        erase_status(lv1::EraseStatusRequest) -> lv1::EraseStatusResponse |s, r| s.o().erase_status(&r.erase_id).await;
        finish_erase(lv1::FinishEraseRequest) -> lv1::FinishEraseResponse |s, r| {
            s.d.finish_erase().await.map(|_| Default::default())
        };
        set_local_machine(lv1::SetLocalMachineRequest) -> lv1::SetLocalMachineResponse |s, r| {
            let id = relay_write!(s, |o| o.set_local_machine(r.enabled, &r.machine_name).await)?;
            Ok(lv1::SetLocalMachineResponse { machine_id: id, ..Default::default() })
        };
        list_machines(lv1::ListMachinesRequest) -> lv1::ListMachinesResponse |s, r| {
            Ok(lv1::ListMachinesResponse { machines: s.list_machines_now().await?, ..Default::default() })
        };
        rename_machine(lv1::RenameMachineRequest) -> lv1::RenameMachineResponse |s, r| {
            if let Some(m) = s.only()? {
                let name = crate::machines::rename_to(&r.machine_name)?;
                only_machine_settings(m.as_ref(), &r.machine_id, setting(idv1::SetName { name, ..Default::default() }))
                    .await?;
                return Response::ok(Default::default());
            }
            let o = s.o();
            let res = o.rename_machine(&r.machine_id, &r.machine_name).await;
            o.wrote(res.is_ok(), true, std::slice::from_ref(&r.machine_id)).await;
            res.map(|_| Default::default())
        };
        set_machine_paused(lv1::SetMachinePausedRequest) -> lv1::SetMachinePausedResponse |s, r| {
            set!(s, r, idv1::SetPaused { paused: r.paused, ..Default::default() },
                |o: Arc<Owner>| async move { o.set_machine_paused(&r.machine_id, r.paused).await })
        };
        set_machine_keep_awake(lv1::SetMachineKeepAwakeRequest) -> lv1::SetMachineKeepAwakeResponse |s, r| {
            set!(s, r, idv1::SetKeepAwake { enabled: r.enabled, ..Default::default() },
                |o: Arc<Owner>| async move { o.set_machine_keep_awake(&r.machine_id, r.enabled).await })
        };
        set_agent_defaults(lv1::SetAgentDefaultsRequest) -> lv1::SetAgentDefaultsResponse |s, r| {
            let Some(d) = r.defaults.as_option().cloned() else { return Err(invalid("no defaults")) };
            set!(s, r, d.clone(), |o: Arc<Owner>| async move { o.set_agent_defaults(&r.machine_id, d).await })
        };
        check_agents(lv1::CheckAgentsRequest) -> lv1::CheckAgentsResponse |s, r| {
            let o = s.o();
            if !r.machine_id.is_empty() && o.local().is_none_or(|l| l.machine_id() != r.machine_id) {
                o.recheck_agents(&r.machine_id, r.rescan_hidden, &r.agent).await?;
                return Response::ok(Default::default());
            }
            let m = match s.only()? {
                Some(m) => m,
                None => o.local().ok_or_else(|| {
                    Error::new(ErrorCode::FailedPrecondition, "this computer shares no coding agents")
                })?,
            };
            if !r.agent.trim().is_empty() {
                m.check_agents_sync(r.rescan_hidden, &r.agent).await?;
            } else if r.rescan_hidden {
                m.rescan_agents();
            } else {
                m.check_agents(r.on_purpose);
            }
            Ok(Default::default())
        };
        set_agent_category(lv1::SetAgentCategoryRequest) -> lv1::SetAgentCategoryResponse |s, r| {
            if r.agent.is_empty() {
                return Err(invalid("which coding agent?"));
            }
            let c = idv1::SetAgentCategory { agent: r.agent.clone(), category: r.category.clone(), ..Default::default() };
            set!(s, r, c, |o: Arc<Owner>| async move { o.set_agent_category(&r.machine_id, &r.agent, &r.category).await })
        };
        set_agent_client_name(lv1::SetAgentClientNameRequest) -> lv1::SetAgentClientNameResponse |s, r| {
            if r.agent.is_empty() {
                return Err(invalid("which coding agent?"));
            }
            let c = idv1::SetAgentClientName {
                agent: r.agent.clone(),
                client_name: r.client_name.clone(),
                ..Default::default()
            };
            set!(s, r, c,
                |o: Arc<Owner>| async move { o.set_agent_client_name(&r.machine_id, &r.agent, &r.client_name).await })
        };
        set_agent_quota_warmup(lv1::SetAgentQuotaWarmupRequest) -> lv1::SetAgentQuotaWarmupResponse |s, r| {
            if r.agent.is_empty() {
                return Err(invalid("which coding agent?"));
            }
            let w = idv1::SetAgentQuotaWarmup {
                agent: r.agent.clone(),
                enabled: r.enabled,
                on_reset: r.on_reset,
                daily_times: r.daily_times.clone(),
                ..Default::default()
            };
            set!(s, r, w.clone(), |o: Arc<Owner>| async move { o.set_agent_quota_warmup(&r.machine_id, w).await })
        };
        set_agent_kickoff_pack(lv1::SetAgentKickoffPackRequest) -> lv1::SetAgentKickoffPackResponse |s, r| {
            if r.agent.is_empty() {
                return Err(invalid("which coding agent?"));
            }
            let c = idv1::SetAgentKickoffPack { agent: r.agent.clone(), enabled: r.enabled, ..Default::default() };
            set!(s, r, c,
                |o: Arc<Owner>| async move { o.set_agent_kickoff_pack(&r.machine_id, &r.agent, r.enabled).await })
        };
        set_agent_paused(lv1::SetAgentPausedRequest) -> lv1::SetAgentPausedResponse |s, r| {
            if r.agent.is_empty() {
                return Err(invalid("which coding agent?"));
            }
            if !r.paused && r.resume_at.is_set() {
                return Err(invalid("resume_at goes with paused"));
            }
            let c = idv1::SetAgentPaused {
                agent: r.agent.clone(),
                paused: r.paused,
                resume_at: r.resume_at.clone(),
                ..Default::default()
            };
            set!(s, r, c, |o: Arc<Owner>| async move {
                o.set_agent_paused(&r.machine_id, &r.agent, r.paused, r.resume_at.as_option().cloned()).await
            })
        };
        set_agent_hidden(lv1::SetAgentHiddenRequest) -> lv1::SetAgentHiddenResponse |s, r| {
            if r.agent.is_empty() {
                return Err(invalid("which coding agent?"));
            }
            let c = idv1::SetAgentHidden { agent: r.agent.clone(), hidden: r.hidden, ..Default::default() };
            set!(s, r, c, |o: Arc<Owner>| async move { o.set_agent_hidden(&r.machine_id, &r.agent, r.hidden).await })
        };
        list_machine_repos(lv1::ListMachineReposRequest) -> lv1::ListMachineReposResponse |s, r| {
            Ok(lv1::ListMachineReposResponse { repos: s.o().machine_repos(&r.machine_id).await?, ..Default::default() })
        };
        list_machine_folders(lv1::ListMachineFoldersRequest) -> mv1::ListFoldersResponse |s, r| {
            s.o().machine_folders(&r.machine_id, &r.path, r.hidden).await
        };
        start_machine_agent_login(lv1::StartMachineAgentLoginRequest) -> mv1::StartAgentLoginResponse |s, r| {
            let ask = mv1::StartAgentLoginRequest {
                agent: r.agent.clone(),
                cancel: r.cancel,
                code: r.code.clone(),
                account: r.account.clone(),
                relogin: r.relogin,
                ..Default::default()
            };
            s.o().start_machine_agent_login(&r.machine_id, ask).await
        };
        change_machine_agent_account(lv1::ChangeMachineAgentAccountRequest) -> mv1::ChangeAgentAccountResponse |s, r| {
            let Some(change) = r.change.as_option().cloned() else { return Err(invalid("no change asked")) };
            either!(s, |m| m.change_agent_account(change).await,
                |o| o.change_machine_agent_account(&r.machine_id, change).await)
        };
        test_machine_agent(lv1::TestMachineAgentRequest) -> mv1::TestAgentResponse |s, r| {
            while_called(s.o().test_machine_agent(&r.machine_id, &r.agent)).await
        };
        list_machine_custom_agents(lv1::ListMachineCustomAgentsRequest) -> mv1::ListCustomAgentsResponse |s, r| {
            s.o().machine_custom_agents(&r.machine_id).await
        };
        save_machine_custom_agent(lv1::SaveMachineCustomAgentRequest) -> mv1::SaveCustomAgentResponse |s, r| {
            let a = r.agent.as_option().cloned().unwrap_or_default();
            s.o().save_machine_custom_agent(&r.machine_id, a).await.map(|_| Default::default())
        };
        remove_machine_custom_agent(lv1::RemoveMachineCustomAgentRequest) -> mv1::RemoveCustomAgentResponse |s, r| {
            s.o().remove_machine_custom_agent(&r.machine_id, &r.name).await.map(|_| Default::default())
        };
        test_machine_custom_agent(lv1::TestMachineCustomAgentRequest) -> mv1::TestCustomAgentResponse |s, r| {
            let a = r.agent.as_option().cloned().unwrap_or_default();
            while_called(s.o().test_machine_custom_agent(&r.machine_id, a)).await
        };
        list_machine_acp_registry(lv1::ListMachineACPRegistryRequest) -> mv1::ListACPRegistryResponse |s, r| {
            s.o().machine_acp_registry(&r.machine_id, r.refresh).await
        };
        install_machine_acp_registry_agent(lv1::InstallMachineACPRegistryAgentRequest)
            -> mv1::InstallACPRegistryAgentResponse |s, r| {
            s.o().install_machine_acp_registry_agent(&r.machine_id, &r.registry_id, &r.name).await
        };
        update_machine_agent(lv1::UpdateMachineAgentRequest) -> mv1::UpdateAgentResponse |s, r| {
            s.o().update_machine_agent(&r.machine_id, &r.name).await
        };
        update_machine(lv1::UpdateMachineRequest) -> mv1::UpdateMachineResponse |s, r| {
            s.o().update_machine(&r.machine_id, r.now).await
        };
        list_continue_targets(lv1::ListContinueTargetsRequest) -> lv1::ListContinueTargetsResponse |s, r| {
            s.o().list_continue_targets(&r.session_id).await
        };
        list_exec_log(lv1::ListExecLogRequest) -> lv1::ListExecLogResponse |s, r| s.o().list_exec_log(&r.machine_id).await;
        list_dsh_sessions(lv1::ListDSHSessionsRequest) -> lv1::ListDSHSessionsResponse |s, r| {
            either!(s, |m| {
                let res = m.list_dsh_sessions(Default::default()).await?;
                let info = m.info();
                let mut out = lv1::ListDSHSessionsResponse {
                    sessions: crate::features::dsh_entries(&res, &info.machine_id, &info.machine_name, SystemTime::now()),
                    ..Default::default()
                };
                if res.bridge.is_set() || !res.dsh_home.is_empty() {
                    out.bridges = vec![lv1::DSHBridgeEntry {
                        machine_id: info.machine_id.clone(),
                        bridge: res.bridge.clone(),
                        dsh_home: res.dsh_home.clone(),
                        ..Default::default()
                    }];
                }
                Ok(out)
            }, |o| o.list_dsh_sessions(&r.machine_id).await)
        };
        list_claude_sessions(lv1::ListClaudeSessionsRequest) -> lv1::ListClaudeSessionsResponse |s, r| {
            either!(s, |m| {
                let res = m.list_claude_sessions(Default::default()).await?;
                let info = m.info();
                let now = ts(SystemTime::now());
                Ok(lv1::ListClaudeSessionsResponse {
                    indexes: vec![lv1::ClaudeIndexEntry {
                        machine_id: info.machine_id.clone(),
                        indexes: res.indexes,
                        ..Default::default()
                    }],
                    sessions: res
                        .sessions
                        .into_iter()
                        .map(|x| lv1::ClaudeSessionEntry {
                            machine_id: info.machine_id.clone(),
                            machine_name: info.machine_name.clone(),
                            session: MessageField::some(x),
                            read_at: MessageField::some(now.clone()),
                            ..Default::default()
                        })
                        .collect(),
                    ..Default::default()
                })
            }, |o| o.list_claude_sessions(&r.machine_id).await)
        };
        list_antigravity_sessions(lv1::ListAntigravitySessionsRequest) -> lv1::ListAntigravitySessionsResponse |s, r| {
            either!(s, |m| {
                let res = m.list_antigravity_sessions(Default::default()).await?;
                let info = m.info();
                Ok(lv1::ListAntigravitySessionsResponse {
                    folders: vec![lv1::AntigravityFolderEntry {
                        machine_id: info.machine_id.clone(),
                        folder: res.folder,
                        ..Default::default()
                    }],
                    sessions: res
                        .sessions
                        .into_iter()
                        .map(|x| lv1::AntigravitySessionEntry {
                            machine_id: info.machine_id.clone(),
                            machine_name: info.machine_name.clone(),
                            session: MessageField::some(x),
                            ..Default::default()
                        })
                        .collect(),
                    ..Default::default()
                })
            }, |o| o.list_antigravity_sessions(&r.machine_id).await)
        };
        read_antigravity_session(lv1::ReadAntigravitySessionRequest) -> mv1::ReadAntigravitySessionResponse |s, r| {
            either!(s, |m| {
                m.read_antigravity_session(mv1::ReadAntigravitySessionRequest {
                    session_id: r.session_id.clone(),
                    after_seq: r.after_seq,
                    before_seq: r.before_seq,
                    limit: r.limit,
                    view: r.view,
                    ..Default::default()
                })
                .await
            }, |o| o.read_antigravity_session(&r).await)
        };
        search_antigravity_sessions(lv1::SearchAntigravitySessionsRequest) -> lv1::SearchAntigravitySessionsResponse |s, r| {
            either!(s, |m| {
                only_this_machine(m.as_ref(), &r.machine_id)?;
                let res = m
                    .search_antigravity_sessions(mv1::SearchAntigravitySessionsRequest {
                        query: r.query.clone(),
                        scope: r.scope.clone(),
                        limit: r.limit,
                        ..Default::default()
                    })
                    .await?;
                let info = m.info();
                Ok(lv1::SearchAntigravitySessionsResponse {
                    hits: res
                        .hits
                        .into_iter()
                        .map(|h| lv1::AntigravitySearchHitEntry {
                            machine_id: info.machine_id.clone(),
                            machine_name: info.machine_name.clone(),
                            hit: MessageField::some(h),
                            ..Default::default()
                        })
                        .collect(),
                    ..Default::default()
                })
            }, |o| o.search_antigravity_sessions(&r).await)
        };
        list_automations(lv1::ListAutomationsRequest) -> lv1::ListAutomationsResponse |s, r| {
            either!(s, |m| {
                let res = m.list_automations(Default::default()).await?;
                let info = m.info();
                Ok(lv1::ListAutomationsResponse {
                    zones: vec![lv1::AutomationZone {
                        machine_id: info.machine_id.clone(),
                        time_zone: res.time_zone,
                        utc_offset_seconds: res.utc_offset_seconds,
                        ..Default::default()
                    }],
                    automations: res
                        .automations
                        .into_iter()
                        .map(|a| lv1::AutomationEntry {
                            machine_id: info.machine_id.clone(),
                            machine_name: info.machine_name.clone(),
                            automation: MessageField::some(a),
                            ..Default::default()
                        })
                        .collect(),
                    ..Default::default()
                })
            }, |o| o.list_automations(&r.machine_id).await)
        };
        save_automation(lv1::SaveAutomationRequest) -> mv1::SaveAutomationResponse |s, r| {
            either!(s, |m| {
                m.save_automation(mv1::SaveAutomationRequest { automation: r.automation.clone(), ..Default::default() })
                    .await
            }, |o| o.save_automation(&r).await)
        };
        delete_automation(lv1::DeleteAutomationRequest) -> mv1::DeleteAutomationResponse |s, r| {
            either!(s, |m| {
                m.delete_automation(mv1::DeleteAutomationRequest {
                    automation_id: r.automation_id.clone(),
                    ..Default::default()
                })
                .await
            }, |o| o.delete_automation(&r).await)
        };
        run_automation(lv1::RunAutomationRequest) -> mv1::RunAutomationResponse |s, r| {
            either!(s, |m| {
                m.run_automation(mv1::RunAutomationRequest { automation_id: r.automation_id.clone(), ..Default::default() })
                    .await
            }, |o| o.run_automation(&r).await)
        };
        list_automation_runs(lv1::ListAutomationRunsRequest) -> mv1::ListAutomationRunsResponse |s, r| {
            either!(s, |m| {
                m.list_automation_runs(mv1::ListAutomationRunsRequest {
                    automation_id: r.automation_id.clone(),
                    ..Default::default()
                })
                .await
            }, |o| o.list_automation_runs(&r).await)
        };
        list_held_messages(lv1::ListHeldMessagesRequest) -> lv1::ListHeldMessagesResponse |s, r| {
            either!(s, |m| {
                let info = m.info();
                Ok(lv1::ListHeldMessagesResponse {
                    messages: m
                        .held_messages()?
                        .messages
                        .into_iter()
                        .map(|h| lv1::HeldMessageEntry {
                            machine_id: info.machine_id.clone(),
                            machine_name: info.machine_name.clone(),
                            message: MessageField::some(h),
                            ..Default::default()
                        })
                        .collect(),
                    ..Default::default()
                })
            }, |o| o.list_held_messages().await)
        };
        release_held_message(lv1::ReleaseHeldMessageRequest) -> mv1::ReleaseHeldMessageResponse |s, r| {
            either!(s, |m| m.release_held_message(&r.message_id, r.release).await,
                |o| o.release_held_message(&r).await)?;
            Ok(Default::default())
        };
        read_claude_session(lv1::ReadClaudeSessionRequest) -> mv1::ReadClaudeSessionResponse |s, r| {
            either!(s, |m| {
                m.read_claude_session(mv1::ReadClaudeSessionRequest {
                    session_id: r.session_id.clone(),
                    after_seq: r.after_seq,
                    before_seq: r.before_seq,
                    limit: r.limit,
                    view: r.view,
                    ..Default::default()
                })
                .await
            }, |o| o.read_claude_session(&r).await)
        };
        continue_claude_session(lv1::ContinueClaudeSessionRequest) -> mv1::ContinueClaudeSessionResponse |s, r| {
            either!(s, |m| {
                m.continue_claude_session(mv1::ContinueClaudeSessionRequest {
                    session_id: r.session_id.clone(),
                    prompt: r.prompt.clone(),
                    project_id: r.project_id.clone(),
                    idempotency_key: r.idempotency_key.clone(),
                    ..Default::default()
                })
                .await
            }, |o| o.continue_claude_session(&r).await)
        };
        read_dsh_session(lv1::ReadDSHSessionRequest) -> mv1::ReadDSHSessionResponse |s, r| {
            either!(s, |m| m.read_dsh_session(crate::features::dsh_read(&r)).await, |o| o.read_dsh_session(&r).await)
        };
        set_dsh_takeover(lv1::SetDSHTakeoverRequest) -> mv1::SetDSHTakeoverResponse |s, r| {
            either!(s, |m| {
                m.set_dsh_takeover(mv1::SetDSHTakeoverRequest { session_id: r.session_id.clone(), on: r.on, ..Default::default() })
                    .await
            }, |o| o.set_dsh_takeover(&r).await)
        };
        send_dsh_message(lv1::SendDSHMessageRequest) -> mv1::SendDSHMessageResponse |s, r| {
            either!(s, |m| m.send_dsh_message(crate::features::dsh_send(&r)).await, |o| o.send_dsh_message(&r).await)
        };
        interrupt_dsh_session(lv1::InterruptDSHSessionRequest) -> mv1::InterruptDSHSessionResponse |s, r| {
            either!(s, |m| {
                m.interrupt_dsh_session(mv1::InterruptDSHSessionRequest {
                    session_id: r.session_id.clone(),
                    ..Default::default()
                })
                .await
            }, |o| o.interrupt_dsh_session(&r).await)
        };
        dsh_session_queue(lv1::DSHSessionQueueRequest) -> mv1::DSHSessionQueueResponse |s, r| {
            either!(s, |m| {
                m.dsh_session_queue(mv1::DSHSessionQueueRequest { session_id: r.session_id.clone(), ..Default::default() })
                    .await
            }, |o| o.dsh_session_queue(&r).await)
        };
        update_dsh_queue(lv1::UpdateDSHQueueRequest) -> mv1::DSHSessionQueueResponse |s, r| {
            either!(s, |m| m.update_dsh_queue(crate::features::dsh_queue_update(&r)).await, |o| o.update_dsh_queue(&r).await)
        };
        dsh_session_options(lv1::DSHSessionOptionsRequest) -> mv1::DSHSessionOptionsResponse |s, r| {
            either!(s, |m| {
                m.dsh_session_options(mv1::DSHSessionOptionsRequest { session_id: r.session_id.clone(), ..Default::default() })
                    .await
            }, |o| o.dsh_session_options(&r).await)
        };
        prepare_dsh_bridge(lv1::PrepareDSHBridgeRequest) -> mv1::PrepareDSHBridgeResponse |s, r| {
            either!(s, |m| m.prepare_dsh_bridge(Default::default()).await, |o| o.prepare_dsh_bridge(&r).await)
        };
        install_dsh_bridge(lv1::InstallDSHBridgeRequest) -> mv1::InstallDSHBridgeResponse |s, r| {
            either!(s, |m| m.install_dsh_bridge(Default::default()).await, |o| o.install_dsh_bridge(&r).await)
        };
        open_direct_room(lv1::OpenDirectRoomRequest) -> lv1::OpenDirectRoomResponse |s, r| s.o().open_direct_room(&r).await;
        list_room_messages(lv1::ListRoomMessagesRequest) -> mv1::ListRoomMessagesResponse |s, r| {
            s.o().list_room_messages(&r).await
        };
        post_room_message(lv1::PostRoomMessageRequest) -> mv1::RoomMessage |s, r| s.o().post_room_message(&r).await;
        list_rooms(lv1::ListRoomsRequest) -> lv1::ListRoomsResponse |s, r| s.o().list_rooms().await;
        create_room(lv1::CreateRoomRequest) -> mv1::Room |s, r| s.o().create_room(&r).await;
        update_room(lv1::UpdateRoomRequest) -> mv1::Room |s, r| s.o().update_room(&r).await;
        stop_room(lv1::RoomRef) -> mv1::Room |s, r| s.o().stop_room(&r).await;
        mark_room_seen(lv1::RoomRef) -> mv1::Room |s, r| s.o().mark_room_seen(&r).await;
        check_room_members(mv1::CheckRoomMembersRequest) -> mv1::CheckRoomMembersResponse |s, r| {
            s.o().check_room_members(&r).await
        };
        list_room_waiting(lv1::ListRoomWaitingRequest) -> lv1::ListRoomWaitingResponse |s, r| {
            s.o().list_room_waiting(&r.machine_id).await
        };
        delete_room(lv1::RoomRef) -> mv1::DeleteRoomResponse |s, r| s.o().delete_room(&r).await;
        delete_room_message(lv1::RoomMessageRef) -> mv1::DeleteRoomMessageResponse |s, r| {
            s.o().delete_room_message(&r).await
        };
        list_hooks(lv1::ListHooksRequest) -> mv1::ListHooksResponse |s, r| s.o().list_hooks(r).await;
        create_hook(lv1::CreateHookRequest) -> mv1::HookSecret |s, r| s.o().create_hook(r).await;
        renew_hook_secret(lv1::HookRef) -> mv1::HookSecret |s, r| s.o().renew_hook_secret(r).await;
        delete_hook(lv1::HookRef) -> mv1::DeleteHookResponse |s, r| s.o().delete_hook(r).await;
        test_hook(lv1::HookRef) -> mv1::TestHookResult |s, r| s.o().test_hook(r).await;
        get_diagnostics(lv1::GetDiagnosticsRequest) -> lv1::GetDiagnosticsResponse |s, r| {
            Ok(lv1::GetDiagnosticsResponse { text: s.diagnostics(), ..Default::default() })
        };
        stop_screen(lv1::StopScreenRequest) -> lv1::StopScreenResponse |s, r| Err(err_remote_desktop());
        remove_machine(lv1::RemoveMachineRequest) -> lv1::RemoveMachineResponse |s, r| {
            relay_write!(s, |o| o.remove_machine(&r.machine_id, r.erase_her).await).map(|_| Default::default())
        };
        list_projects(lv1::ListProjectsRequest) -> lv1::ListProjectsResponse |s, r| s.list_projects_now(&r.machine_id).await;
        add_project(lv1::AddProjectRequest) -> lv1::AddProjectResponse |s, r| {
            if let Some(m) = s.only()? {
                only_this_machine(m.as_ref(), &r.machine_id)?;
                let msg = m
                    .apply_settings(setting(idv1::AddProject {
                        project_id: r.project_id.clone(),
                        path: r.path.clone(),
                        default_base_ref: r.default_base_ref.clone(),
                        workspace: r.workspace,
                        description: r.description.clone(),
                        agents: r.agents.clone(),
                        ..Default::default()
                    }))
                    .await?;
                let folder = crate::projectmerge::folder_is_project(&msg).map(str::to_string);
                let mut id = folder.clone().unwrap_or_else(|| r.project_id.clone());
                if let Ok(res) = m.list_projects().await
                    && folder.is_none()
                {
                    id = crate::projects::added_project(&res, &r.project_id, &r.path);
                }
                return Response::ok(lv1::AddProjectResponse { project_id: id, ..Default::default() });
            }
            let o = s.o();
            let res = o.add_project(&r).await;
            o.wrote(res.is_ok(), false, std::slice::from_ref(&r.machine_id)).await;
            Ok(lv1::AddProjectResponse { project_id: res?, ..Default::default() })
        };
        rename_project(lv1::RenameProjectRequest) -> lv1::RenameProjectResponse |s, r| {
            if r.project_id.is_empty() {
                return Err(invalid("which project?"));
            }
            let c = idv1::SetProjectName { project_id: r.project_id.clone(), name: r.name.clone(), ..Default::default() };
            set!(s, r, c, |o: Arc<Owner>| async move { o.rename_project(&r).await })
        };
        set_project_permission(lv1::SetProjectPermissionRequest) -> lv1::SetProjectPermissionResponse |s, r| {
            if r.project_id.is_empty() {
                return Err(invalid("which project?"));
            }
            let c = idv1::SetProjectPermission {
                project_id: r.project_id.clone(),
                dsh_preset: r.dsh_preset.clone(),
                ..Default::default()
            };
            set!(s, r, c, |o: Arc<Owner>| async move { o.set_project_permission(&r).await })
        };
        set_project_auto_allow(lv1::SetProjectAutoAllowRequest) -> lv1::SetProjectAutoAllowResponse |s, r| {
            if r.project_id.is_empty() {
                return Err(invalid("which project?"));
            }
            let c = idv1::SetProjectAutoAllow {
                project_id: r.project_id.clone(),
                acp_auto_allow: r.acp_auto_allow.clone(),
                ..Default::default()
            };
            set!(s, r, c, |o: Arc<Owner>| async move { o.set_project_auto_allow(&r).await })
        };
        get_project_ignore(lv1::GetProjectIgnoreRequest) -> mv1::GetProjectIgnoreResponse |s, r| {
            if r.project_id.is_empty() {
                return Err(invalid("which project?"));
            }
            either!(s, |m| {
                only_this_machine(m.as_ref(), &r.machine_id)?;
                m.get_project_ignore(&r.project_id)
            }, |o| o.get_project_ignore(&r).await)
        };
        set_project_ignore(lv1::SetProjectIgnoreRequest) -> mv1::SetProjectIgnoreResponse |s, r| {
            if r.project_id.is_empty() {
                return Err(invalid("which project?"));
            }
            either!(s, |m| {
                only_this_machine(m.as_ref(), &r.machine_id)?;
                m.set_project_ignore(&r.project_id, &r.content)
            }, |o| {
                let res = o.set_project_ignore(&r).await;
                o.wrote(res.is_ok(), false, std::slice::from_ref(&r.machine_id)).await;
                res
            })
        };
        merge_projects(lv1::MergeProjectsRequest) -> lv1::MergeProjectsResponse |s, r| {
            if r.keep_project_id.is_empty() || r.drop_project_ids.is_empty() {
                return Err(invalid("which projects?"));
            }
            let c = idv1::MergeProjects {
                keep_project_id: r.keep_project_id.clone(),
                drop_project_ids: r.drop_project_ids.clone(),
                ..Default::default()
            };
            set!(s, r, c, |o: Arc<Owner>| async move { o.merge_projects(&r).await })
        };
        remove_project(lv1::RemoveProjectRequest) -> lv1::RemoveProjectResponse |s, r| {
            let c = idv1::RemoveProject { project_id: r.project_id.clone(), ..Default::default() };
            set!(s, r, c, |o: Arc<Owner>| async move { o.remove_project(&r.machine_id, &r.project_id).await })
        };
        list_clients(lv1::ListClientsRequest) -> lv1::ListClientsResponse |s, r| {
            Ok(lv1::ListClientsResponse { clients: s.list_clients_now().await?, ..Default::default() })
        };
        update_client(lv1::UpdateClientRequest) -> lv1::UpdateClientResponse |s, r| {
            let Some(spec) = r.spec.as_option() else { return Err(invalid("missing spec")) };
            let (v, acks) = relay_write!(s, |o| o.update_client(&r.grant_id, spec).await)?;
            Ok(lv1::UpdateClientResponse { grant_version: v, acks, ..Default::default() })
        };
        rename_client(lv1::RenameClientRequest) -> lv1::RenameClientResponse |s, r| {
            let v = relay_write!(s, |o| o.rename_client(&r.grant_id, &r.label, r.icon.as_deref(), &r.image).await)?;
            Ok(lv1::RenameClientResponse { grant_version: v, ..Default::default() })
        };
        set_client_category(lv1::SetClientCategoryRequest) -> lv1::SetClientCategoryResponse |s, r| {
            let v = relay_write!(s, |o| o.set_client_category(&r.grant_id, &r.category, &r.machine_id).await)?;
            Ok(lv1::SetClientCategoryResponse { grant_version: v, ..Default::default() })
        };
        revoke_client(lv1::RevokeClientRequest) -> lv1::RevokeClientResponse |s, r| {
            let acks = relay_write!(s, |o| o.revoke_client(&r.grant_id).await)?;
            Ok(lv1::RevokeClientResponse { acks, ..Default::default() })
        };
        issue_local_client_grant(lv1::IssueLocalClientGrantRequest) -> lv1::IssueLocalClientGrantResponse |s, r| {
            relay_write!(s, |o| o.issue_local_client(&r.public_key, &r.label).await)
        };
        get_local_cli(lv1::GetLocalCLIRequest) -> lv1::LocalCLI |s, r| Ok(s.d.local_cli().await);
        log_in_local_cli(lv1::LogInLocalCLIRequest) -> lv1::LocalCLI |s, r| s.d.log_in_local_cli(&r.label).await;
        log_out_local_cli(lv1::LogOutLocalCLIRequest) -> lv1::LocalCLI |s, r| s.d.log_out_local_cli().await;
        list_wakes(lv1::ListWakesRequest) -> lv1::ListWakesResponse |s, r| s.o().list_wakes(&r).await;
        set_wake(lv1::SetWakeRequest) -> lv1::SetWakeResponse |s, r| s.o().set_wake(&r).await;
        check_wake(lv1::CheckWakeRequest) -> lv1::CheckWakeResponse |s, r| s.o().check_wake(&r).await;
        clear_wake(lv1::ClearWakeRequest) -> lv1::ClearWakeResponse |s, r| s.o().clear_wake(&r).await;
        open_wake_link(lv1::OpenWakeLinkRequest) -> lv1::OpenWakeLinkResponse |s, r| s.o().open_wake_link(&r).await;
        list_wake_requests(lv1::ListWakeRequestsRequest) -> lv1::ListWakeRequestsResponse |s, r| {
            s.o().list_wake_requests().await
        };
        list_personas(lv1::ListPersonasRequest) -> lv1::ListPersonasResponse |s, r| s.o().list_personas().await;
        save_persona(lv1::SavePersonaRequest) -> lv1::SavePersonaResponse |s, r| s.o().save_persona(&r).await;
        delete_persona(lv1::DeletePersonaRequest) -> lv1::DeletePersonaResponse |s, r| s.o().delete_persona(&r).await;
        talk_to_persona(lv1::TalkToPersonaRequest) -> lv1::TalkToPersonaResponse |s, r| s.o().talk_to_persona(&r).await;
        list_sessions(lv1::ListSessionsRequest) -> lv1::ListSessionsResponse |s, r| s.list_sessions_now(r).await;
        query_work(lv1::QueryWorkRequest) -> lv1::QueryWorkResponse |s, r| {
            either!(s, |m| crate::work::query_work_only(m.as_ref(), r).await, |o| o.query_work(r).await)
        };
        list_session_events(lv1::ListSessionEventsRequest) -> lv1::ListSessionEventsResponse |s, r| {
            let ask = sv1::ListEventsRequest {
                session_id: r.session_id.clone(),
                after_seq: r.after_seq,
                before_seq: r.before_seq,
                limit: r.limit,
                view: r.view,
                ..Default::default()
            };
            let res = either!(s, |m| m.list_events(ask).await, |o| o.list_session_events(ask).await)?;
            Ok(lv1::ListSessionEventsResponse {
                events: res.events,
                has_more_before: res.has_more_before,
                has_more_after: res.has_more_after,
                ..Default::default()
            })
        };
        set_session_mode(sv1::SetSessionModeRequest) -> lv1::SessionResponse |s, r| {
            session_response(either!(s, |m| m.set_session_mode(r).await, |o| o.set_session_mode(r).await))
        };
        set_session_model(sv1::SetSessionModelRequest) -> lv1::SessionResponse |s, r| {
            session_response(either!(s, |m| m.set_session_model(r).await, |o| o.set_session_model(r).await))
        };
        set_session_auto_allow(sv1::SetSessionAutoAllowRequest) -> lv1::SessionResponse |s, r| {
            session_response(either!(s, |m| m.set_session_auto_allow(r).await, |o| o.set_session_auto_allow(r).await))
        };
        rescue_session(lv1::RescueSessionRequest) -> lv1::SessionResponse |s, r| {
            let ask = sv1::RescueSessionRequest {
                session_id: r.session_id.clone(),
                prompt: r.prompt.clone(),
                model: r.model.clone(),
                idempotency_key: r.idempotency_key.clone(),
                title: r.title.clone(),
                ..Default::default()
            };
            session_response(either!(s, |m| m.rescue_session(ask).await, |o| o.rescue_session(ask).await))
        };
        warm_session_cache(sv1::WarmSessionCacheRequest) -> lv1::SessionResponse |s, r| {
            session_response(either!(s, |m| m.warm_session_cache(r).await, |o| o.warm_session_cache(r).await))
        };
        set_session_auto_warmup(sv1::SetSessionAutoWarmupRequest) -> lv1::SessionResponse |s, r| {
            session_response(either!(s, |m| m.set_session_auto_warmup(r).await, |o| o.set_session_auto_warmup(r).await))
        };
        get_session_stats(sv1::GetSessionStatsRequest) -> sv1::AntigravitySessionStats |s, r| {
            either!(s, |m| m.get_session_stats(r).await, |o| o.get_session_stats(&r.session_id).await)
        };
        read_attachment(sv1::ReadAttachmentRequest) -> sv1::ReadAttachmentResponse |s, r| {
            either!(s, |m| m.read_attachment(r).await, |o| o.read_attachment(r).await)
        };
        answer_question(lv1::AnswerQuestionRequest) -> lv1::AnswerQuestionResponse |s, r| {
            let answer = sv1::AnswerQuestionRequest {
                session_id: r.session_id.clone(),
                question_id: r.question_id.clone(),
                answers: r.answers.clone(),
                decline: r.decline,
                ..Default::default()
            };
            let sess = either!(s, |m| m.answer_question(answer).await, |o| o.answer_question(answer).await)?;
            Ok(lv1::AnswerQuestionResponse { session: MessageField::some(sess), ..Default::default() })
        };
        start_session(lv1::StartSessionRequest) -> lv1::SessionResponse |s, r| {
            let Some(start) = r.session.as_option().cloned() else { return Err(invalid("no session to start")) };
            session_response(either!(s, |m| m.start_session(start).await.map(|x| x.session.into_option().unwrap_or_default()),
                |o| o.start_session(&r.machine_id, start).await))
        };
        send_message(lv1::SendMessageRequest) -> lv1::SessionResponse |s, r| {
            let send = sv1::SendMessageRequest {
                session_id: r.session_id.clone(),
                text: r.text.clone(),
                attachments: r.attachments.clone(),
                client_message_id: r.client_message_id.clone(),
                client_seq: r.client_seq,
                mode: r.mode,
                ..Default::default()
            };
            session_response(either!(s, |m| m.send_message(send).await.map(|x| x.session.into_option().unwrap_or_default()),
                |o| o.send_message_with_request(send).await))
        };
        interrupt_session(lv1::InterruptSessionRequest) -> lv1::SessionResponse |s, r| {
            session_response(either!(s, |m| {
                m.interrupt_session(sv1::InterruptSessionRequest { session_id: r.session_id.clone(), ..Default::default() })
                    .await
            }, |o| o.interrupt_session(&r.session_id).await))
        };
        archive_session(lv1::ArchiveSessionRequest) -> lv1::SessionResponse |s, r| {
            session_response(either!(s, |m| {
                m.archive_session(sv1::ArchiveSessionRequest { session_id: r.session_id.clone(), ..Default::default() })
                    .await
            }, |o| o.archive_session(&r.session_id).await))
        };
        unarchive_session(lv1::UnarchiveSessionRequest) -> lv1::SessionResponse |s, r| {
            session_response(either!(s, |m| {
                m.unarchive_session(sv1::UnarchiveSessionRequest { session_id: r.session_id.clone(), ..Default::default() })
                    .await
            }, |o| o.unarchive_session(&r.session_id).await))
        };
        delete_session(lv1::DeleteSessionRequest) -> lv1::DeleteSessionResponse |s, r| {
            either!(s, |m| {
                m.delete_session(sv1::DeleteSessionRequest { session_id: r.session_id.clone(), ..Default::default() })
                    .await
                    .map(|_| ())
            }, |o| o.delete_session(&r.session_id).await)?;
            Ok(Default::default())
        };
        rename_session(lv1::RenameSessionRequest) -> lv1::SessionResponse |s, r| {
            session_response(either!(s, |m| {
                m.rename_session(sv1::RenameSessionRequest {
                    session_id: r.session_id.clone(),
                    title: r.title.clone(),
                    ..Default::default()
                })
                .await
            }, |o| o.rename_session(&r.session_id, &r.title).await))
        };
        mark_session_seen(sv1::MarkSessionSeenRequest) -> lv1::SessionResponse |s, r| {
            session_response(either!(s, |m| m.mark_session_seen(r).await, |o| o.mark_session_seen(r).await))
        };
        set_session_pinned(sv1::SetSessionPinnedRequest) -> lv1::SessionResponse |s, r| {
            session_response(either!(s, |m| m.set_session_pinned(r).await, |o| o.set_session_pinned(r).await))
        };
        set_interruption_dismissed(sv1::SetInterruptionDismissedRequest) -> lv1::SessionResponse |s, r| {
            session_response(either!(s, |m| m.set_interruption_dismissed(r).await,
                |o| o.set_interruption_dismissed(r).await))
        };
        set_session_later(sv1::SetSessionLaterRequest) -> lv1::SessionResponse |s, r| {
            session_response(either!(s, |m| m.set_session_later(r).await, |o| o.set_session_later(r).await))
        };
        set_session_draft(sv1::SetSessionDraftRequest) -> lv1::SessionResponse |s, r| {
            session_response(either!(s, |m| m.set_session_draft(r).await, |o| o.set_session_draft(r).await))
        };
        rollback_session(lv1::RollbackSessionRequest) -> lv1::SessionResponse |s, r| {
            let ask = sv1::RollbackSessionRequest {
                session_id: r.session_id.clone(),
                turn: r.turn,
                message_seq: r.message_seq,
                preview_token: r.preview_token.clone(),
                delete_new_files: r.delete_new_files,
                ..Default::default()
            };
            session_response(either!(s, |m| m.rollback_session(ask).await, |o| o.rollback_session(ask).await))
        };
        preview_session_rollback(sv1::PreviewRollbackRequest) -> sv1::RollbackPreview |s, r| {
            either!(s, |m| m.preview_rollback(r).await, |o| o.preview_session_rollback(r).await)
        };
        fork_session(lv1::ForkSessionRequest) -> lv1::SessionResponse |s, r| {
            let ask = sv1::ForkSessionRequest {
                session_id: r.session_id.clone(),
                turn: r.turn,
                prompt: r.prompt.clone(),
                idempotency_key: r.idempotency_key.clone(),
                title: r.title.clone(),
                share_workspace: r.share_workspace,
                ..Default::default()
            };
            session_response(either!(s, |m| m.fork_session(ask).await, |o| o.fork_session(ask).await))
        };
        start_side_chat(sv1::StartSideChatRequest) -> lv1::SessionResponse |s, r| {
            session_response(either!(s, |m| m.start_side_chat(r).await, |o| o.start_side_chat(r).await))
        };
        get_side_chat(sv1::GetSideChatRequest) -> sv1::GetSideChatResponse |s, r| {
            either!(s, |m| m.get_side_chat(r).await, |o| o.get_side_chat(r).await)
        };
        list_session_checkpoints(sv1::ListCheckpointsRequest) -> sv1::ListCheckpointsResponse |s, r| {
            either!(s, |m| m.list_checkpoints(r).await, |o| o.list_session_checkpoints(&r.session_id).await)
        };
        clear_session_checkpoints(sv1::ClearCheckpointsRequest) -> sv1::ClearCheckpointsResponse |s, r| {
            either!(s, |m| m.clear_checkpoints(r).await,
                |o| o.clear_session_checkpoints(&r.session_id, r.keep_latest).await)
        };
        get_diff(lv1::GetDiffRequest) -> sv1::GetDiffResponse |s, r| {
            let ask = sv1::GetDiffRequest {
                session_id: r.session_id.clone(),
                turn: r.turn,
                offset: r.offset,
                ..Default::default()
            };
            either!(s, |m| m.get_diff(ask).await, |o| o.get_diff(ask).await)
        };
        get_session_insights(sv1::GetSessionInsightsRequest) -> sv1::SessionInsights |s, r| {
            either!(s, |m| m.get_session_insights(r).await, |o| o.get_session_insights(&r.session_id).await)
        };
        get_session_pull_request(sv1::GetSessionPullRequestRequest) -> sv1::SessionPullRequest |s, r| {
            either!(s, |m| m.get_session_pull_request(r).await, |o| o.get_session_pull_request(r).await)
        };
        push_session(lv1::PushSessionRequest) -> sv1::PushSessionResponse |s, r| {
            either!(s, |m| {
                m.push_session(sv1::PushSessionRequest { session_id: r.session_id.clone(), ..Default::default() }).await
            }, |o| o.push_session(&r.session_id).await)
        };
        restart_session(lv1::RestartSessionRequest) -> sv1::RestartSessionResponse |s, r| {
            either!(s, |m| {
                m.restart_session(sv1::RestartSessionRequest { session_id: r.session_id.clone(), ..Default::default() })
                    .await
            }, |o| o.restart_session(&r.session_id).await)
        };
        pause_room(lv1::RoomRef) -> mv1::Room |s, r| s.o().pause_room(&r).await;
        resume_room(lv1::RoomRef) -> mv1::Room |s, r| s.o().resume_room(&r).await;
        reveal_independent_round(lv1::RoomRef) -> mv1::Room |s, r| s.o().reveal_independent_round(&r).await;
        list_bot_comms(lv1::ListBotCommsRequest) -> lv1::ListBotCommsResponse |s, r| s.o().list_bot_comms(&r).await;
        get_bot_directions(lv1::GetBotDirectionsRequest) -> lv1::GetBotDirectionsResponse |s, r| {
            s.o().get_bot_directions().await
        };
        set_bot_directions(lv1::SetBotDirectionsRequest) -> lv1::SetBotDirectionsResponse |s, r| {
            s.o().set_bot_directions(&r).await
        };
        forward_session_message(lv1::ForwardSessionMessageRequest) -> lv1::ForwardSessionMessageResponse |s, r| {
            s.o().forward_session_message(Some(&r)).await
        };
        get_quota_recovery_policy(lv1::GetQuotaRecoveryPolicyRequest) -> mv1::GetQuotaRecoveryPolicyResponse |s, r| {
            either!(s, |m| {
                m.get_quota_recovery_policy(mv1::GetQuotaRecoveryPolicyRequest { agent: r.agent.clone(), ..Default::default() })
                    .await
            }, |o| o.get_quota_recovery_policy(&r).await)
        };
        set_quota_recovery_policy(lv1::SetQuotaRecoveryPolicyRequest) -> mv1::SetQuotaRecoveryPolicyResponse |s, r| {
            either!(s, |m| {
                m.set_quota_recovery_policy(mv1::SetQuotaRecoveryPolicyRequest {
                    policy: r.policy.clone(),
                    ..Default::default()
                })
                .await
            }, |o| o.set_quota_recovery_policy(&r).await)
        };
        list_account_switch_log(lv1::ListAccountSwitchLogRequest) -> mv1::ListAccountSwitchLogResponse |s, r| {
            either!(s, |m| {
                m.list_account_switch_log(mv1::ListAccountSwitchLogRequest {
                    agent: r.agent.clone(),
                    limit: r.limit,
                    ..Default::default()
                })
                .await
            }, |o| o.list_account_switch_log(&r).await)
        };
        trigger_quota_recovery(lv1::TriggerQuotaRecoveryRequest) -> mv1::TriggerQuotaRecoveryResponse |s, r| {
            either!(s, |m| {
                m.trigger_quota_recovery(mv1::TriggerQuotaRecoveryRequest {
                    session_id: r.session_id.clone(),
                    mode: r.mode.clone(),
                    fallback_agent: r.fallback_agent.clone(),
                    target_account: r.target_account.clone(),
                    ..Default::default()
                })
                .await
            }, |o| o.trigger_quota_recovery(&r).await)
        };
        schedule_session_message(lv1::ScheduleSessionMessageRequest) -> mv1::SaveAutomationResponse |s, r| {
            s.o().schedule_session_message(&r).await
        };
        handoff_session(lv1::HandoffSessionRequest) -> lv1::HandoffSessionResponse |s, r| s.o().handoff_session(&r).await;
        list_cli_sessions(lv1::ListCLISessionsRequest) -> lv1::ListCLISessionsResponse |s, r| {
            s.o().list_cli_sessions(&r).await
        };
        import_cli_session(lv1::ImportCLISessionRequest) -> lv1::ImportCLISessionResponse |s, r| {
            s.o().import_cli_session(&r).await
        };
        list_machine_resources(lv1::ListMachineResourcesRequest) -> mv1::ListMachineResourcesResponse |s, r| {
            either!(s, |m| m.list_machine_resources(Default::default()).await,
                |o| o.list_machine_resources(&r.machine_id).await)
        };
        list_agent_todos(lv1::ListAgentTodosRequest) -> lv1::ListAgentTodosResponse |s, r| s.o().list_agent_todos(&r).await;
        upsert_agent_todo(lv1::UpsertAgentTodoRequest) -> sv1::UpsertAgentTodoResponse |s, r| {
            s.o().upsert_agent_todo(&r).await
        };
        delete_agent_todo(lv1::DeleteAgentTodoRequest) -> sv1::DeleteAgentTodoResponse |s, r| {
            s.o().delete_agent_todo(&r).await
        };
        run_mini_assistant(lv1::RunMiniAssistantRequest) -> mv1::RunMiniAssistantResponse |s, r| {
            while_called(s.o().run_mini_assistant(&r)).await
        };
        list_chat_commands(lv1::ListChatCommandsRequest) -> lv1::ListChatCommandsResponse |s, r| {
            s.o().list_chat_commands(&r).await
        };
        save_chat_command(lv1::SaveChatCommandRequest) -> lv1::ChatCommand |s, r| s.o().save_chat_command(&r).await;
        delete_chat_command(lv1::DeleteChatCommandRequest) -> lv1::DeleteChatCommandResponse |s, r| {
            s.o().delete_chat_command(&r.command_id).await.map(|_| Default::default())
        };
        register_push(lv1::RegisterPushRequest) -> lv1::RegisterPushResponse |s, r| {
            s.o().register_push(&r).await.map(|_| Default::default())
        };
    }

    retired! {
        list_workflows(lv1::ListWorkflowsRequest) -> lv1::ListWorkflowsResponse = "ListWorkflows";
        get_workflow(lv1::GetWorkflowRequest) -> lv1::Workflow = "GetWorkflow";
        save_workflow(lv1::SaveWorkflowRequest) -> lv1::Workflow = "SaveWorkflow";
        delete_workflow(lv1::DeleteWorkflowRequest) -> lv1::DeleteWorkflowResponse = "DeleteWorkflow";
        start_workflow_run(lv1::StartWorkflowRunRequest) -> lv1::WorkflowRun = "StartWorkflowRun";
        stop_workflow_run(lv1::StopWorkflowRunRequest) -> lv1::WorkflowRun = "StopWorkflowRun";
        list_workflow_runs(lv1::ListWorkflowRunsRequest) -> lv1::ListWorkflowRunsResponse = "ListWorkflowRuns";
        set_workflow_watch(lv1::SetWorkflowWatchRequest) -> lv1::Workflow = "SetWorkflowWatch";
        check_workflow_permissions(lv1::CheckWorkflowPermissionsRequest) -> lv1::CheckWorkflowPermissionsResponse
            = "CheckWorkflowPermissions";
        assist_workflow_edit(lv1::AssistWorkflowEditRequest) -> lv1::AssistWorkflowEditResponse = "AssistWorkflowEdit";
        get_chancellor(lv1::GetChancellorRequest) -> lv1::GetChancellorResponse = "GetChancellor";
        save_chancellor_config(lv1::SaveChancellorConfigRequest) -> lv1::ChancellorConfig = "SaveChancellorConfig";
        start_chancellor_goal(lv1::StartChancellorGoalRequest) -> lv1::StartChancellorGoalResponse = "StartChancellorGoal";
        list_chancellor_tickets(lv1::ListChancellorTicketsRequest) -> lv1::ListChancellorTicketsResponse
            = "ListChancellorTickets";
        create_chancellor_ticket(lv1::CreateChancellorTicketRequest) -> lv1::ChancellorTicket = "CreateChancellorTicket";
        approve_chancellor_ticket(lv1::ApproveChancellorTicketRequest) -> lv1::ChancellorTicket = "ApproveChancellorTicket";
        update_chancellor_ticket(lv1::UpdateChancellorTicketRequest) -> lv1::ChancellorTicket = "UpdateChancellorTicket";
        inject_chancellor_context(lv1::InjectChancellorContextRequest) -> lv1::ChancellorGoal = "InjectChancellorContext";
    }

    async fn watch(
        &self,
        ctx: RequestContext,
        _req: ServiceRequest<'_, lv1::WatchRequest>,
    ) -> ServiceResult<ServiceStream<lv1::WatchResponse>> {
        let viewer = ctx.extensions().get::<Viewer>().is_some();
        let me = self.clone();
        Response::ok(spawn_stream(move |tx| async move { VIEWER.scope(viewer, crate::screens::watch(&me, &tx)).await }))
    }

    async fn watch_sessions(
        &self,
        _ctx: RequestContext,
        _req: ServiceRequest<'_, lv1::WatchSessionsRequest>,
    ) -> ServiceResult<ServiceStream<lv1::WatchSessionsResponse>> {
        let only = self.only()?;
        let o = self.o();
        Response::ok(spawn_stream(move |tx| async move {
            match only {
                Some(m) => only_machine_watch(m, tx).await,
                None => o.watch_sessions(tx).await,
            }
        }))
    }

    async fn stream_session_events(
        &self,
        _ctx: RequestContext,
        req: ServiceRequest<'_, lv1::StreamSessionEventsRequest>,
    ) -> ServiceResult<ServiceStream<sv1::SessionEvent>> {
        let r = req.to_owned_message();
        let only = self.only()?;
        let o = self.o();
        Response::ok(spawn_stream(move |tx| async move {
            match only {
                Some(m) => {
                    let ask = sv1::StreamEventsRequest {
                        session_id: r.session_id.clone(),
                        after_seq: r.after_seq,
                        follow: r.follow,
                        partial: r.partial,
                        view: r.view,
                        ..Default::default()
                    };
                    m.stream_events(ask, tx).await
                }
                None => o.stream_session_events(r, tx).await,
            }
        }))
    }

    async fn read_tool_output(
        &self,
        _ctx: RequestContext,
        req: ServiceRequest<'_, lv1::ReadToolOutputRequest>,
    ) -> ServiceResult<ServiceStream<sv1::ToolOutputChunk>> {
        let r = req.to_owned_message();
        let only = self.only()?;
        let o = self.o();
        Response::ok(spawn_stream(move |tx| async move {
            match only {
                Some(m) => {
                    let ask = sv1::ReadToolOutputRequest {
                        session_id: r.session_id.clone(),
                        call_id: r.call_id.clone(),
                        ..Default::default()
                    };
                    m.read_tool_output(ask, tx).await
                }
                None => o.read_tool_output(r, tx).await,
            }
        }))
    }

    async fn continue_session_on(
        &self,
        _ctx: RequestContext,
        req: ServiceRequest<'_, lv1::ContinueSessionOnRequest>,
    ) -> ServiceResult<ServiceStream<lv1::ContinueSessionOnProgress>> {
        let r = req.to_owned_message();
        let o = self.o();
        // The app going away calls the move off: what it began is undone, or
        // (the other machine has the session) finished, all the same.
        Response::ok(spawn_stream(move |tx| {
            outlives(async move {
                let progress = |p| tx.send_or_drop(p);
                let s = o.continue_session_on(&r.session_id, &r.machine_id, r.interrupt, &progress).await?;
                tx.send(lv1::ContinueSessionOnProgress {
                    stage: "done".into(),
                    session: MessageField::some(s),
                    ..Default::default()
                })
                .await
            })
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner::{Config, K_MACHINE_ONLY};
    use buffa::Message;
    use http_body_util::{BodyExt, Full};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use aide_session::Sender;

    /// The path every LocalService call is under.
    const SERVICE_PATH: &str = "/aide.local.v1.LocalService/";

    /// What the fake machine was asked, in order.
    type Asked = Arc<Mutex<Vec<String>>>;

    /// A machine in process (`machine.Local`) that answers from what it
    /// keeps and says what it was asked: the device only it.
    struct Fake {
        asked: Asked,
        projects: Mutex<Vec<mv1::Project>>,
        sessions: Mutex<Vec<sv1::Session>>,
    }

    impl Fake {
        fn note(&self, what: impl Into<String>) {
            self.asked.lock().unwrap().push(what.into());
        }

        fn session(&self, id: &str) -> Result<sv1::Session> {
            self.sessions
                .lock()
                .unwrap()
                .iter()
                .find(|s| s.session_id == id)
                .cloned()
                .ok_or_else(|| Error::new(ErrorCode::NotFound, format!("no session {id}")))
        }
    }

    const MACHINE: &str = "m_only";

    impl LocalMachine for Fake {
        fn machine_id(&self) -> String {
            MACHINE.into()
        }
        fn name(&self) -> String {
            "lab-pc".into()
        }
        fn connected(&self) -> bool {
            true
        }
        fn check_agents(&self, on_purpose: bool) {
            self.note(format!("CheckAgents {on_purpose}"));
        }
        fn check_agents_sync<'a>(&'a self, rescan_hidden: bool, agent: &'a str) -> BoxFuture<'a, Result<()>> {
            self.note(format!("CheckAgentsSync {rescan_hidden} {agent}"));
            Box::pin(async { Ok(()) })
        }
        fn diagnostics(&self) -> String {
            "its machine  m_only, running\n".into()
        }
        fn apply_settings(&self, cmd: AdminCommand) -> BoxFuture<'_, Result<String>> {
            let what = match &cmd.command {
                Some(Command::AddProject(p)) => {
                    self.projects.lock().unwrap().push(mv1::Project {
                        project_id: p.project_id.clone(),
                        path: p.path.clone(),
                        name: "demo".into(),
                        ..Default::default()
                    });
                    format!("AddProject {} {}", p.project_id, p.path)
                }
                Some(Command::SetAgentKickoffPack(c)) => format!("SetAgentKickoffPack {} {}", c.agent, c.enabled),
                Some(Command::SetAgentQuotaWarmup(c)) => format!("SetAgentQuotaWarmup {} {}", c.agent, c.enabled),
                Some(Command::SetProjectAutoAllow(c)) => format!("SetProjectAutoAllow {}", c.project_id),
                Some(Command::SetName(c)) => format!("SetName {}", c.name),
                other => format!("{other:?}"),
            };
            self.note(what);
            Box::pin(async { Ok(String::new()) })
        }
        fn list_projects(&self) -> BoxFuture<'_, Result<mv1::ListProjectsResponse>> {
            let projects = self.projects.lock().unwrap().clone();
            Box::pin(async move { Ok(mv1::ListProjectsResponse { projects, ..Default::default() }) })
        }
        fn get_project_ignore(&self, project_id: &str) -> Result<mv1::GetProjectIgnoreResponse> {
            self.note(format!("GetProjectIgnore {project_id}"));
            Ok(mv1::GetProjectIgnoreResponse { content: "target/\n".into(), ..Default::default() })
        }
        fn set_project_ignore(&self, project_id: &str, content: &str) -> Result<mv1::SetProjectIgnoreResponse> {
            self.note(format!("SetProjectIgnore {project_id} {content:?}"));
            Ok(Default::default())
        }
        fn start_session(&self, req: sv1::StartSessionRequest) -> BoxFuture<'_, Result<sv1::StartSessionResponse>> {
            let s = sv1::Session {
                session_id: format!("s{}", self.sessions.lock().unwrap().len() + 1),
                title: req.title.clone(),
                agent: req.agent.clone(),
                ..Default::default()
            };
            self.sessions.lock().unwrap().push(s.clone());
            self.note(format!("Start {}", req.agent));
            Box::pin(
                async move { Ok(sv1::StartSessionResponse { session: MessageField::some(s), ..Default::default() }) },
            )
        }
        fn list_sessions(&self, req: sv1::ListSessionsRequest) -> BoxFuture<'_, Result<sv1::ListSessionsResponse>> {
            self.note(format!("ListSessions {}", req.limit));
            let sessions = self.sessions.lock().unwrap().clone();
            Box::pin(async move { Ok(sv1::ListSessionsResponse { sessions, ..Default::default() }) })
        }
        fn set_session_auto_allow(&self, req: sv1::SetSessionAutoAllowRequest) -> BoxFuture<'_, Result<sv1::Session>> {
            self.note(format!("SetSessionAutoAllow {}", req.session_id));
            let s = self.session(&req.session_id);
            Box::pin(async move { s })
        }
        fn warm_session_cache(&self, req: sv1::WarmSessionCacheRequest) -> BoxFuture<'_, Result<sv1::Session>> {
            self.note(format!("WarmSessionCache {}", req.session_id));
            let s = self.session(&req.session_id);
            Box::pin(async move { s })
        }
        fn set_session_auto_warmup(
            &self,
            req: sv1::SetSessionAutoWarmupRequest,
        ) -> BoxFuture<'_, Result<sv1::Session>> {
            self.note(format!("SetSessionAutoWarmup {} {}", req.session_id, req.auto_warmup));
            let s = self.session(&req.session_id);
            Box::pin(async move { s })
        }
        fn get_session_stats(
            &self,
            req: sv1::GetSessionStatsRequest,
        ) -> BoxFuture<'_, Result<sv1::AntigravitySessionStats>> {
            self.note(format!("SessionStats {}", req.session_id));
            Box::pin(async { Ok(Default::default()) })
        }
        fn rescue_session(&self, req: sv1::RescueSessionRequest) -> BoxFuture<'_, Result<sv1::Session>> {
            self.note(format!("Rescue {} {}", req.session_id, req.prompt));
            let s = self.session(&req.session_id);
            Box::pin(async move { s })
        }
        fn fork_session(&self, req: sv1::ForkSessionRequest) -> BoxFuture<'_, Result<sv1::Session>> {
            self.note(format!("Fork {} {}", req.session_id, req.turn));
            let s = self.session(&req.session_id);
            Box::pin(async move { s })
        }
        fn start_side_chat(&self, req: sv1::StartSideChatRequest) -> BoxFuture<'_, Result<sv1::Session>> {
            self.note(format!("StartSideChat {} {}", req.session_id, req.text));
            let s = self.session(&req.session_id);
            Box::pin(async move { s })
        }
        fn get_side_chat(&self, req: sv1::GetSideChatRequest) -> BoxFuture<'_, Result<sv1::GetSideChatResponse>> {
            self.note(format!("GetSideChat {}", req.session_id));
            Box::pin(async { Ok(Default::default()) })
        }
        fn search_antigravity_sessions(
            &self,
            req: mv1::SearchAntigravitySessionsRequest,
        ) -> BoxFuture<'_, Result<mv1::SearchAntigravitySessionsResponse>> {
            self.note(format!("SearchAntigravitySessions {}", req.query));
            let hit = mv1::AntigravitySearchHit { session_id: "agy-1".into(), ..Default::default() };
            Box::pin(
                async move { Ok(mv1::SearchAntigravitySessionsResponse { hits: vec![hit], ..Default::default() }) },
            )
        }
    }

    /// A device that is only a machine, the fake one, and its local API.
    fn machine_only() -> (tempfile::TempDir, Arc<Device>, Arc<Fake>, LocalHandler) {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::new(dir.path());
        cfg.log = Arc::new(|_, _, _| {});
        let d = Device::open(cfg).unwrap();
        let o = d.owner();
        o.st.set(K_MACHINE_ONLY, b"1").unwrap();
        let fake =
            Arc::new(Fake { asked: Default::default(), projects: Default::default(), sessions: Default::default() });
        o.state.lock().unwrap().local_machine = Some(fake.clone());
        let h = d.local_handler();
        (dir, d, fake, h)
    }

    async fn call<Req: Message, Resp: Message + Default>(
        h: &LocalHandler,
        method: &str,
        req: &Req,
        headers: &[(&str, &str)],
    ) -> std::result::Result<Resp, (String, String)> {
        let mut b = Request::post(format!("{SERVICE_PATH}{method}")).header("content-type", "application/proto");
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let res = h.call(b.body(Full::new(Bytes::from(req.encode_to_vec()))).unwrap()).await;
        let status = res.status();
        let body = res.into_body().collect().await.unwrap().to_bytes();
        if status == 200 {
            return Ok(Resp::decode_from_slice(&body).unwrap());
        }
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        Err((v["code"].as_str().unwrap_or("").into(), v["message"].as_str().unwrap_or("").into()))
    }

    async fn ok<Req: Message, Resp: Message + Default>(h: &LocalHandler, method: &str, req: &Req) -> Resp {
        call(h, method, req, &[]).await.unwrap_or_else(|e| panic!("{method}: {e:?}"))
    }

    fn refused(code: &str, msg: &str) -> std::result::Result<(), (String, String)> {
        Err((code.into(), msg.into()))
    }

    /// TestLocalServiceAntigravityMachineOnlyModeEndToEnd, its local API
    /// side: on a computer that is only a machine,
    /// the calls go to the machine in process, as Go's do; the machine's
    /// own behaviour waits for the Rust machine.
    #[tokio::test(flavor = "multi_thread")]
    async fn machine_only_calls_go_to_the_machine() {
        let (_dir, d, fake, h) = machine_only();

        let ms: lv1::ListMachinesResponse = ok(&h, "ListMachines", &lv1::ListMachinesRequest::default()).await;
        let got: Vec<_> =
            ms.machines.iter().map(|m| (m.machine_id.as_str(), m.machine_name.as_str(), m.local, m.online)).collect();
        assert_eq!(got, vec![(MACHINE, "lab-pc", true, true)]);

        let added: lv1::AddProjectResponse = ok(
            &h,
            "AddProject",
            &lv1::AddProjectRequest {
                project_id: "demo".into(),
                path: "/tmp/demo".into(),
                agents: vec!["antigravity".into()],
                ..Default::default()
            },
        )
        .await;
        assert_eq!(added.project_id, "demo");
        let ps: lv1::ListProjectsResponse = ok(&h, "ListProjects", &lv1::ListProjectsRequest::default()).await;
        let got: Vec<_> =
            ps.projects.iter().map(|p| (p.machine_id.as_str(), p.project_id.as_str(), p.path.as_str())).collect();
        assert_eq!(got, vec![(MACHINE, "demo", "/tmp/demo")]);
        // Another machine is none of this one's.
        let other = call::<_, lv1::ListProjectsResponse>(
            &h,
            "ListProjects",
            &lv1::ListProjectsRequest { machine_id: "elsewhere".into(), ..Default::default() },
            &[],
        )
        .await;
        assert_eq!(other.map(|_| ()), refused("not_found", "no machine \"elsewhere\""));

        let _: lv1::SetAgentKickoffPackResponse = ok(
            &h,
            "SetAgentKickoffPack",
            &lv1::SetAgentKickoffPackRequest { agent: "antigravity".into(), enabled: true, ..Default::default() },
        )
        .await;
        for enabled in [true, false] {
            let _: lv1::SetAgentQuotaWarmupResponse = ok(
                &h,
                "SetAgentQuotaWarmup",
                &lv1::SetAgentQuotaWarmupRequest { agent: "codex".into(), enabled, ..Default::default() },
            )
            .await;
        }
        let _: lv1::SetProjectAutoAllowResponse = ok(
            &h,
            "SetProjectAutoAllow",
            &lv1::SetProjectAutoAllowRequest { project_id: "demo".into(), ..Default::default() },
        )
        .await;
        let ig: mv1::GetProjectIgnoreResponse = ok(
            &h,
            "GetProjectIgnore",
            &lv1::GetProjectIgnoreRequest { project_id: "demo".into(), ..Default::default() },
        )
        .await;
        assert_eq!(ig.content, "target/\n");
        let _: mv1::SetProjectIgnoreResponse = ok(
            &h,
            "SetProjectIgnore",
            &lv1::SetProjectIgnoreRequest {
                project_id: "demo".into(),
                content: "dist/\n".into(),
                ..Default::default()
            },
        )
        .await;
        let _: lv1::CheckAgentsResponse =
            ok(&h, "CheckAgents", &lv1::CheckAgentsRequest { on_purpose: true, ..Default::default() }).await;
        let _: lv1::CheckAgentsResponse =
            ok(&h, "CheckAgents", &lv1::CheckAgentsRequest { agent: "antigravity".into(), ..Default::default() }).await;

        let started: lv1::SessionResponse = ok(
            &h,
            "StartSession",
            &lv1::StartSessionRequest {
                session: MessageField::some(sv1::StartSessionRequest {
                    agent: "antigravity".into(),
                    title: "agy".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await;
        let id = started.session.session_id.clone();
        assert_eq!(id, "s1");
        let listed: lv1::ListSessionsResponse =
            ok(&h, "ListSessions", &lv1::ListSessionsRequest { limit: 20, ..Default::default() }).await;
        assert_eq!(listed.sessions.iter().map(|s| s.session_id.as_str()).collect::<Vec<_>>(), vec!["s1"]);
        let sid = || id.clone();
        let _: lv1::SessionResponse =
            ok(&h, "SetSessionAutoAllow", &sv1::SetSessionAutoAllowRequest { session_id: sid(), ..Default::default() })
                .await;
        let _: lv1::SessionResponse =
            ok(&h, "WarmSessionCache", &sv1::WarmSessionCacheRequest { session_id: sid(), ..Default::default() }).await;
        let _: lv1::SessionResponse = ok(
            &h,
            "SetSessionAutoWarmup",
            &sv1::SetSessionAutoWarmupRequest { session_id: sid(), auto_warmup: true, ..Default::default() },
        )
        .await;
        let _: sv1::AntigravitySessionStats =
            ok(&h, "GetSessionStats", &sv1::GetSessionStatsRequest { session_id: sid(), ..Default::default() }).await;
        let _: lv1::SessionResponse = ok(
            &h,
            "RescueSession",
            &lv1::RescueSessionRequest { session_id: sid(), prompt: "go on".into(), ..Default::default() },
        )
        .await;
        let forked: lv1::SessionResponse =
            ok(&h, "ForkSession", &lv1::ForkSessionRequest { session_id: sid(), turn: 1, ..Default::default() }).await;
        assert_eq!(forked.session.session_id, "s1");
        let missing = call::<_, lv1::SessionResponse>(
            &h,
            "ForkSession",
            &lv1::ForkSessionRequest { session_id: "nope".into(), ..Default::default() },
            &[],
        )
        .await;
        assert_eq!(missing.map(|_| ()), refused("not_found", "no session nope"));
        let side = sv1::StartSideChatRequest { session_id: sid(), text: "why?".into(), ..Default::default() };
        let side: lv1::SessionResponse = ok(&h, "StartSideChat", &side).await;
        assert_eq!(side.session.session_id, "s1");
        let side: sv1::GetSideChatResponse =
            ok(&h, "GetSideChat", &sv1::GetSideChatRequest { session_id: sid(), ..Default::default() }).await;
        assert!(!side.session.is_set());
        let found: lv1::SearchAntigravitySessionsResponse = ok(
            &h,
            "SearchAntigravitySessions",
            &lv1::SearchAntigravitySessionsRequest { query: "archiveSuiteTokenTarget".into(), ..Default::default() },
        )
        .await;
        let hits: Vec<_> = found
            .hits
            .iter()
            .map(|h| (h.machine_id.as_str(), h.machine_name.as_str(), h.hit.session_id.as_str()))
            .collect();
        assert_eq!(hits, vec![(MACHINE, "lab-pc", "agy-1")]);

        let diag: lv1::GetDiagnosticsResponse = ok(&h, "GetDiagnostics", &lv1::GetDiagnosticsRequest::default()).await;
        assert_eq!(diag.text, "this device  machine only, owner \nits machine  m_only, running\n");

        assert_eq!(
            *fake.asked.lock().unwrap(),
            vec![
                "AddProject demo /tmp/demo",
                "SetAgentKickoffPack antigravity true",
                "SetAgentQuotaWarmup codex true",
                "SetAgentQuotaWarmup codex false",
                "SetProjectAutoAllow demo",
                "GetProjectIgnore demo",
                "SetProjectIgnore demo \"dist/\\n\"",
                "CheckAgents true",
                "CheckAgentsSync false antigravity",
                "Start antigravity",
                "ListSessions 20",
                "SetSessionAutoAllow s1",
                "WarmSessionCache s1",
                "SetSessionAutoWarmup s1 true",
                "SessionStats s1",
                "Rescue s1 go on",
                "Fork s1 1",
                "Fork nope 0",
                "StartSideChat s1 why?",
                "GetSideChat s1",
                "SearchAntigravitySessions archiveSuiteTokenTarget",
            ]
        );
        d.close();
    }

    /// A machine-only computer whose machine is not running says so, and
    /// one that shares no coding agents cannot check them.
    #[tokio::test(flavor = "multi_thread")]
    async fn machine_only_without_its_machine() {
        let (_dir, d, _fake, h) = machine_only();
        d.owner().state.lock().unwrap().local_machine = None;
        let got =
            call::<_, lv1::ListMachinesResponse>(&h, "ListMachines", &lv1::ListMachinesRequest::default(), &[]).await;
        assert_eq!(got.map(|_| ()), refused("unavailable", "this computer's machine is not running"));
        let diag: lv1::GetDiagnosticsResponse = ok(&h, "GetDiagnostics", &lv1::GetDiagnosticsRequest::default()).await;
        assert_eq!(
            diag.text,
            "this device  machine only, owner \nits machine  not running: unavailable: this computer's machine is not running\n"
        );
        d.close();
    }

    /// A machine in process whose DeleteSession waits until told to go on,
    /// and whose streams have MANY messages, counted as they are taken.
    #[derive(Default)]
    struct Slow {
        asked: tokio::sync::Notify,
        go: tokio::sync::Notify,
        deleted: tokio::sync::Notify,
        sent: AtomicUsize,
    }

    const MANY: usize = 2000;

    impl LocalMachine for Slow {
        fn machine_id(&self) -> String {
            MACHINE.into()
        }
        fn name(&self) -> String {
            "lab-pc".into()
        }
        fn delete_session(&self, _: sv1::DeleteSessionRequest) -> BoxFuture<'_, Result<sv1::DeleteSessionResponse>> {
            Box::pin(async {
                self.asked.notify_one();
                self.go.notified().await;
                self.deleted.notify_one();
                Ok(Default::default())
            })
        }
        fn list_sessions(&self, _: sv1::ListSessionsRequest) -> BoxFuture<'_, Result<sv1::ListSessionsResponse>> {
            Box::pin(async { Ok(Default::default()) })
        }
        fn stream_events(
            &self,
            _: sv1::StreamEventsRequest,
            tx: Sender<sv1::SessionEvent>,
        ) -> BoxFuture<'_, Result<()>> {
            Box::pin(async move {
                for n in 1..=MANY {
                    tx.send(sv1::SessionEvent { seq: n as u64, ..Default::default() }).await?;
                    self.sent.store(n, Ordering::Relaxed);
                }
                Ok(())
            })
        }
        fn watch_sessions(&self, tx: Sender<sv1::WatchSessionsResponse>) -> BoxFuture<'_, Result<()>> {
            Box::pin(async move {
                for n in 0..=MANY {
                    let sessions = vec![sv1::Session { session_id: format!("s{n}"), ..Default::default() }];
                    tx.send(sv1::WatchSessionsResponse { sessions, ..Default::default() }).await?;
                    self.sent.store(n, Ordering::Relaxed);
                }
                std::future::pending().await
            })
        }
    }

    /// The app goes away in the middle of a change (its window closed, the
    /// phone suspended), or gives up on it (its time limit): the change is
    /// made all the same, and the screens look again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_change_outlives_the_app() {
        let (_dir, d, _fake, h) = machine_only();
        let slow = Arc::new(Slow::default());
        let o = d.owner();
        o.state.lock().unwrap().local_machine = Some(slow.clone());
        let (mut kick, _screen) = o.rep.screen();
        let made = async |kick: &mut tokio::sync::mpsc::Receiver<()>| {
            slow.go.notify_one();
            let wait = std::time::Duration::from_secs(10);
            tokio::time::timeout(wait, slow.deleted.notified()).await.expect("the change was cut off");
            tokio::time::timeout(wait, kick.recv()).await.expect("the screens did not look again");
        };
        let req = lv1::DeleteSessionRequest { session_id: "s1".into(), ..Default::default() };
        tokio::select! {
            r = call::<_, lv1::DeleteSessionResponse>(&h, "DeleteSession", &req, &[]) => panic!("it did not wait: {r:?}"),
            _ = slow.asked.notified() => {} // the app goes
        }
        made(&mut kick).await;
        let limit = [("connect-timeout-ms", "50")];
        let r = call::<_, lv1::DeleteSessionResponse>(&h, "DeleteSession", &req, &limit).await;
        assert_eq!(r.map(|_| ()), refused("deadline_exceeded", "request timeout"));
        made(&mut kick).await;
        d.close();
    }

    /// A window that does not read (hidden, hung) is waited for: what is
    /// sent it is not piled up here, other calls are answered meanwhile,
    /// and once it reads again it gets everything, in order.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_window_is_waited_for() {
        let (_dir, d, _fake, h) = machine_only();
        let slow = Arc::new(Slow::default());
        d.owner().state.lock().unwrap().local_machine = Some(slow.clone());
        for method in ["StreamSessionEvents", "WatchSessions", "Watch"] {
            slow.sent.store(0, Ordering::Relaxed);
            let req = Request::post(format!("{SERVICE_PATH}{method}"))
                .header("content-type", "application/connect+proto")
                .body(Full::new(Bytes::from_static(&[0, 0, 0, 0, 0])))
                .unwrap();
            let mut body = h.call(req).await.into_body();
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            let ms: lv1::ListMachinesResponse = ok(&h, "ListMachines", &lv1::ListMachinesRequest::default()).await;
            assert_eq!(ms.machines.len(), 1);
            let sent = slow.sent.load(Ordering::Relaxed);
            assert!(sent < 100, "{method}: {sent} messages taken for a window that reads none");

            let mut data = Vec::new();
            let mut got = 0;
            while got < MANY {
                let wait = tokio::time::timeout(std::time::Duration::from_secs(10), body.frame());
                data.extend(wait.await.expect(method).expect(method).unwrap().into_data().unwrap());
                while data.len() >= 5 {
                    let end = 5 + u32::from_be_bytes(data[1..5].try_into().unwrap()) as usize;
                    if data.len() < end {
                        break;
                    }
                    let m: Vec<u8> = data.drain(..end).collect();
                    let (flags, m) = (m[0], &m[5..]);
                    assert_eq!(flags, 0, "{method} ended: {}", String::from_utf8_lossy(m));
                    let sessions = match method {
                        "StreamSessionEvents" => {
                            assert_eq!(sv1::SessionEvent::decode_from_slice(m).unwrap().seq, got as u64 + 1);
                            got += 1;
                            continue;
                        }
                        "Watch" => lv1::WatchResponse::decode_from_slice(m).unwrap().sessions,
                        _ => lv1::WatchSessionsResponse::decode_from_slice(m).unwrap().sessions,
                    };
                    for s in sessions {
                        // Watch takes the first message for its watch in place.
                        got += usize::from(got > 0 || s.session_id != "s0");
                        assert!(s.session_id == format!("s{got}"), "{method}: {} after {got}", s.session_id);
                    }
                }
            }
        }
        d.close();
    }

    /// What the calls refuse before they reach the owner, and the retired
    /// and removed ones.
    #[tokio::test(flavor = "multi_thread")]
    async fn refusals() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::new(dir.path());
        cfg.log = Arc::new(|_, _, _| {});
        let d = Device::open(cfg).unwrap();
        let h = d.local_handler();
        macro_rules! refuses {
            ($method:literal, $req:expr, $resp:ty, $code:literal, $msg:expr) => {
                assert_eq!(call::<_, $resp>(&h, $method, &$req, &[]).await.map(|_| ()), refused($code, $msg), $method);
            };
        }
        refuses!(
            "SetAgentHidden",
            lv1::SetAgentHiddenRequest::default(),
            lv1::SetAgentHiddenResponse,
            "invalid_argument",
            "which coding agent?"
        );
        refuses!(
            "SetAgentDefaults",
            lv1::SetAgentDefaultsRequest::default(),
            lv1::SetAgentDefaultsResponse,
            "invalid_argument",
            "no defaults"
        );
        refuses!(
            "SetAgentPaused",
            lv1::SetAgentPausedRequest {
                agent: "a".into(),
                resume_at: MessageField::some(Default::default()),
                ..Default::default()
            },
            lv1::SetAgentPausedResponse,
            "invalid_argument",
            "resume_at goes with paused"
        );
        refuses!(
            "GetProjectIgnore",
            lv1::GetProjectIgnoreRequest::default(),
            mv1::GetProjectIgnoreResponse,
            "invalid_argument",
            "which project?"
        );
        refuses!(
            "MergeProjects",
            lv1::MergeProjectsRequest::default(),
            lv1::MergeProjectsResponse,
            "invalid_argument",
            "which projects?"
        );
        refuses!(
            "UpdateClient",
            lv1::UpdateClientRequest::default(),
            lv1::UpdateClientResponse,
            "invalid_argument",
            "missing spec"
        );
        refuses!(
            "StartSession",
            lv1::StartSessionRequest::default(),
            lv1::SessionResponse,
            "invalid_argument",
            "no session to start"
        );
        refuses!(
            "ChangeMachineAgentAccount",
            lv1::ChangeMachineAgentAccountRequest::default(),
            mv1::ChangeAgentAccountResponse,
            "invalid_argument",
            "no change asked"
        );
        refuses!(
            "StopScreen",
            lv1::StopScreenRequest::default(),
            lv1::StopScreenResponse,
            "unimplemented",
            "remote desktop was removed"
        );
        refuses!(
            "CheckAgents",
            lv1::CheckAgentsRequest::default(),
            lv1::CheckAgentsResponse,
            "failed_precondition",
            "this computer shares no coding agents"
        );
        for name in crate::RETIRED_RPCS {
            let path = format!("{SERVICE_PATH}{name}");
            let res = h
                .call(
                    Request::post(path)
                        .header("content-type", "application/proto")
                        .body(Full::new(Bytes::new()))
                        .unwrap(),
                )
                .await;
            let body = res.into_body().collect().await.unwrap().to_bytes();
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(v["code"], "unimplemented", "{name}");
            assert_eq!(v["message"], format!("{name} was retired by #270"));
        }
        let diag: lv1::GetDiagnosticsResponse = ok(&h, "GetDiagnostics", &lv1::GetDiagnosticsRequest::default()).await;
        assert_eq!(diag.text, "this device  not set up, owner \nits machine  none: it shares no coding agents\n");
        d.close();
    }

    /// `writes`: any call but a read.
    #[test]
    fn writes_are_all_but_reads() {
        for (p, w) in [
            ("get_status", false),
            ("list_machines", false),
            ("rename_machine", true),
            ("set_login", true),
            ("mark_session_seen", true),
        ] {
            assert_eq!(writes(p), w, "{p}");
        }
    }

    /// The screens look again after a change (`kickAfterWrites`), not after
    /// a read; a window's call counts as one looking while it runs.
    #[tokio::test(flavor = "multi_thread")]
    async fn kicks_and_windows() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::new(dir.path());
        cfg.log = Arc::new(|_, _, _| {});
        let d = Device::open(cfg).unwrap();
        let h = d.local_handler();
        let o = d.owner();
        let (mut kick, _screen) = o.rep.screen();
        let _: lv1::GetStatusResponse = ok(&h, "GetStatus", &lv1::GetStatusRequest::default()).await;
        assert!(kick.try_recv().is_err(), "a read kicked the screens");
        let _ = call::<_, lv1::RenameMachineResponse>(&h, "RenameMachine", &lv1::RenameMachineRequest::default(), &[])
            .await;
        assert!(kick.try_recv().is_ok(), "a change did not kick the screens");

        // A window's Watch: looking while it is open, not after.
        assert!(!window_looking().0);
        let req = Request::post(format!("{SERVICE_PATH}Watch"))
            .header("content-type", "application/connect+proto")
            .header(VIEWER_HEADER, "1")
            .body(Full::new(Bytes::from_static(&[0, 0, 0, 0, 0])))
            .unwrap();
        let res = h.call(req).await;
        assert_eq!(res.status(), 200);
        assert!(window_looking().0, "a window's open call is not looking");
        let mut body = res.into_body();
        let first =
            tokio::time::timeout(std::time::Duration::from_secs(10), body.frame()).await.unwrap().unwrap().unwrap();
        let data = first.into_data().unwrap();
        assert_eq!(data[0], 0, "first frame: a message");
        let m = lv1::WatchResponse::decode_from_slice(&data[5..]).unwrap();
        assert!(m.reset);
        drop(body);
        assert!(!window_looking().0, "the window's call went, yet it looks");
        d.close();
    }
}
