//! pkg/relay/erase_test.go.

use std::time::{Duration, SystemTime};

use aide_identity::pb::{RootChain, Signed};
use aide_proto::aide::relay::v1::Account;

use crate::store::{ERASE_RETENTION, MAX_ERASE_ACKS, Store};
use crate::store_messages::Message;

/// `TestEraseOwnerStore`: an erased owner leaves only its order behind: the
/// server is not set up, its owner's records and connection log are gone,
/// and the order and its acks are kept for `ERASE_RETENTION`, then purged.
#[test]
fn erase_owner_store() {
    let dir = tempfile::tempdir().unwrap();
    let st = Store::open(&dir.path().join("relay.db")).unwrap();
    let owner = "o_x";
    let chain =
        RootChain { certs: vec![Signed { body: b"cert".to_vec(), ..Default::default() }], ..Default::default() };
    st.save_setup(owner, &chain, b"key", Some(&Account { account: "a".into(), ..Default::default() })).unwrap();
    st.log_connection(1, "m_1", "127.0.0.1", "connected");
    let now = crate::messages::now_ns();
    let m = Message {
        id: "msg_a".into(),
        inbox: "c_1".into(),
        sealed: b"x".to_vec(),
        received_at: now,
        expires_at: now + 3_600_000_000_000,
        ..Default::default()
    };
    st.put_message(&m).unwrap();

    let t0 = SystemTime::now();
    let order = Signed { body: b"order".to_vec(), ..Default::default() };
    st.erase_owner(owner, "e1", &order, &chain, t0).unwrap();
    assert_eq!(st.owner_id().unwrap(), "", "still set up");
    let (code, _) = st.setup_code_at(SystemTime::now(), Duration::ZERO).unwrap();
    assert!(!code.is_empty(), "no new setup code");
    assert!(st.waiting_messages("c_1").unwrap().is_empty(), "messages kept");
    let logged: i64 = st.db.lock().unwrap().query_row("SELECT COUNT(*) FROM connection_log", [], |r| r.get(0)).unwrap();
    assert_eq!(logged, 0, "connections still logged");

    let minute = Duration::from_secs(60);
    st.ack_erase("e1", "m_1", t0).unwrap();
    st.ack_erase("e1", "m_1", t0).unwrap(); // again: once
    st.ack_erase("e2", "m_2", t0).unwrap(); // no such erase: ignored
    let (got, got_chain, acks) = st.erase_order(owner, t0 + ERASE_RETENTION - minute).unwrap().expect("the order");
    assert!(got.body == b"order" && got_chain.certs.len() == 1 && acks == ["m_1"], "the order: {acks:?}");
    for i in 0..MAX_ERASE_ACKS + 10 {
        st.ack_erase("e1", &format!("m_{}", i + 2), t0).unwrap();
    }
    let (_, _, acks) = st.erase_order(owner, t0).unwrap().unwrap();
    assert_eq!(acks.len() as i64, MAX_ERASE_ACKS, "acks kept");
    assert!(st.erase_order(owner, t0 + ERASE_RETENTION + minute).unwrap().is_none(), "the order after its time");
    // Purged: nothing of it is kept.
    st.purge_erases(t0 + ERASE_RETENTION - minute).unwrap();
    assert!(st.erase_order(owner, t0).unwrap().is_some(), "purged within its time");
    st.purge_erases(t0 + ERASE_RETENTION + minute).unwrap();
    let left: i64 = st
        .db
        .lock()
        .unwrap()
        .query_row("SELECT (SELECT COUNT(*) FROM erase_orders) + (SELECT COUNT(*) FROM erase_acks)", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0, "rows left after its time");
    assert!(st.erase_order("o_other", t0).unwrap().is_none(), "an order for an owner that erased nothing");
}
