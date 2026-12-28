//! The gateway's tables, as `pkg/mcpgw` makes them: `Schema(false)`, the
//! one migration of `mcp.db` (`sqlitedb.Open` counts it in user_version),
//! and the tables `ensureInboxes` makes when the gateway starts, in its
//! order. A column Go stores as BYTES is a BLOB in SQLite. A test checks
//! them against the Go source.

/// `Schema(false)`.
pub(crate) const MIGRATIONS: &[&str] = &[r#"
CREATE TABLE mcp_clients (
  client_id TEXT PRIMARY KEY,
  source TEXT NOT NULL,
  name TEXT NOT NULL,
  uri TEXT NOT NULL,
  redirect_uris TEXT NOT NULL,
  verified BOOLEAN NOT NULL,
  cache_until BIGINT NOT NULL,
  created_at BIGINT NOT NULL,
  last_used BIGINT NOT NULL
);
CREATE TABLE mcp_authorizations (
  id_hash BLOB PRIMARY KEY,
  client_id TEXT NOT NULL,
  redirect_uri TEXT NOT NULL,
  state TEXT NOT NULL,
  code_challenge TEXT NOT NULL,
  resource TEXT NOT NULL,
  account_id TEXT NOT NULL,
  connection_id TEXT NOT NULL,
  created_at BIGINT NOT NULL,
  expires_at BIGINT NOT NULL
);
CREATE TABLE mcp_connections (
  id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL,
  account_hint TEXT NOT NULL,
  owner_id TEXT NOT NULL,
  client_id TEXT NOT NULL,
  client_name TEXT NOT NULL,
  state TEXT NOT NULL,
  sealed_key BLOB,
  grant_id TEXT NOT NULL,
  grant_signed BLOB,
  root_chain BLOB,
  pairing_code TEXT NOT NULL,
  pairing_expires BIGINT NOT NULL,
  requests_day TEXT NOT NULL,
  requests INTEGER NOT NULL,
  consent_ua TEXT NOT NULL,
  created_at BIGINT NOT NULL,
  approved_at BIGINT NOT NULL,
  last_used BIGINT NOT NULL,
  ended_at BIGINT NOT NULL,
  end_reason TEXT NOT NULL
);
CREATE INDEX mcp_connections_account ON mcp_connections(account_id);
CREATE INDEX mcp_connections_owner ON mcp_connections(owner_id);
CREATE INDEX mcp_connections_state ON mcp_connections(state);
CREATE TABLE mcp_codes (
  hash BLOB PRIMARY KEY,
  connection_id TEXT NOT NULL,
  client_id TEXT NOT NULL,
  redirect_uri TEXT NOT NULL,
  code_challenge TEXT NOT NULL,
  resource TEXT NOT NULL,
  expires_at BIGINT NOT NULL,
  used_at BIGINT NOT NULL
);
CREATE TABLE mcp_tokens (
  hash BLOB PRIMARY KEY,
  kind TEXT NOT NULL,
  connection_id TEXT NOT NULL,
  client_id TEXT NOT NULL,
  family_id TEXT NOT NULL,
  created_at BIGINT NOT NULL,
  expires_at BIGINT NOT NULL,
  rotated_at BIGINT NOT NULL,
  revoked_at BIGINT NOT NULL
);
CREATE INDEX mcp_tokens_connection ON mcp_tokens(connection_id);
CREATE INDEX mcp_tokens_family ON mcp_tokens(family_id);
"#];

/// `ensureInboxes`' tables, each `CREATE TABLE IF NOT EXISTS`.
pub(crate) const ENSURED: &[&str] = &[
    // inboxSchema
    r#"CREATE TABLE IF NOT EXISTS mcp_inboxes (
  connection_id TEXT PRIMARY KEY,
  sealed_key BLOB NOT NULL,
  registered TEXT NOT NULL,
  updated_at BIGINT NOT NULL
)"#,
    // doorbellSchema
    r#"CREATE TABLE IF NOT EXISTS mcp_doorbells (
  owner_id TEXT NOT NULL,
  inbox TEXT NOT NULL,
  name TEXT NOT NULL,
  url TEXT NOT NULL,
  sealed_auth BLOB,
  sealed_secret BLOB NOT NULL,
  broken TEXT NOT NULL,
  last_ring_at BIGINT NOT NULL,
  last_status INTEGER NOT NULL,
  updated_at BIGINT NOT NULL,
  PRIMARY KEY (owner_id, inbox, name)
)"#,
    // ringSchema
    r#"CREATE TABLE IF NOT EXISTS mcp_doorbell_rings (
  owner_id TEXT NOT NULL,
  inbox TEXT NOT NULL,
  name TEXT NOT NULL,
  at BIGINT NOT NULL,
  is_check INTEGER NOT NULL,
  as_name TEXT NOT NULL,
  status INTEGER NOT NULL,
  PRIMARY KEY (owner_id, inbox, name, at)
)"#,
    // wakeLinkSchema
    r#"CREATE TABLE IF NOT EXISTS mcp_wake_links (
  code_hash TEXT PRIMARY KEY,
  owner_id TEXT NOT NULL,
  inbox TEXT NOT NULL,
  name TEXT NOT NULL,
  expires_at BIGINT NOT NULL
)"#,
    // wakeRequestSchema
    r#"CREATE TABLE IF NOT EXISTS mcp_wake_requests (
  code_hash TEXT PRIMARY KEY,
  url TEXT NOT NULL,
  sealed_auth BLOB,
  auth_hint TEXT NOT NULL,
  sealed_secret BLOB
)"#,
    // wakeProblemsSchema
    r#"CREATE TABLE IF NOT EXISTS mcp_wake_problems (
  code_hash TEXT PRIMARY KEY,
  problems TEXT NOT NULL
)"#,
    // doorbellHealthSchema
    r#"CREATE TABLE IF NOT EXISTS mcp_doorbell_health (
  owner_id TEXT NOT NULL,
  inbox TEXT NOT NULL,
  name TEXT NOT NULL,
  failing TEXT NOT NULL,
  step TEXT NOT NULL,
  failures INTEGER NOT NULL,
  PRIMARY KEY (owner_id, inbox, name)
)"#,
    // hookSchema
    r#"CREATE TABLE IF NOT EXISTS mcp_hooks (
  hook_id TEXT PRIMARY KEY,
  owner_id TEXT NOT NULL,
  machine_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  name TEXT NOT NULL,
  token_hash BLOB NOT NULL,
  sealed_secret BLOB,
  created_at BIGINT NOT NULL,
  updated_at BIGINT NOT NULL
)"#,
    // hookReceiptSchema
    r#"CREATE TABLE IF NOT EXISTS mcp_hook_receipts (
  hook_id TEXT NOT NULL,
  receipt_id TEXT NOT NULL,
  dedupe_key TEXT NOT NULL,
  received_at BIGINT NOT NULL,
  source TEXT NOT NULL,
  event TEXT NOT NULL,
  summary TEXT NOT NULL,
  duplicates INTEGER NOT NULL,
  test BOOLEAN NOT NULL,
  PRIMARY KEY (hook_id, receipt_id)
)"#,
];

