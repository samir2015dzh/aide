//! audit_regression_test.go's chain and checkpoints.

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
