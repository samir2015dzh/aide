//! What a provider and its sessions are, and the data they
//! exchange with the kernel.

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::time::SystemTime;

use aide_proto::aide::identity::v1::AgentSpeed;
use async_trait::async_trait;
use buffa::EnumValue;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};

use crate::{Error, Failure, PlanUsage, Problem};

/// `Info`: a provider on this machine, as a check found it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub name: String,
    pub available: bool,
    pub binary: String,
    pub version: String,
    pub logged_in: bool,
    /// The check could not tell whether it is signed in (logged_in false):
    /// shown as unconfirmed, not as signed out (工单 #108).
    pub login_unconfirmed: bool,
    /// What logged_in rests on when the last run of the agent here decided
    /// it, its own check unable to tell (工单 #180); None when its check
    /// decided.
    pub sign_in_seen: Option<SignInSeen>,
    /// Claude only: the Claude desktop app's settings are on the machine,
    /// and it is signed in. Its sign-in is not the command line's.
    pub desktop_installed: bool,
    pub desktop_signed_in: bool,
    /// The account it is signed in to, as it says it itself (工单 #238);
    /// "" when it does not say. Never read from a credential.
    pub signed_in_as: String,
    /// When the check that found this ended (set by the machine that ran
    /// it); None: Go's zero time.
    pub checked_at: Option<SystemTime>,
    /// Why it is not available; detail, what was printed.
    pub problem: Problem,
    pub detail: String,
    /// Models it offers and its own configuration, as far as it tells.
    pub models: Vec<Model>,
    pub own: Settings,
    /// The session modes it offers (ACP agents).
    pub modes: Vec<Mode>,
    /// When models were found, for an agent whose check keeps what an
    /// earlier one found (DSH's probe, 工单 #166); None when this check
    /// found them.
    pub models_at: Option<SystemTime>,
    /// What the last probe for them failed at, a step's name and never the
    /// agent's words.
    pub models_probe: String,
    /// Models are every model it takes here (Codex lists its own).
    pub all_models: bool,
    /// A model's efforts are known only once it ran here.
    pub some_efforts: bool,
    /// This check did not start the agent to ask for its models (工单
    /// #112); what an earlier check that did found stands for it.
    pub models_skipped: bool,
    /// What this provider truly supports here (工单 #110 / #112); None:
    /// the machine fills truthful defaults.
    pub capabilities: Option<Capabilities>,
    /// The negotiated ACP protocol version, 0 for non-ACP.
    pub protocol_version: u32,
    /// What the agent said of its plan usage when this check asked
    /// (工单 #143); None when it was not asked.
    pub plan_usage: Option<PlanUsage>,
}

/// `Capabilities`: what a provider truly supports, so Aide hides what it
/// does not (工单 #110 / #112). JSON as Go's tags have it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    #[serde(default, skip_serializing_if = "is_false")]
    pub select_model: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub switch_model_in_session: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub select_effort: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub select_mode: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub login_in_aide: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub usage: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fork: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub rollback: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub steer: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub resume: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub images: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub audio: bool,
    /// Aide can sign it out and in afresh (工单 #238).
    #[serde(default, skip_serializing_if = "is_false")]
    pub relogin: bool,
    /// Aide can relaunch the engine keeping the session (工单 #258).
    #[serde(default, skip_serializing_if = "is_false")]
    pub restart: bool,
    /// It can fork a conversation and be held to changing no file
    /// (StartSpec::side).
    #[serde(default, skip_serializing_if = "is_false")]
    pub side_chat: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// `ModelCatalog`: an observation of the models an agent offers in one
/// scope (an opaque session address, or "isolated"), not a machine-wide
/// entitlement.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelCatalog {
    pub scope: String,
    pub source: String,
    pub state: String,
    pub models: Vec<Model>,
    pub default_model: String,
    pub current_model: String,
    pub observed_at: Option<SystemTime>,
    pub expires_at: Option<SystemTime>,
}

