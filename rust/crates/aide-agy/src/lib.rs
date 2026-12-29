//! Antigravity's side of Aide (工单 #320 M5): `internal/agyignore` (the
//! project's `.antigravityignore` rules) and `internal/agytools` (the
//! output slimming Antigravity's tool results get, and its three batch
//! tools: batch_search, apply_edits and quick_outline); and
//! `internal/agyapp` (M5.2): what the app keeps of its conversations.

pub mod agyapp;
pub mod agyignore;
pub mod agytools;
mod gopath;
