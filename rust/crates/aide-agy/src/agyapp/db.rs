//! A conversation's database (conversations/<id>.db), read-only: its steps
//! (type 23 checkpoints included), gen_metadata's ChatModelMetadata rows
//! and trajectory_metadata_blob; and the file:// URIs in it.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use aide_sqlite::rusqlite::{self, Connection, OpenFlags, types::ValueRef};
use regex::Regex;

use super::wire::{self, WireFields};
use super::{
    CHECKPOINT_STEP, ConvItem, ItemKind, PLANNER_RESPONSE_STEP, Time, USER_INPUT_STEP, known_model_enum, unix,
};

#[derive(Clone, Debug, Default)]
pub(crate) struct RawCategoryChild {
    pub label: String,
    pub tokens: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RawCategoryGroup {
    pub key: String,
    pub label: String,
    pub tokens: u64,
    pub children: Vec<RawCategoryChild>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ContextMeta {
    pub used_tokens: u64,
    pub max_tokens: u64,
    pub categories: Vec<RawCategoryGroup>,
}

/// `dbGenRecord`: one gen_metadata row.
#[derive(Clone, Debug, Default)]
pub(crate) struct GenRecord {
    pub idx: i64,
    pub err_text: String,
    pub step_indices: Vec<i64>,
    pub model_name: String,
    pub model_enum: u64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub thinking_tokens: u64,
    pub request_id: String,
    pub ttft_ms: u64,
    pub has_ttft: bool,
    pub streaming_ms: u64,
    pub has_streaming: bool,
    pub context: Option<ContextMeta>,
}

/// `dbStepTiming`: the times in a step's metadata.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct StepTiming {
    pub created: Time,
    pub finished: Time,
    pub completed: Time,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CompactionRecord {
    pub step_idx: i64,
    pub active: bool,
    pub summary_tokens: u64,
    pub at: Time,
}

/// `dbCheckpointUsage`: what a checkpoint step's own request used.
#[derive(Clone, Debug, Default)]
pub(crate) struct CheckpointUsage {
    pub model_name: String,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub thinking_tokens: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct DbParsed {
    pub items: Vec<ConvItem>,
    pub cwd: String,
    pub generations: Vec<GenRecord>,
    pub step_times: HashMap<i64, StepTiming>,
    pub compactions: Vec<CompactionRecord>,
    pub checkpoint_usages: Vec<CheckpointUsage>,
}

/// `sqliteFileURIPath`.
fn sqlite_file_uri_path(path: &str) -> String {
    crate::gopath::to_slash(path).replace('%', "%25").replace('?', "%3F").replace('#', "%23")
}

/// A SQLite error as Go's driver (modernc.org/sqlite) words it.
fn sql_err(e: &rusqlite::Error) -> String {
    match e {
        rusqlite::Error::SqliteFailure(f, msg) => {
            let rc = f.extended_code;
            // SAFETY: sqlite3_errstr returns a static string for any code.
            let s = unsafe { std::ffi::CStr::from_ptr(rusqlite::ffi::sqlite3_errstr(rc)) };
            let s = s.to_string_lossy();
            match msg.as_deref() {
                Some(m) if m != s => format!("{s}: {m} ({rc})"),
                _ => format!("{s} ({rc})"),
            }
        }
        e => e.to_string(),
    }
}

/// `strconv.FormatFloat(v, 'g', -1, 64)`.
fn go_g(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    if v.is_nan() {
        return "NaN".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "+Inf" } else { "-Inf" }.into();
    }
    if !(1e-4..1e6).contains(&v.abs()) {
        let s = format!("{v:e}");
        let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
        let e: i32 = e.parse().unwrap_or(0);
        return format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs());
    }
    format!("{v}")
}

/// The text `database/sql` scans a number into a []byte as.
fn num_bytes(v: ValueRef<'_>) -> Vec<u8> {
    match v {
        ValueRef::Null => Vec::new(),
        ValueRef::Integer(i) => i.to_string().into_bytes(),
        ValueRef::Real(f) => go_g(f).into_bytes(),
        ValueRef::Text(b) | ValueRef::Blob(b) => b.to_vec(),
    }
}

/// A column scanned into `sql.NullInt64`: None for NULL; Err when it
/// holds no integer.
fn null_int(v: ValueRef<'_>, col: usize, name: &str) -> Result<Option<i64>, String> {
    let (s, ty) = match v {
        ValueRef::Null => return Ok(None),
        ValueRef::Integer(i) => return Ok(Some(i)),
        ValueRef::Real(f) => (go_g(f), "float64"),
        ValueRef::Text(b) => (String::from_utf8_lossy(b).into_owned(), "string"),
        ValueRef::Blob(b) => (String::from_utf8_lossy(b).into_owned(), "[]uint8"),
    };
    s.parse::<i64>().map(Some).map_err(|_| {
        format!(
            "sql: Scan error on column index {col}, name {name:?}: converting driver.Value type {ty} ({s:?}) to a int64: invalid syntax"
        )
    })
}

fn table_names(db: &Connection) -> rusqlite::Result<HashSet<String>> {
    let mut st = db.prepare("SELECT name FROM sqlite_master WHERE type='table'")?;
    let rows = st.query_map([], |r| r.get::<_, String>(0))?;
    rows.collect()
}

fn columns(db: &Connection, table: &str) -> rusqlite::Result<HashSet<String>> {
    let mut st = db.prepare("SELECT name FROM pragma_table_info(?)")?;
    let rows = st.query_map([table], |r| r.get::<_, String>(0))?;
    rows.collect()
}

fn quote(id: &str) -> String {
    format!("\"{}\"", id.replace('"', "\"\""))
}

/// `readDBFull`: what the database holds, and why it couldn't be read (with
/// what was read before that).
pub(crate) fn read_db_full(path: &str) -> (Option<DbParsed>, Option<String>) {
    let wal_missing =
        matches!(std::fs::metadata(format!("{path}-wal")), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
    let mode = if wal_missing { "immutable=1" } else { "mode=ro" };
    let uri = format!("file:{}?{mode}", sqlite_file_uri_path(path));
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = match Connection::open_with_flags(&uri, flags) {
        Ok(db) => db,
        Err(e) => return (None, Some(sql_err(&e))),
    };
    if let Err(e) = db.busy_timeout(std::time::Duration::from_millis(2000)) {
        return (None, Some(sql_err(&e)));
    }
    if let Err(e) = db.execute_batch("PRAGMA query_only(1)") {
        return (None, Some(sql_err(&e)));
    }
    let tables = match table_names(&db) {
        Ok(t) => t,
        Err(e) => return (None, Some(sql_err(&e))),
    };
    let mut res = DbParsed::default();
    let err = read_tables(&db, &tables, &mut res);
    (Some(res), err)
}

fn read_tables(db: &Connection, tables: &HashSet<String>, res: &mut DbParsed) -> Option<String> {
    if tables.contains("trajectory_metadata_blob")
        && let Ok(blob) = db.query_row("SELECT data FROM trajectory_metadata_blob WHERE id='main'", [], |r| {
            Ok(num_bytes(r.get_ref(0)?))
        })
    {
        res.cwd = workspace_of(&blob);
    }

    let mut covered_steps: HashSet<i64> = HashSet::new();
    let mut covered_req_ids: HashSet<String> = HashSet::new();
    if tables.contains("gen_metadata") && columns(db, "gen_metadata").is_ok_and(|c| c.contains("data")) {
        let gen_cols = columns(db, "gen_metadata").unwrap_or_default();
        let sel = if gen_cols.contains("idx") { "\"idx\"" } else { "rowid" };
        let q = format!("SELECT {sel}, data FROM \"gen_metadata\" ORDER BY {sel}");
        if let Ok(mut st) = db.prepare(&q)
            && let Ok(mut rows) = st.query([])
        {
            while let Ok(Some(r)) = rows.next() {
                let (Ok(idx), Ok(data)) = (r.get_ref(0), r.get_ref(1)) else { continue };
                let Ok(idx) = null_int(idx, 0, "") else { continue };
                let data = num_bytes(data);
                if data.is_empty() {
                    continue;
                }
                if let Some(g) = decode_gen_metadata(idx.unwrap_or(0), &data) {
                    covered_steps.extend(g.step_indices.iter().copied());
                    if !g.request_id.is_empty() {
                        covered_req_ids.insert(g.request_id.clone());
                    }
                    res.generations.push(g);
                }
            }
        }
    }

    let mut names: Vec<&String> = tables.iter().collect();
    names.sort();
    let mut found: Option<(String, HashSet<String>)> = None;
    for t in names {
        let Ok(cols) = columns(db, t) else { continue };
        if cols.contains("step_type") && cols.contains("step_payload") {
            found = Some((t.clone(), cols));
            break;
        }
    }
    let Some((table, cols)) = found else {
        return Some("no table of steps (step_type, step_payload): this version's format can't be read yet".into());
    };
    let has = |c: &str| cols.contains(c);
    let idx_expr = if has("idx") { "\"idx\"" } else { "rowid" };
    let status_expr = if has("status") { "\"status\"" } else { "NULL" };
    let meta_expr = if has("metadata") { "\"metadata\"" } else { "NULL" };
    let q = format!(
        "SELECT {idx_expr}, step_type, {status_expr}, {meta_expr}, step_payload FROM {} ORDER BY {idx_expr}",
        quote(&table)
    );
    let names = [idx_expr.trim_matches('"'), "step_type", status_expr.trim_matches('"'), meta_expr.trim_matches('"')];
    let mut st = match db.prepare(&q) {
        Ok(st) => st,
        Err(e) => return Some(sql_err(&e)),
    };
    let mut rows = match st.query([]) {
        Ok(r) => r,
        Err(e) => return Some(sql_err(&e)),
    };
    let mut row_num: i64 = 0;
    loop {
        let r = match rows.next() {
            Ok(Some(r)) => r,
            Ok(None) => break,
            Err(e) => return Some(sql_err(&e)),
        };
        let cell = |i: usize| r.get_ref(i).map_err(|e| sql_err(&e));
        let scanned = (|| -> Result<_, String> {
            let raw_idx = null_int(cell(0)?, 0, names[0])?;
            let kind = null_int(cell(1)?, 1, names[1])?;
            let status = null_int(cell(2)?, 2, names[2])?;
            Ok((raw_idx, kind, status, num_bytes(cell(3)?), num_bytes(cell(4)?)))
        })();
        let (raw_idx, kind, status, meta_col, payload) = match scanned {
            Ok(v) => v,
            Err(e) => return Some(e),
        };
        let step_idx = raw_idx.unwrap_or(row_num);
        row_num += 1;

        let meta: &[u8] = if meta_col.is_empty() { wire::bytes_field(&payload, 5).unwrap_or(&[]) } else { &meta_col };
        let timing = decode_step_timing(meta);
        if timing.created.is_some() || timing.completed.is_some() || timing.finished.is_some() {
            res.step_times.insert(step_idx, timing);
        }

        match kind.unwrap_or(0) {
            k @ (USER_INPUT_STEP | PLANNER_RESPONSE_STEP) => {
                if let Some(it) = step_item(k, step_idx, &payload, &timing) {
                    res.items.push(it);
                }
            }
            CHECKPOINT_STEP => {
                let (is_comp, summary_tok) = classify_checkpoint_payload(&payload, status);
                let at = timing.created.or(timing.completed);
                if is_comp {
                    res.compactions.push(CompactionRecord {
                        step_idx,
                        active: status.is_none_or(|s| s == 3),
                        summary_tokens: summary_tok,
                        at,
                    });
                }
                if !meta.is_empty()
                    && !covered_steps.contains(&step_idx)
                    && let Some(cpu) = decode_checkpoint_usage(meta, &res.generations, &mut covered_req_ids)
                {
                    res.checkpoint_usages.push(cpu);
                }
            }
            _ => {}
        }
    }

    // Only the latest checkpoint not cleared stays active.
    let last_active = res.compactions.iter().rposition(|c| c.active);
    for c in res.compactions.iter_mut() {
        c.active = false;
    }
    if let Some(i) = last_active {
        res.compactions[i].active = true;
    }
    None
}

/// `stepItem`: the message in a user (14) or reply (15) step.
fn step_item(kind: i64, step_idx: i64, payload: &[u8], timing: &StepTiming) -> Option<ConvItem> {
    let (nested, texts): (u32, [u32; 2]) = if kind == USER_INPUT_STEP { (19, [2, 1]) } else { (20, [1, 8]) };
    let inner = wire::bytes_field(payload, nested)?;
    let mut text = String::new();
    for n in texts {
        if let Some(b) = wire::bytes_field(inner, n)
            && let Ok(s) = std::str::from_utf8(b)
        {
            text = s.trim().to_string();
            if !text.is_empty() {
                break;
            }
        }
    }
    if kind == USER_INPUT_STEP && !text.is_empty() {
        text = super::transcript::unwrap_user_request(&text);
    }
    if text.is_empty() {
        return None;
    }
    let mut at = timing.created;
    if at.is_none()
        && let Some(meta) = wire::bytes_field(payload, 5)
        && let Some(ts) = wire::bytes_field(meta, 1)
    {
        at = timestamp_of(ts);
    }
    let k = if kind == USER_INPUT_STEP { ItemKind::User } else { ItemKind::Agent };
    Some(ConvItem::new(k, text, at, step_idx))
}

/// `decodeGenMetadata`: a gen_metadata row's ChatModelMetadata.
pub(crate) fn decode_gen_metadata(idx: i64, data: &[u8]) -> Option<GenRecord> {
    let g = wire::parse(data)?;
    let mut rec = GenRecord { idx, err_text: g.first_string(5).trim().to_string(), ..Default::default() };
    // step_indices in field 2: unpacked varints, or packed in bytes.
    rec.step_indices.extend(g.varints(2).map(|v| v as i64));
    for mut packed in g.bytes(2) {
        while let Some((v, l)) = wire::consume_varint(packed) {
            rec.step_indices.push(v as i64);
            packed = &packed[l..];
        }
    }
    let Some(chat) = g.first_bytes(1).and_then(wire::parse) else { return Some(rec) };
    rec.model_enum = chat.varint(3);
    rec.model_name = chat.first_string(21).trim().to_string();
    if rec.model_name.is_empty() {
        rec.model_name = chat.first_string(19).trim().to_string();
    }
    if rec.model_name.is_empty() && rec.model_enum > 0 {
        rec.model_name = known_model_enum(rec.model_enum).to_string();
    }
    for kv in chat.bytes(20) {
        if let Some(kv) = wire::parse(kv)
            && kv.first_string(1) == "request_id"
        {
            rec.request_id = kv.first_string(2);
            break;
        }
    }
    if let Some(u) = chat.first_bytes(4).and_then(wire::parse) {
        rec.input_tokens = u.varint(2);
        rec.output_tokens = u.varint(3);
        rec.cache_read_tokens = u.varint(5);
        rec.cache_write_tokens = u.varint(6);
        rec.thinking_tokens = u.varint(9);
    }
    if let Some(ms) = chat.first_bytes(11).and_then(duration_millis_of) {
        rec.ttft_ms = ms;
        rec.has_ttft = true;
    }
    if let Some(ms) = chat.first_bytes(12).and_then(duration_millis_of) {
        rec.streaming_ms = ms;
        rec.has_streaming = true;
    }
    if let Some(start) = chat.first_bytes(9).and_then(wire::parse)
        && let Some(ctx) = start.first_bytes(10).and_then(wire::parse)
    {
        let (max_tok, used_tok) = (ctx.varint(4), ctx.varint(1));
        if max_tok > 0 || used_tok > 0 {
            let mut cm = ContextMeta { used_tokens: used_tok, max_tokens: max_tok, categories: Vec::new() };
            if let Some(bd) = ctx.first_bytes(3).and_then(wire::parse) {
                for (gi, gb) in bd.bytes(1).enumerate() {
                    let Some(gw) = wire::parse(gb) else { continue };
                    let mut grp = RawCategoryGroup {
                        key: format!("group-{gi}"),
                        label: gw.first_string(1).trim().to_string(),
                        tokens: gw.varint(4),
                        children: Vec::new(),
                    };
                    for cb in gw.bytes(5) {
                        if let Some(ch) = wire::parse(cb) {
                            grp.children.push(RawCategoryChild {
                                label: ch.first_string(1).trim().to_string(),
                                tokens: ch.varint(3),
                            });
                        }
                    }
                    cm.categories.push(grp);
                }
            }
            rec.context = Some(cm);
        }
    }
    Some(rec)
}

/// `durationMillisOf`: a google.protobuf.Duration in milliseconds.
fn duration_millis_of(b: &[u8]) -> Option<u64> {
    let wf = wire::parse(b)?;
    let (s, n) = (wf.first_varint(1), wf.first_varint(2));
    if s.is_none() && n.is_none() {
        return None;
    }
    Some(s.unwrap_or(0).wrapping_mul(1000).wrapping_add(n.unwrap_or(0) / 1_000_000))
}

/// `decodeStepTiming`.
fn decode_step_timing(meta: &[u8]) -> StepTiming {
    let Some(wf) = (!meta.is_empty()).then(|| wire::parse(meta)).flatten() else { return StepTiming::default() };
    let at = |n: u32| wf.first_bytes(n).and_then(timestamp_of);
    StepTiming { created: at(1), finished: at(7), completed: at(8) }
}

/// `estimateTextTokens`.
pub(crate) fn estimate_text_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    let (mut cjk, mut total) = (0u64, 0u64);
    for r in text.chars() {
        total += 1;
        let r = r as u32;
        if (0x4e00..=0x9fff).contains(&r)
            || (0x3400..=0x4dbf).contains(&r)
            || (0x3000..=0x303f).contains(&r)
            || (0xff00..=0xffef).contains(&r)
        {
            cjk += 1;
        }
    }
    let est = (cjk as f64 * 1.15 + (total - cjk) as f64 / 3.8).ceil();
    if est <= 0.0 { 0 } else { est as u64 }
}

/// `classifyCheckpointPayload`: whether a checkpoint step is a compaction,
/// and about how many tokens its summary holds.
fn classify_checkpoint_payload(payload: &[u8], status: Option<i64>) -> (bool, u64) {
    let cleared = status == Some(5);
    if !payload.is_empty()
        && let Some(wf) = wire::parse(payload)
    {
        if let Some(cp) = wf.first_bytes(30).and_then(wire::parse) {
            let summary = cp.first_string(5);
            if summary.is_empty() {
                return (false, 0);
            }
            let mut toks = estimate_text_tokens(&summary);
            for req in cp.bytes(30) {
                if let Some(r) = wire::parse(req) {
                    toks += estimate_text_tokens(&r.first_string(1));
                }
            }
            toks += cp.bytes(14).count().min(200) as u64 * 35;
            if toks > 0 && toks < 500 {
                toks = 500;
            }
            return (true, toks);
        }
        return (cleared, 0);
    }
    (cleared, 0)
}

/// `decodeCheckpointUsage`: the request a checkpoint step made, when no
/// generation counted it.
fn decode_checkpoint_usage(meta: &[u8], gens: &[GenRecord], covered: &mut HashSet<String>) -> Option<CheckpointUsage> {
    let wf = wire::parse(meta)?;
    let mut usage: Option<WireFields<'_>> = None;
    if let Some(u9) = wf.first_bytes(9).and_then(wire::parse)
        && (u9.varint(2) > 0 || u9.varint(3) > 0 || u9.varint(5) > 0)
    {
        usage = Some(u9);
    }
    if usage.is_none()
        && let Some(f28) = wf.first_bytes(28).and_then(wire::parse)
    {
        usage = f28.first_bytes(2).and_then(wire::parse);
    }
    let usage = usage?;
    let (model_enum, in_tok, out_tok, cache_tok, think_tok) =
        (usage.varint(1), usage.varint(2), usage.varint(3), usage.varint(5), usage.varint(9));
    let mut req_id = usage.first_string(7);
    if req_id.is_empty() {
        req_id = usage.first_string(11);
    }
    if req_id.is_empty() {
        req_id = wf.first_string(35);
    }
    if in_tok.wrapping_add(out_tok).wrapping_add(cache_tok) == 0 || (!req_id.is_empty() && covered.contains(&req_id)) {
        return None;
    }
    if !req_id.is_empty() {
        covered.insert(req_id);
    }
    let mut model_name = known_model_enum(model_enum).to_string();
    if model_name.is_empty()
        && let Some(g) = gens.iter().rev().find(|g| !g.model_name.is_empty())
    {
        model_name = g.model_name.clone();
    }
    Some(CheckpointUsage {
        model_name,
        input_tokens: in_tok,
        cache_read_tokens: cache_tok,
        output_tokens: out_tok,
        thinking_tokens: think_tok,
    })
}

/// `timestampOf`: a google.protobuf.Timestamp's seconds (1) and nanos (2);
/// zero when it has no seconds.
pub(crate) fn timestamp_of(mut b: &[u8]) -> Time {
    let (mut secs, mut nanos) = (0u64, 0u64);
    while !b.is_empty() {
        let Some((num, typ, l)) = wire::consume_tag(b) else { break };
        b = &b[l..];
        if typ == wire::VARINT {
            let Some((v, l)) = wire::consume_varint(b) else { break };
            match num {
                1 => secs = v,
                2 => nanos = v,
                _ => {}
            }
            b = &b[l..];
            continue;
        }
        let Some(l) = wire::consume_field_value(num, typ, b) else { break };
        b = &b[l..];
    }
    if secs == 0 || nanos >= 1_000_000_000 {
        return None;
    }
    unix(secs as i64, nanos as i64)
}

/// `workspaceOf`: the folder a conversation works in, from its metadata: a
/// file:// URI in field 7, or in any repeated field 1's field 1 or 2.
pub(crate) fn workspace_of(blob: &[u8]) -> String {
    if let Some(b) = wire::bytes_field(blob, 7) {
        let p = file_path(&String::from_utf8_lossy(b));
        if !p.is_empty() {
            return p;
        }
    }
    let Some(wf) = wire::parse(blob) else { return String::new() };
    for inner in wf.bytes(1) {
        for n in [1, 2] {
            if let Some(b) = wire::bytes_field(inner, n) {
                let p = file_path(&String::from_utf8_lossy(b));
                if !p.is_empty() {
                    return p;
                }
            }
        }
    }
    String::new()
}

fn is_hex(c: u8) -> bool {
    c.is_ascii_hexdigit()
}

fn unhex(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => c - b'A' + 10,
    }
}

