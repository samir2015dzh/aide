//! A call to a service of the machine's or the owner's, whose caller goes
//! away (its connection drops, or its deadline passes).
//!
//! The server drops the call's future once its caller went, wherever it
//! waits; Go ran a handler to its end, only its `ctx` cancelled. A handler
//! run by [`outlives`] ends as Go's did, so nothing it began is left half
//! done (a session stored and never started, a message taken and not
//! recorded), and what waited on `ctx` in Go waits on [`caller_gone`].

use std::time::Duration;

use connectrpc::ErrorCode;
use tokio_util::sync::CancellationToken;

use crate::{Error, Result};

tokio::task_local! {
    /// Cancelled once the call's caller went away.
    static GONE: CancellationToken;
}

/// Runs a call's handler to its end, though its caller goes away.
pub async fn outlives<F>(f: F) -> F::Output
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
pub async fn caller_gone() {
    match GONE.try_with(CancellationToken::clone) {
        Ok(gone) => gone.cancelled().await,
        Err(_) => std::future::pending().await,
    }
}

/// Runs f while the caller of the call this runs in waits: f is dropped
/// once it went away.
pub async fn while_called<T>(f: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::select! {
        r = f => r,
        _ = caller_gone() => Err(Error::new(ErrorCode::Canceled, "context canceled")),
    }
}

/// Runs f as a call whose caller goes away after d (Go's
/// `context.WithTimeout`): for tests.
pub async fn cut_after<F: Future>(d: Duration, f: F) -> F::Output {
    let gone = CancellationToken::new();
    let cut = gone.clone();
    tokio::spawn(async move {
        tokio::time::sleep(d).await;
        cut.cancel();
    });
    GONE.scope(gone, f).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The caller goes: the handler goes on, except what it runs only while
    /// it is waited for.
    #[tokio::test]
    async fn a_handler_outlives_its_caller() {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let call = outlives(async move {
            let cut = while_called::<()>(std::future::pending()).await;
            let _ = tx.send(cut);
        });
        assert!(tokio::time::timeout(Duration::from_millis(20), call).await.is_err());
        assert_eq!(rx.await.unwrap().unwrap_err().code, ErrorCode::Canceled);
        assert_eq!(outlives(while_called(async { Ok(1) })).await.unwrap(), 1);
    }
}
