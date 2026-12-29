//! `agyfixture`: writes conversations as the Antigravity app keeps them,
//! for tests (of this crate's and of others').

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use aide_sqlite::rusqlite::{Connection, params};

fn varint(b: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        b.push((v as u8) | 0x80);
        v >>= 7;
    }
    b.push(v as u8);
}

/// protowire's AppendTag and the value: a varint field.
pub fn pb_varint(mut b: Vec<u8>, num: u32, v: u64) -> Vec<u8> {
    varint(&mut b, u64::from(num) << 3);
    varint(&mut b, v);
    b
}

/// A length-delimited field.
pub fn pb_bytes(mut b: Vec<u8>, num: u32, v: &[u8]) -> Vec<u8> {
    varint(&mut b, (u64::from(num) << 3) | 2);
    varint(&mut b, v.len() as u64);
    b.extend_from_slice(v);
    b
}

/// A time's seconds and nanoseconds since 1970 (Go's Unix and Nanosecond).
pub fn unix_parts(at: SystemTime) -> (i64, u32) {
    match at.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(e) => {
            let d = e.duration();
            let (s, n) = (d.as_secs() as i64, d.subsec_nanos());
            if n == 0 { (-s, 0) } else { (-s - 1, 1_000_000_000 - n) }
        }
    }
}

/// A step's payload as the app writes it: the message in field nested (its
/// text in field text), the time in field 5's field 1.
pub fn step(nested: u32, text: u32, msg: &str, at: SystemTime) -> Vec<u8> {
    let inner = pb_bytes(pb_varint(Vec::new(), 3, 7), text, msg.as_bytes()); // field 3: one not read
    let (secs, nanos) = unix_parts(at);
    let ts = pb_varint(pb_varint(Vec::new(), 1, secs as u64), 2, u64::from(nanos));
    let meta = pb_bytes(Vec::new(), 1, &ts);
    let p = pb_bytes(pb_varint(Vec::new(), 1, 1), 5, &meta);
    pb_bytes(p, nested, &inner)
}

/// A conversation database in folder (the app's), WAL, its steps in idx
/// order ([step type, payload]), the folder it works in as a file:// URI in
/// its metadata; left open, as with the app running, while the connection
/// is kept.
pub fn db(folder: &Path, id: &str, workspace: &str, steps: &[(i64, Vec<u8>)]) -> Connection {
    let path = folder.join("conversations").join(format!("{id}.db"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = Connection::open(&path).unwrap();
    db.pragma_update(None, "journal_mode", "WAL").unwrap();
    db.execute_batch(
        "CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, step_payload BLOB);
         CREATE TABLE trajectory_meta (trajectory_id TEXT, cascade_id TEXT);
         CREATE TABLE trajectory_metadata_blob (id TEXT PRIMARY KEY, data BLOB);",
    )
    .unwrap();
    let blob = pb_bytes(Vec::new(), 7, workspace.as_bytes());
    db.execute("INSERT INTO trajectory_metadata_blob VALUES ('main', ?)", params![blob]).unwrap();
    // Inserted out of order: idx is the order.
    for (i, (kind, payload)) in steps.iter().enumerate().rev() {
        db.execute("INSERT INTO steps VALUES (?, ?, ?)", params![i as i64, kind, payload]).unwrap();
    }
    db
}

/// One message of a conversation: the owner's, or a reply.
pub struct Turn<'a> {
    pub user: bool,
    pub text: &'a str,
    pub at: SystemTime,
}

/// A conversation with turns in its database, its title in annotations.
pub fn conversation(folder: &Path, id: &str, title: &str, workspace: &str, turns: &[Turn<'_>]) -> Connection {
    let steps: Vec<(i64, Vec<u8>)> = turns
        .iter()
        .map(|t| if t.user { (14, step(19, 2, t.text, t.at)) } else { (15, step(20, 1, t.text, t.at)) })
        .collect();
    let conn = db(folder, id, workspace, &steps);
    if !title.is_empty() {
        let p = folder.join("annotations").join(format!("{id}.pbtxt"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, format!("title: \"{title}\"\n")).unwrap();
    }
    conn
}