/// `Model`: one model an agent offers. resolved is the specific model an
/// alias id runs here (工单 #99); source, where the agent offers it from
/// (工单 #98).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// None: not told (Go's nil); Some(empty): none.
    pub efforts: Option<Vec<String>>,
    pub resolved: String,
    pub source: String,
    pub context_window: u32,
    pub input_cost_per_million: f64,
    pub output_cost_per_million: f64,
}

/// `Mode`: one session mode an agent offers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mode {
    pub id: String,
    pub name: String,
}

/// `Offers`: what an ACP agent's new session offers, and what it runs
/// with unless told.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offers {
    pub models: Vec<Model>,
    pub modes: Vec<Mode>,
    pub own: Settings,
}

/// `Settings`: what a session runs with; empty ones follow the agent's
/// own configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub model: String,
    pub effort: String,
    pub speed: EnumValue<AgentSpeed>,
    /// ACP agents.
    pub mode: String,
}

impl Settings {
    pub fn is_empty(&self) -> bool {
        *self == Settings::default()
    }
}

/// `ToolKind`. Unset is Go's zero value, "".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ToolKind {
    #[default]
    Unset,
    Read,
    Search,
    Edit,
    Shell,
    Network,
    Mcp,
    Other,
}

impl ToolKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ToolKind::Unset => "",
            ToolKind::Read => "read",
            ToolKind::Search => "search",
            ToolKind::Edit => "edit",
            ToolKind::Shell => "shell",
            ToolKind::Network => "network",
            ToolKind::Mcp => "mcp",
            ToolKind::Other => "other",
        }
    }

    /// The kind its name says; Unset for any other.
    pub fn parse(s: &str) -> ToolKind {
        match s {
            "read" => ToolKind::Read,
            "search" => ToolKind::Search,
            "edit" => ToolKind::Edit,
            "shell" => ToolKind::Shell,
            "network" => ToolKind::Network,
            "mcp" => ToolKind::Mcp,
            "other" => ToolKind::Other,
            _ => ToolKind::Unset,
        }
    }
}

impl std::fmt::Display for ToolKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `ToolAction`: a normalized tool call the gate decides on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolAction {
    pub call_id: String,
    pub kind: ToolKind,
    pub name: String,
    /// As given by the agent (absolute or relative).
    pub paths: Vec<String>,
    pub command: String,
    pub summary: String,
    /// The call's arguments as the agent sent them (JSON); empty: none.
    pub raw: Vec<u8>,
}

/// `Decision`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Decision {
    pub allow: bool,
    pub reason: String,
}

impl Decision {
    pub fn allow() -> Decision {
        Decision { allow: true, reason: String::new() }
    }

    pub fn deny(reason: impl Into<String>) -> Decision {
        Decision { allow: false, reason: reason.into() }
    }
}

/// A boxed future, as the dyn traits return them.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

type GateFn = dyn Fn(ToolAction) -> BoxFuture<'static, Decision> + Send + Sync;

/// `Gate`: decides on tool calls; safe for concurrent use. Go's takes a
/// ctx, as it may wait (for the owner, say): here it is async, and giving
/// up the future gives up the decision.
#[derive(Clone)]
pub struct Gate(Arc<GateFn>);

impl Gate {
    /// A gate of a function that decides at once.
    pub fn new(f: impl Fn(&ToolAction) -> Decision + Send + Sync + 'static) -> Gate {
        Gate(Arc::new(move |a: ToolAction| {
            let d = f(&a);
            Box::pin(async move { d }) as BoxFuture<'static, Decision>
        }))
    }

    /// A gate of an async function.
    pub fn new_async<F, Fut>(f: F) -> Gate
    where
        F: Fn(ToolAction) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Decision> + Send + 'static,
    {
        Gate(Arc::new(move |a: ToolAction| Box::pin(f(a)) as BoxFuture<'static, Decision>))
    }

    /// The gate that allows everything (a nil gate, where Go's callers
    /// treat one so).
    pub fn allow_all() -> Gate {
        Gate::new(|_| Decision::allow())
    }

    pub async fn decide(&self, a: ToolAction) -> Decision {
        (self.0)(a).await
    }
}

impl std::fmt::Debug for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Gate")
    }
}

