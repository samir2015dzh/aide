//! A small HTTP/1.1 server on loopback for the tests (Go's httptest): each
//! request's path and query go to a handler, which says what to answer.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// What a request is answered with.
pub(crate) enum Reply {
    /// A status and a whole body.
    Full(u16, Vec<u8>),
    /// A redirect to the URL.
    Redirect(String),
    /// `n` chunks of `data`, `pause` after each; with `stall_after`, the
    /// body stops after that many chunks and the connection stays open.
    Chunks { data: Vec<u8>, n: usize, pause: Duration, stall_after: Option<usize> },
}

impl Reply {
    pub(crate) fn ok(body: impl Into<Vec<u8>>) -> Reply {
        Reply::Full(200, body.into())
    }
}

pub(crate) type Handler = Arc<dyn Fn(&str) -> Reply + Send + Sync>;

pub(crate) struct Server {
    pub url: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    pub(crate) async fn start(h: impl Fn(&str) -> Reply + Send + Sync + 'static) -> Server {
        let h: Handler = Arc::new(h);
        let ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", ln.local_addr().unwrap());
        let task = tokio::spawn(async move {
            loop {
                let Ok((s, _)) = ln.accept().await else { return };
                let h = h.clone();
                tokio::spawn(async move {
                    let _ = serve(s, h).await;
                });
            }
        });
        Server { url, task }
    }
}

async fn serve(mut s: TcpStream, h: Handler) -> std::io::Result<()> {
    let mut head = Vec::new();
    let mut b = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = s.read(&mut b).await?;
        if n == 0 {
            return Ok(());
        }
        head.extend_from_slice(&b[..n]);
    }
    let line = String::from_utf8_lossy(&head).lines().next().unwrap_or("").to_string();
    let target = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    match h(&target) {
        Reply::Full(status, body) => {
            let msg = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n",
                body.len()
            );
            s.write_all(msg.as_bytes()).await?;
            s.write_all(&body).await?;
        }
        Reply::Redirect(to) => {
            let msg = format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            s.write_all(msg.as_bytes()).await?;
        }
        Reply::Chunks { data, n, pause, stall_after } => {
            s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").await?;
            for i in 0..n {
                s.write_all(format!("{:x}\r\n", data.len()).as_bytes()).await?;
                s.write_all(&data).await?;
                s.write_all(b"\r\n").await?;
                s.flush().await?;
                if stall_after == Some(i + 1) {
                    std::future::pending::<()>().await;
                }
                tokio::time::sleep(pause).await;
            }
            s.write_all(b"0\r\n\r\n").await?;
        }
    }
    s.shutdown().await
}
