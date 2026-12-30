//! What the end-to-end tests are written with: the test runner (`testing`),
//! the programs under test (`program`), the owner's computer with a relay
//! and an agent (`world`), and small helpers (`util`).
//!
//! A test is a `pub fn TestName(t: &T)` in src/cases; it blocks, as a
//! person at a terminal would, and calls the owner's app through `Local`.

pub mod local;
pub mod program;
pub mod testing;
pub mod util;
pub mod world;

pub use local::{Local, Stream, block};
pub use program::{Out, Proc, bin_dir, run, start};
pub use testing::{OrFatal, T};
pub use util::*;
pub use world::{OwnerMac, SessionJson, Setup};

pub use aide_proto::aide::identity::v1 as iv1;
pub use aide_proto::aide::local::v1 as lv1;
pub use aide_proto::aide::machine::v1 as mv1;
pub use aide_proto::aide::relay::v1 as rv1;
pub use aide_proto::aide::session::v1 as sv1;
pub use connectrpc::ConnectError;
pub use serde_json::{Value, json};
