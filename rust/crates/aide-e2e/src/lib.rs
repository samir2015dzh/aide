//! What the end-to-end tests are written with: the test runner (`testing`),
//! the programs under test (`program`), the owner's computer with a relay
//! and an agent (`world`), further machines, agents and their messages
//! (`machines`), the app's screen (`screen`), the phone's core (`phone`), an
//! agent product at the MCP gateway (`mcp`), DSH Desktop (`dsh`), and small
//! helpers (`util`, `http`).
//!
//! A test is a `pub fn TestName(t: &T)` in src/cases; it blocks, as a
//! person at a terminal would, and calls the owner's app through `Local`.

pub mod dsh;
pub mod http;
pub mod local;
pub mod machines;
pub mod mcp;
pub mod phone;
pub mod program;
pub mod screen;
pub mod testing;
pub mod util;
pub mod world;

pub use local::{Local, NoMessage, Stream, block};
pub use machines::{Vps, json_doc, look_path, run_input};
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
pub use connectrpc::ConnectError;
pub use serde_json::{Value, json};
