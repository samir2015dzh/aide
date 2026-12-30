//! The desktop app as the tests drive it: a client of aided's local API
//! over its socket, whose calls block as the tests do. Its methods are
//! LocalService's rpcs (build.rs writes them from local.proto).

use std::future::Future;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use aide_cli::public::PublicTransport;
use aide_proto::aide::local::v1::{GetStatusRequest, LocalServiceClient};
use connectrpc::ConnectError;

use crate::testing::T;

static RUNTIME: LazyLock<tokio::runtime::Runtime> =
    LazyLock::new(|| tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap());

/// Runs f to its end, on the tests' async runtime.
pub fn block<F: Future>(f: F) -> F::Output {
    RUNTIME.block_on(f)
}

/// Runs f, but not longer than a time: none when it took longer.
pub fn block_for<F: Future>(within: Duration, f: F) -> Option<F::Output> {
    RUNTIME.block_on(async { tokio::time::timeout(within, f).await.ok() })
}

/// Starts f on the tests' async runtime.
pub fn spawn<F: Future<Output: Send> + Send + 'static>(f: F) -> tokio::task::JoinHandle<F::Output> {
    RUNTIME.spawn(f)
}

/// A client of aided's local API.
#[derive(Clone)]
pub struct Local {
    pub client: LocalServiceClient<PublicTransport>,
}

include!(concat!(env!("OUT_DIR"), "/local.rs"));

impl Local {
    /// The API on sock, whether it answers yet or not.
    pub fn at(sock: &str) -> Local {
        let sock = sock.to_string();
        let dial = move || {
            let sock = sock.clone();
            Box::pin(async move { Ok(Box::new(aide_local::dial(sock).await?) as aide_peer::BoxIo) }) as _
        };
        let connector = aide_peer::Connector::InProcess(Arc::new(dial));
        let config = aide_peer::client_config("http://local".parse().unwrap());
        Local { client: LocalServiceClient::new(PublicTransport { connector }, config) }
    }

    /// The API on sock, once it answers.
    #[track_caller]
    pub fn connect(t: &T, sock: &str) -> Local {
        let app = Local::at(sock);
        let end = Instant::now() + Duration::from_secs(20);
        while let Err(e) = app.get_status(GetStatusRequest::default()) {
            if Instant::now() > end {
                t.fatal(format_args!("local API not reachable: {e}"));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        app
    }
}

type Item<M> = Result<M, ConnectError>;

/// A server's stream: its messages in turn. Dropped, the call is cancelled.
pub struct Stream<M> {
    from: Receiver<Item<M>>,
    call: tokio::task::AbortHandle,
}

/// Why a stream gave no message.
#[derive(Debug)]
pub enum NoMessage {
    /// None came in the time there was.
    Timeout,
    /// The stream ended, with an error or by itself.
    End(Option<ConnectError>),
}

impl<M: Send + 'static> Stream<M> {
    /// The messages f sends, until it ends.
    pub fn of<F: Future<Output = ()> + Send + 'static>(f: impl FnOnce(Sender<Item<M>>) -> F) -> Stream<M> {
        let (to, from) = channel();
        Stream { from, call: spawn(f(to)).abort_handle() }
    }

    /// The next message, waited for not longer than a time.
    pub fn next(&self, within: Duration) -> Result<M, NoMessage> {
        match self.from.recv_timeout(within) {
            Ok(Ok(m)) => Ok(m),
            Ok(Err(e)) => Err(NoMessage::End(Some(e))),
            Err(RecvTimeoutError::Timeout) => Err(NoMessage::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(NoMessage::End(None)),
        }
    }

    /// The first message ok says yes to; the test's end when none comes
    /// within a time.
    #[track_caller]
    pub fn wait(&self, t: &T, within: Duration, what: &str, ok: impl Fn(&M) -> bool) -> M {
        let end = Instant::now() + within;
        loop {
            match self.next(end.saturating_duration_since(Instant::now())) {
                Ok(m) if ok(&m) => return m,
                Ok(_) => {}
                Err(e) => t.fatal(format_args!("the stream gave no {what}: {e:?}")),
            }
        }
    }
}

impl<M: Send + 'static> Stream<M> {
    /// Its messages from here to its end, which must come within a time.
    #[track_caller]
    pub fn all(&self, t: &T, within: Duration) -> Vec<M> {
        let end = Instant::now() + within;
        let mut got = Vec::new();
        loop {
            match self.next(end.saturating_duration_since(Instant::now())) {
                Ok(m) => got.push(m),
                Err(NoMessage::End(None)) => return got,
                Err(e) => t.fatal(format_args!("the stream did not end: {e:?}")),
            }
        }
    }
}

impl<M> Drop for Stream<M> {
    fn drop(&mut self) {
        self.call.abort();
    }
}
