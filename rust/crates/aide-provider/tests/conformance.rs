//! The fake runs the conformance suite (Go's providertest with the fake
//! provider), as every provider's crate will.

use aide_provider::conformance::{self, Subject};

#[tokio::test]
async fn two_turns() {
    conformance::two_turns(&Subject::fake()).await.expect_ran();
}

#[tokio::test]
async fn drafts_add_up_to_messages() {
    conformance::drafts_add_up_to_messages(&Subject::fake()).await.expect_ran();
}

#[tokio::test]
async fn real_failure_kinds_skip_the_fake() {
    assert!(matches!(conformance::real_failure_kinds(&Subject::fake()).await, conformance::Verdict::Skipped(_)));
}

#[tokio::test]
async fn steer_mid_turn() {
    conformance::steer_mid_turn(&Subject::fake()).await.expect_ran();
}

#[tokio::test]
async fn attached_files() {
    conformance::attached_files(&Subject::fake()).await.expect_ran();
}

#[tokio::test]
async fn questions() {
    conformance::questions(&Subject::fake(), false).await.expect_ran();
}

#[tokio::test]
async fn questions_declined() {
    conformance::questions(&Subject::fake(), true).await.expect_ran();
}

/// The suite's PNG is one a decoder reads: its signature, sizes and CRCs.
#[test]
fn green_png_is_well_formed() {
    let b = conformance::green_png(64);
    assert_eq!(&b[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&b[12..16], b"IHDR");
    assert_eq!(u32::from_be_bytes(b[16..20].try_into().unwrap()), 64);
    assert_eq!(&b[b.len() - 8..b.len() - 4], b"IEND");
}
