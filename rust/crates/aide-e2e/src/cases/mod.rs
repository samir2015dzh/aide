//! The tests, a file for each subject. build.rs makes the table of them.

pub mod android_receipts277;
pub mod applogin;
pub mod auth;
pub mod batche;
#[cfg(unix)]
pub mod batchj_login;
pub mod dsh_mesh;
#[cfg(unix)]
pub mod relogin;
pub mod replica;
pub mod repo;
pub mod restart_queued;
pub mod revoke;
pub mod sessionlist;
pub mod steererror;
