//! pkg/relay/updates_test.go.

use aide_identity::pb::{RevocationList, RootChain};
use aide_proto::aide::relay::v1::__buffa::oneof::machine_update::Update as Kind;
use aide_proto::aide::relay::v1::MachineGrants;
use futures_util::FutureExt;

use crate::fanout::Updates;

/// `TestUpdatesKeepTheNewestOfEachKind`: a machine that does not read gets,
/// once it does, the newest update of each kind and none of those replaced
/// meanwhile, however many were put; the root chain comes first. (Go's
/// update that says nothing, not kept, has no Rust value: `put` takes one of
/// the kinds.)
#[test]
fn updates_keep_the_newest_of_each_kind() {
    let q = Updates::new();
    let revoked = |v: u64| {
        Kind::Revocations(Box::new(RevocationList {
            min_grant_versions: std::iter::once(("g".to_string(), v)).collect(),
            ..Default::default()
        }))
    };
    q.put(Kind::Grants(Box::<MachineGrants>::default()));
    for v in 0..100 {
        q.put(revoked(v + 1));
    }
    q.put(Kind::RootChain(Box::<RootChain>::default()));
    assert!(q.wake.notified().now_or_never().is_some(), "the stream was not woken");
    let got = q.take();
    assert_eq!(got.len(), 3, "the newest of 3 kinds");
    assert!(matches!(got[0].update, Some(Kind::RootChain(_))), "order: {:?}", got[0].update);
    assert!(matches!(got[2].update, Some(Kind::Grants(_))), "order: {:?}", got[2].update);
    let Some(Kind::Revocations(r)) = &got[1].update else { panic!("order: {:?}", got[1].update) };
    assert_eq!(r.min_grant_versions.get("g"), Some(&100), "revocations at the newest version");
    assert!(q.take().is_empty(), "updates taken twice");
}
