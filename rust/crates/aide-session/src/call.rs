//! A call to a service of the machine's or the owner's, whose caller may go
//! away (its connection drops, or its deadline passes) or fall behind.
//!
//! The server drops the call's future once its caller went, wherever it
//! waits; Go ran a handler to its end, only its `ctx` cancelled. A handler
//! run by [`outlives`] ends as Go's did, so nothing it began is left half
//! done (a session stored and never started, a message taken and not
//! recorded), and what waited on `ctx` in Go waits on [`caller_gone`].

use std::time::Duration;

use connectrpc::{ErrorCode, ServiceStream};
use tokio::sync::mpsc;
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

/// What a streaming call's handler sends its messages with: Go's
/// `stream.Send`, which waits while the client is behind; an error once
/// the call went away.
pub struct Sender<T>(mpsc::Sender<Result<T>>);

fn went<E>(_: E) -> Error {
    Error::new(ErrorCode::Canceled, "the call went away")
}

impl<T> Sender<T> {
    /// A sender, and what the call's answer reads.
    pub fn channel() -> (Sender<T>, mpsc::Receiver<Result<T>>) {
        let (tx, rx) = mpsc::channel(16);
        (Sender(tx), rx)
    }

    pub async fn send(&self, m: T) -> Result<()> {
        self.0.send(Ok(m)).await.map_err(went)
    }

    /// send, for a message that may be missed: dropped while the client is
    /// behind, or once it went.
    pub fn send_or_drop(&self, m: T) {
        let _ = self.0.try_send(Ok(m));
    }

    /// Resolves once the call went away.
    pub async fn closed(&self) {
        self.0.closed().await
    }

    /// send, from a blocking task.
    pub fn blocking_send(&self, m: T) -> Result<()> {
        self.0.blocking_send(Ok(m)).map_err(went)
    }
}

/// The task a streaming call runs in, ended when its answer goes.
struct Abort(tokio::task::JoinHandle<()>);

impl Drop for Abort {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Runs a streaming call's handler in a task of its own: its messages are
/// the answer's, its error, if any, the answer's end.
pub fn spawn_stream<T, F, Fut>(f: F) -> ServiceStream<T>
where
    T: Send + 'static,
    F: FnOnce(Sender<T>) -> Fut,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    let (tx, rx) = Sender::channel();
    let errs = tx.0.clone();
    let run = f(tx);
    let task = tokio::spawn(async move {
        if let Err(e) = run.await {
            let _ = errs.send(Err(e)).await;
        }
    });
    Box::pin(futures_util::stream::unfold((rx, Abort(task)), |(mut rx, a)| async move {
        rx.recv().await.map(|m| (m, (rx, a)))
    }))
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