#[cfg(test)]
mod tests {
    fn go(file: &str) -> String {
        let path = format!("{}/../../../pkg/mcpgw/{file}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(path).unwrap()
    }

    fn quoted<'a>(src: &'a str, start: &str) -> &'a str {
        let i = src.find(start).unwrap_or_else(|| panic!("{start} is gone")) + start.len();
        &src[i..i + src[i..].find('`').unwrap()]
    }

    /// The Go tables, word for word: a table or a migration Go adds must be
    /// added to both.
    #[test]
    fn same_as_go() {
        let store = go("store.go");
        assert_eq!(super::MIGRATIONS, [quoted(&store, "s := `").replace(" BYTES", " BLOB")]);
        // The relay opens mcp.db with that one migration.
        assert!(go("../../cmd/aide-relay/main.go").contains("[]string{mcpgw.Schema(false)}"));
        let inbox = go("inbox.go");
        let head = "for _, schema := range []string{";
        let names = inbox[inbox.find(head).unwrap() + head.len()..].split('}').next().unwrap().to_string();
        let names: Vec<&str> = names.split(',').map(str::trim).collect();
        let files = [go("doorbells.go"), go("hooks.go"), inbox.clone()];
        let mut want = Vec::new();
        for n in names {
            let start = format!("const {n} = `");
            let src = files.iter().find(|f| f.contains(&start)).unwrap_or_else(|| panic!("{n} is gone"));
            want.push(quoted(src, &start).replace(" BYTES", " BLOB"));
        }
        assert_eq!(super::ENSURED, want);
    }
}
