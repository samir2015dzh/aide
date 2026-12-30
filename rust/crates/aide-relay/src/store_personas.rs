//! The contacts of the relay's one owner in the store (`Personas`, `Persona`, `PutPersona`, `DeletePersona`).

use std::time::{SystemTime, UNIX_EPOCH};

use aide_identity::pb::Persona;
use aide_sqlite::Cached as _;
use buffa::Message;
use rusqlite::{OptionalExtension, params};

use crate::store::{Result, Store};

fn unix_nano(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i64,
        Err(e) => -(e.duration().as_nanos() as i64),
    }
}

impl Store {
    /// The contacts in the order added. created_at is the clock's, which on
    /// Windows ticks coarsely: two added one after the other can have the
    /// same, and the persona ids are random, so the row's rowid (which grows
    /// as rows are inserted, and an update keeps) breaks the tie.
    pub fn personas(&self) -> Result<Vec<Persona>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare_cached("SELECT persona FROM personas ORDER BY created_at, rowid")?;
        let rows = st.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
        let mut out = Vec::new();
        for b in rows {
            out.push(Persona::decode_from_slice(&b?)?);
        }
        Ok(out)
    }

    /// The contact of that id; None for none.
    pub fn persona(&self, id: &str) -> Result<Option<Persona>> {
        let b: Option<Vec<u8>> = {
            let db = self.db.lock().unwrap();
            db.query_row_cached("SELECT persona FROM personas WHERE persona_id=?", [id], |r| r.get(0)).optional()?
        };
        let p = match b {
            Some(b) => Some(Persona::decode_from_slice(&b)?),
            None => None,
        };
        self.during("persona")?;
        Ok(p)
    }

    /// Adds a contact or changes one (keeping when it was added).
    pub fn put_persona(&self, p: &Persona) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute_cached(
            "INSERT INTO personas(persona_id, persona, created_at) VALUES(?,?,?)
ON CONFLICT(persona_id) DO UPDATE SET persona=excluded.persona",
            params![p.persona_id, p.encode_to_vec(), unix_nano(SystemTime::now())],
        )?;
        Ok(())
    }

    pub fn delete_persona(&self, id: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute_cached("DELETE FROM personas WHERE persona_id=?", [id])?;
        Ok(())
    }
}