/// `EventKind`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EventKind {
    /// The provider session reference became known.
    #[default]
    Ref = 1,
    AgentMessage,
    ToolCall,
    ToolResult,
    TurnCompleted,
    Error,
    /// The agent asks the user (question); answer with Session::answer.
    Question,
    /// Reply text the agent is still writing (text: the next piece). The
    /// AgentMessage that follows carries all of it.
    AgentDraft,
    /// The agent began a turn by itself, between turns, as work it left
    /// running in the background ended (text: what ended; may be empty).
    /// The turn's events and its TurnCompleted follow (工单 #276).
    Wake,
    /// The work the agent leaves running in the background changed
    /// (tasks: all of it now).
    Background,
    /// The agent compacted its context (工单 #292).
    Compacted,
    /// Where DSH runs the session, where it may be in DSH Desktop (text:
    /// IN_DESKTOP, or BY_ITSELF while DSH Desktop can't).
    RunsIn,
    /// The agent named its conversation (text: the name). generated: a
    /// title it made up, which replaces only Aide's default; else a
    /// rename, which replaces any.
    Title,
}

/// `Question`: a question the agent asks mid-turn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Question {
    /// The provider's handle for answer.
    pub id: String,
    pub items: Vec<QuestionItem>,
}

/// `QuestionItem`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuestionItem {
    pub id: String,
    pub header: String,
    pub text: String,
    pub options: Vec<QuestionOption>,
    pub multi_select: bool,
    /// Free text accepted (always, without options).
    pub allow_other: bool,
    pub secret: bool,
    /// May be left unanswered.
    pub optional: bool,
}

/// `Option`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

/// `Answer`: answers one QuestionItem.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub item_id: String,
    /// Option labels.
    pub selected: Vec<String>,
    pub text: String,
}

/// `Reply`: resolves a question: answers, or (declined) none, with
/// message telling the agent why and what to do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reply {
    pub answers: Vec<Answer>,
    pub declined: bool,
    pub message: String,
}

impl Answer {
    /// `Value`: an answer as one string (工单 #179): the chosen labels in
    /// order, then the typed text, joined with ", ". split_answer reads it
    /// back.
    pub fn value(&self) -> String {
        let mut v = self.selected.clone();
        let t = self.text.trim();
        if !t.is_empty() {
            v.push(t.to_string());
        }
        v.join(", ")
    }
}

/// `SplitAnswer`: reads an answer in Answer::value's encoding back
/// against the item's option labels (工单 #179): exact labels from the
/// front, the longest first; what is left is the typed text.
///
/// Adapted from paseo's splitMultiSelectAnswer
/// (packages/server/src/server/agent/providers/question-card-answer.ts,
/// <https://github.com/getpaseo/paseo>), Apache License 2.0.
pub fn split_answer(answer: &str, labels: &[String]) -> (Vec<String>, String) {
    let mut by_length: Vec<&String> = labels.iter().collect();
    by_length.sort_by_key(|l| std::cmp::Reverse(l.len()));
    let mut selected: Vec<String> = Vec::new();
    let mut rest = answer.to_string();
    while !rest.is_empty() {
        let found = by_length
            .iter()
            .find(|l| !l.is_empty() && !selected.contains(l) && (rest == ***l || rest.starts_with(&format!("{l}, "))));
        let Some(l) = found else { break };
        let l = (*l).clone();
        rest = rest[l.len()..].to_string();
        if let Some(r) = rest.strip_prefix(", ") {
            rest = r.to_string();
        }
        selected.push(l);
    }
    (selected, rest)
}

/// `Usage`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub thinking_tokens: u64,
    pub cost_usd: f64,
    /// How full the context is: the prompt of the turn's last model
    /// request; 0 when the agent does not say. Not a sum.
    pub context_tokens: u64,
    /// How large the agent says its context is (工单 #287); 0: not said.
    pub context_window: u64,
    pub ttft_ms: u64,
    pub streaming_ms: u64,
}

