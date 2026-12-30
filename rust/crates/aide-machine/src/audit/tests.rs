use super::*;

#[test]
fn the_chain_verifies_and_a_change_breaks_it() {
    let dir = tempfile::tempdir().unwrap();
    let key = SoftwareKey::generate();
    let a = Audit::default();
    a.open(dir.path(), Some(key.clone())).unwrap();
    for i in 0..150 {
        a.log(AuditRecord { kind: "tool".into(), detail: format!("<call {i}> & more"), ..Default::default() });
    }
    a.close();
    // 150 records and the checkpoint after the 100th.
    assert_eq!(verify_audit(dir.path(), std::slice::from_ref(&key)), (151, None));
    // Reopened, it goes on from the last record.
    let b = Audit::default();
    b.open(dir.path(), Some(key.clone())).unwrap();
    b.log(AuditRecord { kind: "paired".into(), ..Default::default() });
    b.close();
    assert_eq!(verify_audit(dir.path(), std::slice::from_ref(&key)), (152, None));
    // Another key's checkpoint is refused; no keys checks the chain only.
    let other = SoftwareKey::generate();
    assert_eq!(verify_audit(dir.path(), &[other]).1.as_deref(), Some("bad checkpoint signature at seq 101"));
    assert_eq!(verify_audit(dir.path(), &[]), (152, None));
    // HTML's characters are escaped as Go's json.Marshal escapes them.
    let f = files(dir.path()).pop().unwrap();
    let text = std::fs::read_to_string(&f).unwrap();
    assert!(text.contains(r#""detail":"\u003ccall 0\u003e \u0026 more""#), "{text}");
    // A record changed breaks the chain at its seq.
    std::fs::write(&f, text.replacen("call 5", "call X", 1)).unwrap();
    let (n, err) = verify_audit(dir.path(), &[]);
    assert_eq!((n, err.unwrap()), (5, format!("{}: chain broken at seq 6", f.to_string_lossy())));
}

#[test]
fn a_closed_log_drops_records() {
    let a = Audit::default();
    a.log(AuditRecord { kind: "tool".into(), ..Default::default() });
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(verify_audit(dir.path(), &[]), (0, None));
}

/// A record that could not be written leaves nothing of itself, and the
/// next takes its place in the chain.
#[test]
fn a_failed_write_leaves_the_log_whole() {
    /// A disk that is full half-way.
    struct Half(std::fs::File);
    impl Write for Half {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            if b.len() < 10 {
                return Err(std::io::Error::other("no space left on device"));
            }
            self.0.write(&b[..b.len() / 2])
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let a = Audit::default();
    a.open(dir.path(), None).unwrap();
    let log = |a: &Audit, kind: &str| a.log(AuditRecord { kind: kind.into(), ..Default::default() });
    log(&a, "one");
    let path = files(dir.path()).pop().unwrap();
    let mut f = Half(std::fs::OpenOptions::new().append(true).open(&path).unwrap());
    let len = f.0.metadata().unwrap().len();
    add_line(&mut f, &path, len, &[b'x'; 100]).unwrap_err();
    // Open for reading, it takes no record.
    a.inner.lock().unwrap().f = Some(std::fs::File::open(&path).unwrap());
    log(&a, "lost");
    a.inner.lock().unwrap().f = None;
    log(&a, "two");
    assert_eq!(verify_audit(dir.path(), &[]), (2, None));
}

/// A log a stop cut short goes on from its last whole record.
#[test]
fn a_log_cut_short_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let log = |kind: &str| {
        let a = Audit::default();
        a.open(dir.path(), None).unwrap();
        a.log(AuditRecord { kind: kind.into(), ..Default::default() });
    };
    log("one");
    let path = files(dir.path()).pop().unwrap();
    let whole = std::fs::read(&path).unwrap();
    std::fs::write(&path, [&whole[..], b"{\"seq\":2,\"ts"].concat()).unwrap();
    log("two");
    assert_eq!(verify_audit(dir.path(), &[]), (2, None), "after half a record");
    std::fs::write(&path, whole.strip_suffix(b"\n").unwrap()).unwrap();
    log("two");
    assert_eq!(verify_audit(dir.path(), &[]), (2, None), "after a record without its line's end");
    // The first record of a month never written.
    std::fs::write(dir.path().join("9999-12.jsonl"), "").unwrap();
    log("three");
    assert_eq!(verify_audit(dir.path(), &[]), (3, None), "after an empty file");
}
