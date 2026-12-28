//! `work.go`: the work counts this device keeps of the other machines
//! (docs/work-stats.md §6, §7). Not ported yet (O1.4): only its tables, a
//! migration of the profile's database.

/// `workMigrations`.
pub(crate) const MIGRATIONS: &str = r#"
CREATE TABLE work_machines (
  m INTEGER PRIMARY KEY,
  machine_id TEXT NOT NULL UNIQUE,
  store BLOB NOT NULL,
  seq INTEGER NOT NULL,
  synced_at INTEGER NOT NULL,
  history INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE work_keys (
  m INTEGER NOT NULL,
  k INTEGER NOT NULL,
  client TEXT NOT NULL,
  agent TEXT NOT NULL,
  project_id TEXT NOT NULL,
  PRIMARY KEY (m, k)
) WITHOUT ROWID;
CREATE TABLE work_sessions (
  m INTEGER NOT NULL,
  n INTEGER NOT NULL,
  k INTEGER NOT NULL,
  status INTEGER NOT NULL,
  failed INTEGER NOT NULL,
  PRIMARY KEY (m, n)
) WITHOUT ROWID;
CREATE TABLE work_quarters (
  q INTEGER NOT NULL,
  m INTEGER NOT NULL,
  k INTEGER NOT NULL,
  n INTEGER NOT NULL,
  PRIMARY KEY (q, m, k, n)
) WITHOUT ROWID;
CREATE TABLE work_measures (
  q INTEGER NOT NULL,
  m INTEGER NOT NULL,
  k INTEGER NOT NULL,
  turns INTEGER NOT NULL,
  failed_turns INTEGER NOT NULL,
  input_tokens INTEGER NOT NULL,
  output_tokens INTEGER NOT NULL,
  busy_seconds INTEGER NOT NULL,
  PRIMARY KEY (q, m, k)
) WITHOUT ROWID;
"#;
