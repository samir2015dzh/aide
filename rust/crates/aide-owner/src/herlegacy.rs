//! `herlegacy.go`: what a machine that ran Her once may still hold, and
//! the owner's devices still clear away: her data there, erased when the
//! owner removes the machine (or its device) and asks for it, and the
//! grants she held, revoked with the machine.
//!
//! The steps of the owner's store that made Her's tables stay where they
//! were (the store counts its steps): a store made before keeps its place,
//! and a new one gets the same (empty) tables. Nothing reads or writes
//! them any more but forgetting a removed machine's.

/// `machine.HerOff` and `machine.HerErased`: a machine's answers to being
/// asked to turn Her off; HerErased once her data is erased.
pub(crate) const HER_OFF: &str = "Her is off";
pub(crate) const HER_ERASED: &str = "Her is off, and her data is erased";

/// `herMigrations`.
pub(crate) const MIGRATIONS: &str = r#"
CREATE TABLE her_waiting (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  id TEXT NOT NULL UNIQUE,
  machine_id TEXT NOT NULL,
  bot_id TEXT NOT NULL,
  waiting BLOB NOT NULL
);
CREATE TABLE her_status (
  machine_id TEXT PRIMARY KEY,
  status BLOB NOT NULL
);
"#;

/// `herKeptMigrations`.
pub(crate) const KEPT_MIGRATIONS: &str = r#"
CREATE TABLE her_bots (
  machine_id TEXT PRIMARY KEY,
  bot BLOB NOT NULL
);
CREATE TABLE her_conversations (
  machine_id TEXT PRIMARY KEY,
  snapshot BLOB NOT NULL
);
"#;

/// `herDeliveriesMigrations`.
pub(crate) const DELIVERIES_MIGRATIONS: &str = r#"
CREATE TABLE her_deliveries (
  machine_id TEXT PRIMARY KEY,
  page BLOB NOT NULL
);
"#;

// eraseHerData, herGrants, forgetHer and herErased are in machines.rs,
// with the removal of a machine that calls them.
