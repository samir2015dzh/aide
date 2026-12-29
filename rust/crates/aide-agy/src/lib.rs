//! Antigravity's side of Aide (工单 #320 M5): `internal/agyignore` (the
//! project's `.antigravityignore` rules) and `internal/agytools` (the
//! output slimming Antigravity's tool results get, and its three batch
//! tools: batch_search, apply_edits and quick_outline). `internal/agyapp`
//! (the app itself) is M5.2's, as a module of its own here.

pub mod agyignore;
pub mod agytools;
mod gopath;
