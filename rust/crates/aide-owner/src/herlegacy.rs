//! `herlegacy.go`: what a machine that ran Her once may still hold, and
//! the owner's devices still clear away. Not ported yet (O1.6): only the
//! tables Her kept here, migrations of the profile's database that stay
//! where they were, empty.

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