#[derive(PartialEq)]
enum Mode {
    Path,
    Host,
    Other,
}

/// `url.unescape`: None for a bad escape (or, in a host, a character a host
/// can't hold).
fn unescape(s: &str, mode: Mode) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if i + 2 >= b.len() || !is_hex(b[i + 1]) || !is_hex(b[i + 2]) {
                return None;
            }
            if mode == Mode::Host && unhex(b[i + 1]) < 8 && &s[i..i + 3] != "%25" {
                return None;
            }
            out.push(unhex(b[i + 1]) << 4 | unhex(b[i + 2]));
            i += 3;
            continue;
        }
        if mode == Mode::Host && b[i] < 0x80 && host_char_escapes(b[i]) {
            return None;
        }
        out.push(b[i]);
        i += 1;
    }
    Some(out)
}

/// `shouldEscape(c, encodeHost)`.
fn host_char_escapes(c: u8) -> bool {
    !(c.is_ascii_alphanumeric() || b"!$&'()*+,;=:[]<>\"-_.~".contains(&c))
}

fn valid_optional_port(p: &str) -> bool {
    p.is_empty() || p.strip_prefix(':').is_some_and(|d| d.bytes().all(|c| c.is_ascii_digit()))
}

/// The host and path `url.Parse` reads from a file:// URI; None when it
/// refuses it.
fn parse_file_uri(uri: &str) -> Option<(String, String)> {
    let (u, frag) = uri.split_once('#').unwrap_or((uri, ""));
    if u.bytes().any(|c| c < 0x20 || c == 0x7f) {
        return None;
    }
    unescape(frag, Mode::Other)?;
    let rest = u.strip_prefix("file:")?;
    let rest = if rest.ends_with('?') && rest.matches('?').count() == 1 {
        &rest[..rest.len() - 1]
    } else {
        rest.split_once('?').map_or(rest, |(r, _)| r)
    };
    let rest = rest.strip_prefix("//")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let host = match authority.rfind('@') {
        Some(i) => {
            let user = &authority[..i];
            let ok = user.bytes().all(|c| c.is_ascii_alphanumeric() || b"-._:~!$&'()*+,;=%@".contains(&c));
            if !ok {
                return None;
            }
            unescape(user, Mode::Other)?;
            &authority[i + 1..]
        }
        None => authority,
    };
    let host = if host.starts_with('[') {
        let i = host.rfind(']')?;
        if !valid_optional_port(&host[i + 1..]) {
            return None;
        }
        unescape(host, Mode::Host)?
    } else {
        if let Some(i) = host.rfind(':')
            && !valid_optional_port(&host[i..])
        {
            return None;
        }
        unescape(host, Mode::Host)?
    };
    let path = unescape(path, Mode::Path)?;
    Some((String::from_utf8_lossy(&host).into_owned(), String::from_utf8_lossy(&path).into_owned()))
}

/// `filePath`: the local path a file:// URI names; "" for anything else.
pub(crate) fn file_path(uri: &str) -> String {
    static DRIVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/[A-Za-z]:").unwrap());
    if !uri.starts_with("file://") {
        return String::new();
    }
    let Some((host, p)) = parse_file_uri(uri) else { return String::new() };
    if p.is_empty() {
        return String::new();
    }
    if DRIVE.is_match(&p) {
        return p[1..].replace('/', "\\");
    }
    if !host.is_empty() && host != "localhost" {
        return format!("\\\\{host}{}", p.replace('/', "\\"));
    }
    p
}
