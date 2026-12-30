//! The relay store's migrations, as `pkg/relay/store.go` has them: the same
//! database file is opened by either relay, which runs those it lacks.
//! A test checks them against the Go source.

pub(crate) const MIGRATIONS: &[&str] = &[
    r#"
CREATE TABLE meta (key TEXT PRIMARY KEY, value BLOB NOT NULL);
CREATE TABLE machine_certs (
  machine_id TEXT PRIMARY KEY,
  cert BLOB NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE TABLE grants (
  grant_id TEXT PRIMARY KEY,
  client_id TEXT NOT NULL,
  version INTEGER NOT NULL,
  grant BLOB NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX grants_client ON grants(client_id);
CREATE TABLE pairing (
  code TEXT PRIMARY KEY,
  kind INTEGER NOT NULL,
  request BLOB NOT NULL,
  expires_at INTEGER NOT NULL,
  result BLOB
);
CREATE TABLE connection_log (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  ts INTEGER NOT NULL,
  role INTEGER NOT NULL,
  subject_id TEXT NOT NULL,
  remote TEXT NOT NULL,
  event TEXT NOT NULL
);
"#,
    r#"
ALTER TABLE pairing ADD COLUMN owner_id TEXT NOT NULL DEFAULT '';
ALTER TABLE pairing ADD COLUMN account_hint TEXT NOT NULL DEFAULT '';
"#,
    r#"
CREATE TABLE push_targets (
  device_key_id TEXT PRIMARY KEY,
  target BLOB NOT NULL,
  updated_at INTEGER NOT NULL
);
"#,
    r#"
CREATE TABLE messages (
  id TEXT PRIMARY KEY,
  inbox TEXT NOT NULL,
  sealed BLOB,
  state TEXT NOT NULL,
  state_at INTEGER NOT NULL,
  received_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL
);
CREATE INDEX messages_waiting ON messages(inbox, received_at) WHERE sealed IS NOT NULL;
CREATE TABLE inbox_registrations (
  inbox TEXT PRIMARY KEY,
  registration BLOB NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE TABLE contact_cards (
  client_id TEXT PRIMARY KEY,
  card BLOB NOT NULL,
  device_cert BLOB NOT NULL,
  updated_at INTEGER NOT NULL
);
"#,
    r#"
ALTER TABLE messages ADD COLUMN ring TEXT;
"#,
    r#"
CREATE TABLE erase_orders (
  owner_id TEXT PRIMARY KEY,
  erase_id TEXT NOT NULL,
  erase_order BLOB NOT NULL,
  root_chain BLOB NOT NULL,
  erased_at INTEGER NOT NULL
);
CREATE TABLE erase_acks (
  erase_id TEXT NOT NULL,
  key_id TEXT NOT NULL,
  acked_at INTEGER NOT NULL,
  PRIMARY KEY (erase_id, key_id)
);
"#,
    r#"
DROP TABLE pairing;
CREATE TABLE logins (
  key_id TEXT PRIMARY KEY,
  kind INTEGER NOT NULL,
  label TEXT NOT NULL,
  platform TEXT NOT NULL,
  generation INTEGER NOT NULL,
  logged_in_at INTEGER NOT NULL
);
"#,
    r#"
CREATE TABLE personas (
  persona_id TEXT PRIMARY KEY,
  persona BLOB NOT NULL,
  created_at INTEGER NOT NULL
);
"#,
    r#"
ALTER TABLE messages ADD COLUMN sender TEXT;
"#,
    r#"
CREATE TABLE boundary_policy (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  policy BLOB NOT NULL,
  device_cert BLOB NOT NULL,
  updated_at INTEGER NOT NULL
);
"#,
    r#"
ALTER TABLE messages ADD COLUMN room TEXT NOT NULL DEFAULT '';
"#,
    r#"
ALTER TABLE machine_certs ADD COLUMN name TEXT NOT NULL DEFAULT '';
"#,
];

#[cfg(test)]
mod tests {
    /// The migrations Go's relay released, word for word: a database made by
    /// one of its versions goes on from there. New ones only come after them.
    #[test]
    fn same_as_go() {
        use sha2::{Digest, Sha256};
        let sum = Sha256::digest(super::MIGRATIONS[..12].join(";"));
        let sum: String = sum.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(sum, "94b3008bb1a6bd3f02afd7897dbb4a3889fcd159f64f6e9f31561a95d595d532");
    }
}