/// `Event`: a normalized provider event. Flat, as Go's: each kind uses
/// the fields its comment names.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Event {
    pub kind: EventKind,

    /// Ref.
    pub r#ref: String,
    /// Ref: the model and reasoning effort the agent says it runs with.
    pub model: String,
    pub effort: String,
    /// Ref of a new ACP session: what it offers.
    pub offers: Option<Offers>,
    /// Ref: the mode the agent says it now runs in, when it differs from
    /// the session's (工单 #200).
    pub mode: String,
    /// Ref: ACP session/fork natively forked StartSpec::fork_ref (工单 #206).
    pub fork_native: bool,

    /// AgentMessage, AgentDraft, TurnCompleted (result), Error.
    pub text: String,

    /// ToolCall, ToolResult.
    pub call_id: String,
    pub tool_kind: ToolKind,
    pub tool_name: String,
    pub summary: String,
    /// ToolCall: set when the gate decided.
    pub decision: Option<Decision>,

    pub is_error: bool,
    pub truncated: bool,
    /// TurnCompleted.
    pub usage: Usage,
    /// TurnCompleted with is_error, Error: why (None: classify text).
    pub failure: Option<Failure>,
    pub question: Option<Question>,

    /// A ToolResult that is the state of a call the agent left running
    /// after it reported it; a later one for the same call replaces it.
    pub background: bool,

    /// Title: the name is one the agent made up itself.
    pub generated: bool,

    /// Background: the work running in the background.
    pub tasks: Vec<String>,
}

/// `Image`: an attached image file to show the agent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Image {
    pub path: String,
    pub media_type: String,
}

/// `File`: an attached file the agent is not shown as an image.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct File {
    pub path: String,
    pub name: String,
    pub media_type: String,
    pub size: i64,
}

/// `Input`: a user message: its text (which lists attached files by
/// path), the attached images and the other attached files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Input {
    pub text: String,
    pub images: Vec<Image>,
    pub files: Vec<File>,
}

/// `StartSpec`: one provider process.
#[derive(Clone, Debug, Default)]
pub struct StartSpec {
    pub work_dir: String,
    /// Names this session for scoped model observations.
    pub model_scope: String,
    pub temp_dir: String,
    pub prompt: String,
    /// With the first prompt.
    pub images: Vec<Image>,
    pub files: Vec<File>,
    /// Directories outside work_dir the agent must be able to read.
    pub read_dirs: Vec<String>,
    pub model: String,
    /// Like model, override the agent's own configuration (Speed: Codex).
    pub effort: String,
    pub speed: EnumValue<AgentSpeed>,
    /// The session mode (ACP agents, Claude Code).
    pub mode: String,
    /// The preset Aide's gate holds the session to whatever its mode
    /// ("": none), for an agent that decides its own calls (工单 #200).
    pub ceiling: String,
    /// Resumes a previous provider session.
    pub resume_ref: String,
    /// A source provider session to fork natively (工单 #206).
    pub fork_ref: String,
    /// The session id for a new Claude session, or the UUID in a new DSH
    /// one's.
    pub new_ref: String,
    /// Scoped auto-allow for ACP sessions (工单 #210): "", "once",
    /// "session".
    pub acp_auto_allow: String,
    /// The session's title, for agents whose apps list sessions by name.
    pub title: String,
    /// title is only Aide's default, which the agent may replace.
    pub auto_title: bool,
    pub env: Vec<String>,
    /// None: every call allowed.
    pub gate: Option<Gate>,
    /// Tools Aide gives the agent, as stdio MCP servers.
    pub mcp_servers: Vec<McpServer>,
    /// Added to the agent's system prompt.
    pub instructions: String,
    /// What a new session is for, for agents whose apps list it apart.
    pub project: String,
    pub requester: String,
    /// A one-off turn the agent keeps nothing of (工单 #222).
    pub ephemeral: bool,
    /// Starts the engine without sending a first prompt (工单 #258).
    pub standby: bool,
    /// A side chat: the agent answers and can change nothing, whatever the
    /// user's own configuration lets it. Only the providers with
    /// Capabilities::side_chat hold it to that.
    pub side: bool,
}

