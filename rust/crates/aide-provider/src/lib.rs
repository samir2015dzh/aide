//! The interface between the session kernel and the coding-agent CLIs
//! (Go's `internal/provider`): what a provider is, what a running session
//! of one gives and takes, and the process plumbing they share. Each agent
//! (Claude Code, Codex, the ACP agents) is a module of its own in later
//! batches (工单 #320 M2); the in-process fake is here (feature `fake`),
//! and so is the conformance suite every provider runs (feature
//! `testkit`, Go's providertest).
//!
//! # The trait, and how Go's channels map to it
//!
//! A [`Provider`] discovers its agent ([`Provider::discover`]) and starts
//! sessions ([`Provider::start`]). A started session comes back as a
//! [`Started`]: the [`Session`] (shared, `Arc<dyn Session>`) and its
//! [`Events`], the receiving half of Go's `Events()` channel, owned by the
//! one reader (the kernel). Go closes that channel when the session ends;
//! here `recv` returns `None` then.
//!
//! - `Done() <-chan struct{}` is [`Session::done`], a [`Done`] handle:
//!   cloned freely, awaited ([`Done::wait`]) in a `select!` beside the
//!   events, or polled ([`Done::is_done`]). `Err()` is [`Session::err`],
//!   read once it is done.
//! - `Send`, `Steer`, `Answer`, `Interrupt` and `Close` are async methods.
//!   Go's `ctx` is the future: dropping it gives up the call. A deadline
//!   is the caller's `tokio::time::timeout`.
//! - Go's optional interfaces (a type assertion `s.(ModeSetter)`) are
//!   `as_*` methods returning `Option<&dyn …>` (None: the agent has no
//!   such thing), or, where Go's interface only answers a bool
//!   (`ScopedModels`, `FixedModes`), a method defaulting to false. A
//!   concrete type the machine asks for (`*acp.Provider`) is
//!   [`Provider::as_any`].
//! - A [`Gate`] is async (Go's takes a ctx: it may wait for someone): a
//!   provider awaits [`Gate::decide`] before running a call. [`Gate::new`]
//!   makes one of a plain function.
//! - Context values a check carries (`OnPurpose`, `AskUsage`) and its
//!   deadline are a [`Check`] passed to `discover`.
//! - A Go `error` is an [`Error`]: its text as Go words it, the
//!   [`Failure`] it carries when it knows why (`FailureError`, kept
//!   through [`Error::wrap`] as `%w` keeps it), and a process's exit code.
//! - A provider makes the pair with [`event_channel`] (buffer
//!   [`EVENT_BUFFER`], as Go's `make(chan Event, 64)`): a full buffer makes
//!   the provider wait (`send().await`), as Go's send blocks, so the
//!   kernel's pace holds the agent back. The provider drops its sender
//!   (Go's `close(events)`) when the session ends, and sets `err()` before
//!   it signals done, so a reader that sees done may read `err()`.
//!
//! # Processes
//!
//! An agent's CLI runs as a [`Proc`] (Go's `proc`), started through
//! aide-proc in its own process group: [`SpawnMode::Exec`] (fork and exec,
//! Linux's default), `Spawn` (posix_spawn) or `Helper` (a spawn helper
//! process, macOS's default once [`use_spawn_helpers`] has set them, as
//! aided does at start). Its stdout is read line by line ([`Proc::lines`],
//! at most [`MAX_LINE`] a line); its stderr's tail is kept for
//! [`Proc::diagnose`] and errors. [`Proc::stop`] ends the whole tree:
//! the group, then the descendants that left it (setsid tools), which a
//! tracker (Linux's /proc, every second) has kept a list of.
//! [`kill_group`] is Go's `KillGroup` (TERM, five seconds, then KILL);
//! [`kill_tree`] the recovery after a daemon crash, which checks a stored
//! start time before it kills anything.

mod accountread;
mod attached;
mod error;
mod failure;
mod home;
mod passive;
mod planusage;
mod presets;
mod probe;
mod proc;
mod resolve;
mod runningapp;
mod tooltitle;
mod tree;
mod types;
mod update;

pub mod gitreadonly;

#[cfg(feature = "fake")]
pub mod fake;
#[cfg(feature = "fake")]
mod mcpclient;

#[cfg(feature = "testkit")]
pub mod conformance;

#[cfg(feature = "acp")]
pub mod acp;

pub use accountread::{AccountReader, AccountReading};
pub use attached::{ATTACHED_LIST, SHOWN_AS_IMAGE, attached_files};
pub use error::Error;
pub use failure::{
    Failure, classify, fail, failure_of, from_http_status, is_resume_rejected, provider_of, redact, retryable,
};
pub use home::{Home, Homed};
pub use passive::Check;
pub use planusage::{PlanUsage, USAGE_FAILED, USAGE_NONE, UsageWindow};
pub use presets::{
    PRESET_FULL_ACCESS, PRESET_READ_ONLY, PRESET_WORKSPACE_WRITE, apply_edits_verify, clean_workspace, inside_dir,
    live_preset_gate, parse_file_uri, preset_gate, preset_modes, resolve_path,
};
pub use probe::{Problem, app_without_cli, exists, probe, probe_env, search_path};
#[cfg(unix)]
pub use proc::use_spawn_helpers;
pub use proc::{
    Diagnosis, KEPT_OUTPUT, MAX_LINE, Proc, RunOutput, SpawnMode, dedup_env, keep_output, kill_group, look_path,
    run_command, run_command_until, truncate,
};
pub use runningapp::running_app;
pub use tooltitle::{aide_mcp_tool_name, batch_tool_name, tool_title};
pub use tree::{kill_tree, proc_start};
pub use types::*;
pub use update::{UpdateCheck, UpdateState, Updater, compare_release};

#[cfg(feature = "npm")]
mod npm;
#[cfg(feature = "npm")]
pub use npm::{npm_latest, npm_latest_from};

#[cfg(feature = "claude")]
pub mod claude;

#[cfg(any(feature = "omp", feature = "pi", feature = "zcode"))]
mod cliagent;
#[cfg(feature = "codex")]
pub mod codex;
#[cfg(feature = "omp")]
pub mod omp;
#[cfg(feature = "pi")]
pub mod pi;
#[cfg(any(feature = "omp", feature = "pi"))]
mod pirpc;
#[cfg(feature = "zcode")]
pub mod zcode;

// 工单 #320 M6.1: Windows (job objects, npm's and Volta's shims, Windows'
// own record of installed apps, reparse points, running apps).
#[cfg(windows)]
mod proc_windows;
#[cfg(windows)]
mod resolve_windows;
#[cfg(windows)]
mod runningapp_windows;
#[cfg(any(windows, test))]
mod shim;
mod winapps;
pub use proc::{group_pids, metrics, startable};
pub use winapps::{
    WindowsApp, running_executables, store_package_named, windows_app_dirs, windows_program, windows_store_packages,
};

// 工单 #320 M6.2: macOS's process table.
#[cfg(target_os = "macos")]
mod proctable_darwin;
