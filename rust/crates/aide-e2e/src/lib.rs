//! What the end-to-end tests are written with: the test runner (`testing`),
//! the programs under test (`program`), the owner's computer with a relay
//! and an agent (`world`), further machines, agents and their messages
//! (`machines`), the app's screen (`screen`), the phone's core (`phone`), an
//! agent product at the MCP gateway (`mcp`), a device, machine or agent that
//! is the test itself (`joined`), DSH Desktop (`dsh`), the coding agents
//! people have (`agents`, `signins`) and what else their computers hold
//! (`worlds`, `fixtures`, and `demo`, the download page's), networks that
//! die and relays of their own (`network`), releases to update to
//! (`releases`), Linux servers (`docker`), and small helpers (`app`, `util`,
//! `http`).
//!
//! A test is a `pub fn TestName(t: &T)` in src/cases; it blocks, as a
//! person at a terminal would, and calls the owner's app through `Local`.

pub mod agents;
pub mod app;
pub mod demo;
pub mod desktop;
pub mod docker;
pub mod dsh;
pub mod fixtures;
pub mod http;
pub mod joined;
pub mod local;
pub mod machines;
pub mod mcp;
pub mod network;
pub mod phone;
pub mod program;
pub mod releases;
pub mod screen;
pub mod signins;
pub mod testing;
pub mod util;
pub mod world;
pub mod worlds;

pub use agents::{antigravity_home, claude_dir, codex, codex_with_threads, fake, find_dir, talk};
pub use app::{in_project, refused};
pub use local::{Local, NoMessage, Stream, block};
pub use machines::{Vps, gemini_env, json_doc, look_path, run_input};
pub use network::{CutProxy, RelayServer};
pub use phone::Phone;
pub use program::{EXE, Out, Proc, bin_dir, command, program, run, run_command, start, start_command};
pub use screen::{Screen, Shown};
pub use testing::{OrFatal, T};
pub use util::*;
pub use world::{ACCOUNT, NO_ENV, OwnerMac, PASSWORD, SessionJson, Setup, login_env};

pub use aide_proto::aide::identity::v1 as iv1;
pub use aide_proto::aide::local::v1 as lv1;
pub use aide_proto::aide::machine::v1 as mv1;
pub use aide_proto::aide::relay::v1 as rv1;
pub use aide_proto::aide::session::v1 as sv1;
pub use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind as EventKind;
pub use connectrpc::{ConnectError, ErrorCode};
pub use serde_json::{Value, json};