/// `MCPServer`: a stdio MCP server the agent starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpServer {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    /// Sorted by name, as Go's map is iterated where order shows.
    pub env: std::collections::BTreeMap<String, String>,
}

/// Go's `Events()` channel, held by its one reader: `None` once the
/// session ended (the channel closed).
pub type Events = mpsc::Receiver<Event>;

/// The sending half, for providers.
pub type EventSender = mpsc::Sender<Event>;

/// The buffer providers give their event channel, as Go's do (64).
pub const EVENT_BUFFER: usize = 64;

/// A new event channel.
pub fn event_channel() -> (EventSender, Events) {
    mpsc::channel(EVENT_BUFFER)
}

/// Go's `Done() <-chan struct{}`: closed when the process has exited.
/// Cloned freely; a [`DoneSignal`] closes it.
#[derive(Clone, Debug)]
pub struct Done(watch::Receiver<bool>);

impl Done {
    pub fn is_done(&self) -> bool {
        *self.0.borrow()
    }

    /// Returns once done.
    pub async fn wait(mut self) {
        let _ = self.0.wait_for(|d| *d).await;
    }
}

/// What closes a [`Done`].
#[derive(Debug)]
pub struct DoneSignal(watch::Sender<bool>);

impl DoneSignal {
    pub fn new() -> DoneSignal {
        DoneSignal(watch::channel(false).0)
    }

    /// Closes it (again: nothing).
    pub fn close(&self) {
        self.0.send_replace(true);
    }

    pub fn is_done(&self) -> bool {
        *self.0.borrow()
    }

    pub fn done(&self) -> Done {
        Done(self.0.subscribe())
    }
}

impl Default for DoneSignal {
    fn default() -> Self {
        DoneSignal::new()
    }
}

/// `Diagnosis` comes from proc.rs; re-exported here for the trait.
pub use crate::proc::Diagnosis;

/// `Session`: a running provider process. The first turn starts with
/// StartSpec::prompt; send starts the next turn once the previous
/// completed.
#[async_trait]
pub trait Session: Send + Sync {
    async fn send(&self, input: Input) -> Result<(), Error>;
    /// Adds a message to the running turn: its TurnCompleted then comes
    /// only after the agent has handled it. An error means the message was
    /// not taken (no turn is running, or the agent takes no input
    /// mid-turn); the caller delivers it as the next turn instead.
    async fn steer(&self, input: Input) -> Result<(), Error>;
    /// Resolves a question from EventKind::Question; the agent goes on.
    async fn answer(&self, question_id: &str, reply: Reply) -> Result<(), Error>;
    async fn interrupt(&self) -> Result<(), Error>;
    /// Stops the process (gracefully, then by killing its group).
    async fn close(&self) -> Result<(), Error>;
    /// Closed when the process has exited; err then reports why.
    fn done(&self) -> Done;
    fn err(&self) -> Option<Error>;
    fn pgid(&self) -> i32;
    /// When the agent last produced any output, including output that
    /// becomes no event (None: none yet).
    fn last_activity(&self) -> Option<SystemTime>;
    /// What the agent's process is doing now, for the report of a stall.
    fn diagnose(&self) -> Diagnosis;

    /// `AutoAllowSetter` (工单 #210).
    fn as_auto_allow_setter(&self) -> Option<&dyn AutoAllowSetter> {
        None
    }
    /// `ModeSetter` (工单 #170).
    fn as_mode_setter(&self) -> Option<&dyn ModeSetter> {
        None
    }
    /// `ModelSetter` (工单 #296).
    fn as_model_setter(&self) -> Option<&dyn ModelSetter> {
        None
    }
    /// `Steerer` (工单 #302).
    fn as_steerer(&self) -> Option<&dyn Steerer> {
        None
    }
    /// `Titler`.
    fn as_titler(&self) -> Option<&dyn Titler> {
        None
    }
    /// `Backgrounder`.
    fn as_backgrounder(&self) -> Option<&dyn Backgrounder> {
        None
    }
    /// The concrete session, for a provider's own tests and the machine
    /// where Go asserts a type.
    fn as_any(&self) -> &dyn Any;
}

