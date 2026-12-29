//! A call whose caller goes away (its connection drops, or its deadline
//! passes). The server drops the call's future then, wherever it waits; Go
//! runs a handler to its end, only its `ctx` cancelled. A handler run by
//! [`outlives`] ends as Go's does, so nothing it began is left half done (a
//! session stored and never started, a message taken and not recorded), and
//! what waits on `ctx` in Go waits on [`caller_gone`].

use tokio_util::sync::CancellationToken;

tokio::task_local! {
    /// Cancelled once the call's caller went away.
    static GONE: CancellationToken;
}

/// Runs a call's handler to its end, though its caller goes away.
pub(crate) async fn outlives<F>(f: F) -> F::Output
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let gone = CancellationToken::new();
    let _left = gone.clone().drop_guard();
    match tokio::spawn(GONE.scope(gone, f)).await {
        Ok(v) => v,
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        // The runtime is ending, and this call with it.
        Err(_) => std::future::pending().await,
    }
}

/// Resolves once the caller of the call this runs in went away: Go's
/// `<-ctx.Done()`. Never outside a call.
pub(crate) async fn caller_gone() {
    match GONE.try_with(CancellationToken::clone) {
        Ok(gone) => gone.cancelled().await,
        Err(_) => std::future::pending().await,
    }
}

/// Runs f as a call whose caller goes away after d (Go's
/// `context.WithTimeout`).
#[cfg(test)]
pub(crate) async fn cut_after<F: Future>(d: std::time::Duration, f: F) -> F::Output {
    let gone = CancellationToken::new();
    let cut = gone.clone();
    tokio::spawn(async move {
        tokio::time::sleep(d).await;
        cut.cancel();
    });
    GONE.scope(gone, f).await
}