/// What Provider::start gives: the session, and the receiving half of its
/// events.
pub struct Started {
    pub session: Arc<dyn Session>,
    pub events: Events,
}

/// `Provider`.
#[async_trait]
pub trait Provider: Send + Sync {
    fn name(&self) -> String;
    async fn discover(&self, check: crate::Check) -> Info;
    async fn start(&self, spec: StartSpec) -> Result<Started, Error>;

    /// `CapabilitiesProvider`: live negotiated capabilities and protocol
    /// version (an ACP initialize handshake).
    fn observed_capabilities(&self) -> Option<(Capabilities, u32)> {
        None
    }
    /// `ModelCatalogProvider`: scoped observations, without starting
    /// processes (none: the old behaviour).
    fn model_catalogs(&self) -> Vec<ModelCatalog> {
        Vec::new()
    }
    /// `ScopedModels`: what its sessions offer stays with each session.
    fn scoped_models(&self) -> bool {
        false
    }
    /// `FixedModes`: its sessions keep the mode they started with.
    fn modes_fixed(&self) -> bool {
        false
    }
    /// `Archiver`.
    fn as_archiver(&self) -> Option<&dyn Archiver> {
        None
    }
    /// `ArchiveReader`.
    fn as_archive_reader(&self) -> Option<&dyn ArchiveReader> {
        None
    }
    /// `ConversationRollbacker` (工单 #113).
    fn as_rollbacker(&self) -> Option<&dyn ConversationRollbacker> {
        None
    }
    /// `Homed` (工单 #191).
    fn as_homed(&self) -> Option<&dyn crate::Homed> {
        None
    }
    /// `AccountReader` (工单 #294).
    fn as_account_reader(&self) -> Option<&dyn crate::AccountReader> {
        None
    }
    /// `Updater` (工单 #178).
    fn as_updater(&self) -> Option<&dyn crate::Updater> {
        None
    }
    /// The concrete provider (Go's `p.(*acp.Provider)`).
    fn as_any(&self) -> &dyn Any;
}

/// `AutoAllowSetter`: a session whose ACP auto-allow scope can change
/// while it runs (工单 #210).
pub trait AutoAllowSetter: Send + Sync {
    fn set_auto_allow(&self, scope: &str);
}

/// `ModeSetter`: a session whose mode can change while it runs (工单
/// #170): its next tool call is decided by the new one. err_mode_fixed:
/// this agent's mode is set when its process starts.
#[async_trait]
pub trait ModeSetter: Send + Sync {
    async fn set_mode(&self, mode: &str) -> Result<(), Error>;
}

/// `ModelSetter`: a session whose model and effort can change while it
/// runs (工单 #296). set_model gives the efforts the agent offers with the
/// model; None when it says none.
#[async_trait]
pub trait ModelSetter: Send + Sync {
    async fn set_model(&self, model: &str) -> Result<Option<Vec<String>>, Error>;
    async fn set_effort(&self, effort: &str) -> Result<(), Error>;
}

/// `ErrModeFixed`'s text.
pub const ERR_MODE_FIXED: &str = "this agent's mode is chosen when its session starts and can't change while it runs";

/// `ErrModeFixed`: a set_mode on an agent whose mode can't change.
pub fn err_mode_fixed() -> Error {
    Error::new(ERR_MODE_FIXED)
}

/// `Steerer`: a session that knows whether its agent takes a message
/// mid-turn better than its provider's capabilities say (工单 #302).
pub trait Steerer: Send + Sync {
    fn can_steer(&self) -> bool;
}

/// `Titler`: a session that can rename its conversation in the agent's
/// own apps while it runs.
#[async_trait]
pub trait Titler: Send + Sync {
    async fn set_title(&self, title: &str) -> Result<(), Error>;
}

/// `Backgrounder`: a session whose agent can leave work running after a
/// turn; background: some still runs (its idle process is kept).
pub trait Backgrounder: Send + Sync {
    fn background(&self) -> bool;
}

/// `Archiver`: a provider whose apps list its conversations (Codex). env
/// is what the conversation's account gives its processes (工单 #191);
/// None: the system default.
#[async_trait]
pub trait Archiver: Send + Sync {
    async fn archive(&self, r#ref: &str, archived: bool, env: Option<Vec<String>>) -> Result<(), Error>;
}

/// `ArchiveReader`: a provider whose apps keep whether each conversation
/// is archived (工单 #67). archived answers for the refs its apps know;
/// None when its apps are not there.
pub trait ArchiveReader: Send + Sync {
    fn archived(&self, refs: &[String]) -> Option<std::collections::HashMap<String, bool>>;
}

/// `ConversationRollbacker` (工单 #113): whether a provider can roll back
/// its conversation with a workspace checkpoint, and why not.
pub trait ConversationRollbacker: Send + Sync {
    fn can_rollback_conversation(&self) -> (bool, String);
}

// Markdown clean_title drops (Go's \s is [\t\n\f\r ], \w [0-9A-Za-z_], \d
// [0-9]): a line that is only a code fence or a rule, block markers at the
// start, links (keeping their text), ** * ~~ emphasis and code marks.
// Underscores stay.
static MD_SKIP: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"^(```|~~~|(-[\t\n\f\r ]*){3,}$|(\*[\t\n\f\r ]*){3,}$|(_[\t\n\f\r ]*){3,}$)").unwrap()
});
static MD_BLOCK: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"^(#{1,6}[\t\n\f\r ]+|>[\t\n\f\r ]*|[-*+][\t\n\f\r ]+|[0-9]+[.)][\t\n\f\r ]+|\[[ xX]\][\t\n\f\r ]+)+",
    )
    .unwrap()
});
static MD_LINK: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"!?\[([^\]]*)\]\([^)]*\)").unwrap());
static MD_STRONG: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(\*\*|~~)([^\t\n\f\r ](?:.*?[^\t\n\f\r ])?)(\*\*|~~)").unwrap());
static MD_EM: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(^|[^0-9A-Za-z_*])\*([^\t\n\f\r ](?:[^*]*?[^\t\n\f\r ])?)\*").unwrap());
static MD_SPACE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[\t\n\f\r ]+").unwrap());

/// `CleanTitle`: text as one short line for a list: its first line with
/// words in it, without Markdown, wrapping quotes or a final period, cut to
/// 40 characters.
pub fn clean_title(s: &str) -> String {
    for line in s.split('\n') {
        let t = go_trim_space(line);
        if MD_SKIP.is_match(t) {
            continue;
        }
        let t = MD_BLOCK.replace_all(t, "");
        let t = MD_LINK.replace_all(&t, "$1");
        let t = MD_STRONG.replace_all(&t, "$2");
        let t = MD_EM.replace_all(&t, "$1$2");
        let t = t.replace('`', "");
        let t = MD_SPACE.replace_all(go_trim_space(&t), " ").to_string();
        let t = t.trim_end_matches(['。', '.']);
        let t = go_trim_space(t.trim_matches(['"', '\'', '“', '”', '‘', '’', '「', '」']));
        let t = go_trim_space(t.trim_end_matches(['。', '.']));
        if t.is_empty() {
            continue;
        }
        let r: Vec<char> = t.chars().collect();
        if r.len() > 40 {
            return go_trim_space(&r[..40].iter().collect::<String>()).to_string() + "…";
        }
        return t.to_string();
    }
    String::new()
}

/// Go's strings.TrimSpace: Unicode white space, as Rust's trim.
pub(crate) fn go_trim_space(s: &str) -> &str {
    s.trim()
}

/// `SignInSeen`: what a session or a test run of an agent showed of its
/// sign-in: in or out, when, and what it said when it failed so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignInSeen {
    pub signed_in: bool,
    pub at: Option<SystemTime>,
    pub why: String,
}

#[cfg(test)]
mod tests;
