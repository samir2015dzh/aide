//! A plain HTTP client, as the web's and an agent product's: a request a
//! connection, no TLS (the tests' relays have none). And a server, for the
//! sites the programs ask.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::Value;

use crate::testing::{OrFatal, T};

#[derive(Clone, Debug, Default)]
pub struct Answer {
    pub status: u16,
    /// Their names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Answer {
    /// One of a server's (`serve`).
    pub fn of(status: u16, body: impl Into<Vec<u8>>) -> Answer {
        Answer { status, headers: vec![], body: body.into() }
    }

    /// A header's (first) value, "" when it has none.
    pub fn header(&self, name: &str) -> &str {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map_or("", |(_, v)| v)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// Its JSON document, null when it has none.
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_default()
    }
}

impl From<u16> for Answer {
    fn from(status: u16) -> Answer {
        Answer::of(status, "")
    }
}

/// A `Server` there as long as the test's process, f answering each path (with
/// its query); its address, "http://127.0.0.1:…".
#[track_caller]
pub fn serve(t: &T, f: impl Fn(&str) -> Answer + Send + Sync + 'static) -> String {
    let server = Server::start(t, move |q| f(&q.path));
    let url = server.url.clone();
    std::mem::forget(server);
    url
}

/// Asks url (http://…).
pub fn ask(method: &str, url: &str, headers: &[(&str, &str)], body: &[u8]) -> std::io::Result<Answer> {
    let headers: Vec<_> = headers.iter().map(|(n, v)| (*n, v.as_bytes())).collect();
    ask_bytes(method, url, &headers, body)
}

/// `ask` with headers in any bytes.
pub fn ask_bytes(method: &str, url: &str, headers: &[(&str, &[u8])], body: &[u8]) -> std::io::Result<Answer> {
    let (host, path) = split(url)?;
    let mut c = TcpStream::connect(host)?;
    c.set_read_timeout(Some(Duration::from_secs(120)))?;
    let mut head = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if !headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("host")) {
        head += &format!("Host: {host}\r\n");
    }
    if !body.is_empty() || method != "GET" {
        head += &format!("Content-Length: {}\r\n", body.len());
    }
    let headers: Vec<u8> = headers.iter().flat_map(|(n, v)| [n.as_bytes(), b": ", v, b"\r\n"].concat()).collect();
    c.write_all(&[head.as_bytes(), &headers, b"\r\n", body].concat())?;
    let mut got = Vec::new();
    let read = c.read_to_end(&mut got);
    // A server that answers without reading all of the body resets it.
    parse(&got).ok_or_else(|| read.err().unwrap_or_else(|| bad(format!("{method} {url}: no answer"))))
}

/// Posts body to url, whose answer (200) is a stream: line gets its lines as
/// they come, until it ends or what this gives back is dropped.
pub fn post_lines(
    url: &str,
    headers: &[(&str, &str)],
    body: &str,
    mut line: impl FnMut(&str) + Send + 'static,
) -> std::io::Result<Held> {
    let (host, path) = split(url)?;
    let mut c = TcpStream::connect(host)?;
    // HTTP/1.0's answers come in no chunks, which could cut a line in two.
    let mut head = format!("POST {path} HTTP/1.0\r\nHost: {host}\r\nContent-Length: {}\r\n", body.len());
    for (n, v) in headers {
        head += &format!("{n}: {v}\r\n");
    }
    c.write_all(format!("{head}\r\n{body}").as_bytes())?;
    let held = Held(c.try_clone()?);
    let mut lines = BufReader::new(c).lines();
    let status = lines.next().unwrap_or_else(|| Err(bad(format!("{url}: no answer"))))?;
    if status.split(' ').nth(1) != Some("200") {
        let rest: Vec<String> = lines.map_while(Result::ok).collect();
        return Err(bad(format!("{status} {}", rest.join("\n"))));
    }
    std::thread::spawn(move || lines.map_while(Result::ok).for_each(|l| line(&l)));
    Ok(held)
}

/// A stream held open; dropped, its connection closes.
pub struct Held(TcpStream);

impl Drop for Held {
    fn drop(&mut self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

fn bad(why: String) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, why)
}

/// url's host and port, and the rest.
fn split(url: &str) -> std::io::Result<(&str, &str)> {
    let rest = url.strip_prefix("http://").ok_or_else(|| bad(format!("not an http URL: {url}")))?;
    Ok(rest.find(['/', '?']).map_or((rest, "/"), |i| rest.split_at(i)))
}

fn parse(got: &[u8]) -> Option<Answer> {
    let end = got.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&got[..end]);
    let mut lines = head.split("\r\n");
    let status = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    let headers = lines.filter_map(|l| l.split_once(':'));
    let headers = headers.map(|(n, v)| (n.to_ascii_lowercase(), v.trim().to_string())).collect();
    let mut a = Answer { status, headers, body: got[end + 4..].to_vec() };
    if a.header("transfer-encoding").eq_ignore_ascii_case("chunked") {
        a.body = unchunk(&a.body)?;
    } else if let Ok(n) = a.header("content-length").parse::<usize>() {
        a.body.truncate(n);
    }
    Some(a)
}

fn unchunk(mut b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = b.windows(2).position(|w| w == b"\r\n")?;
        let size = std::str::from_utf8(&b[..eol]).ok()?;
        let n = usize::from_str_radix(size.split(';').next()?.trim(), 16).ok()?;
        if n == 0 {
            return Some(out);
        }
        out.extend_from_slice(b.get(eol + 2..eol + 2 + n)?);
        b = b.get(eol + 4 + n..)?;
    }
}

#[track_caller]
pub fn get(t: &T, url: &str) -> Answer {
    ask("GET", url, &[], b"").or_fatal(t, url)
}

#[track_caller]
pub fn post_json(t: &T, url: &str, body: &Value) -> Answer {
    ask("POST", url, &[("Content-Type", "application/json")], body.to_string().as_bytes()).or_fatal(t, url)
}

#[track_caller]
pub fn post_form(t: &T, url: &str, form: &[(&str, &str)]) -> Answer {
    ask("POST", url, &[("Content-Type", "application/x-www-form-urlencoded")], query(form).as_bytes()).or_fatal(t, url)
}

/// The JSON of url, which answers 200.
#[track_caller]
pub fn get_json(t: &T, url: &str) -> Value {
    let a = get(t, url);
    if a.status != 200 {
        t.fatal(format_args!("GET {url}: {}", a.status));
    }
    serde_json::from_slice(&a.body).or_fatal(t, format_args!("GET {url}"))
}

/// name=value&…, escaped.
pub fn query(of: &[(&str, &str)]) -> String {
    let esc = aide_base::gourl::query_escape;
    of.iter().map(|(n, v)| format!("{}={}", esc(n), esc(v))).collect::<Vec<_>>().join("&")
}

/// The value of a URL's query parameter, "" when it has none.
pub fn param(url: &str, name: &str) -> String {
    let q = url.split_once('?').map_or("", |(_, q)| q);
    let q = q.split('#').next().unwrap_or("");
    let at = q.split('&').filter_map(|p| p.split_once('=')).find(|(n, _)| *n == name);
    at.and_then(|(_, v)| aide_base::gourl::query_unescape(v)).unwrap_or_default()
}

/// A browser: it keeps cookies and follows redirects.
#[derive(Default)]
pub struct Browser {
    cookies: std::sync::Mutex<Vec<(String, String, String)>>,
}

impl Browser {
    /// Opens url, or sends it a form. It follows redirects, but not one to a
    /// place stop says yes to: that answer it gives back. Also the address
    /// it ended at.
    #[track_caller]
    pub fn open(
        &self,
        t: &T,
        url: &str,
        form: Option<&[(&str, &str)]>,
        headers: &[(&str, &str)],
        stop: impl Fn(&str) -> bool,
    ) -> (Answer, String) {
        let (mut url, mut form) = (url.to_string(), form.map(query));
        for _ in 0..10 {
            let host = split(&url).or_fatal(t, &url).0.to_string();
            let cookie: Vec<String> = {
                let all = self.cookies.lock().unwrap();
                all.iter().filter(|c| c.0 == host).map(|c| format!("{}={}", c.1, c.2)).collect()
            };
            let cookie = cookie.join("; ");
            let mut h = headers.to_vec();
            if !cookie.is_empty() {
                h.push(("Cookie", &cookie));
            }
            if form.is_some() {
                h.push(("Content-Type", "application/x-www-form-urlencoded"));
            }
            let method = if form.is_some() { "POST" } else { "GET" };
            let a = ask(method, &url, &h, form.as_deref().unwrap_or("").as_bytes()).or_fatal(t, &url);
            for (_, v) in a.headers.iter().filter(|(n, _)| n == "set-cookie") {
                if let Some((n, v)) = v.split(';').next().and_then(|c| c.split_once('=')) {
                    let mut all = self.cookies.lock().unwrap();
                    all.retain(|c| (c.0.as_str(), c.1.as_str()) != (&host, n));
                    all.push((host.clone(), n.into(), v.into()));
                }
            }
            let to = a.header("location").to_string();
            if !matches!(a.status, 301 | 302 | 303 | 307 | 308) || to.is_empty() || stop(&to) {
                return (a, url);
            }
            if a.status < 307 {
                form = None;
            }
            url = if to.starts_with('/') { format!("http://{host}{to}") } else { to };
        }
        t.fatal(format_args!("{url}: too many redirects"))
    }
}

/// A request a test's own server got; its headers' names in lower case.
#[derive(Clone, Debug, Default)]
pub struct Request {
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    fn read(c: &TcpStream) -> Option<Request> {
        let mut r = BufReader::new(c);
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            if r.read_until(b'\n', &mut head).ok()? == 0 {
                return None;
            }
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let headers = head.lines().skip(1).filter_map(|l| l.split_once(':'));
        let headers = headers.map(|(n, v)| (n.to_ascii_lowercase(), v.trim().to_string())).collect();
        let mut q = Request { path: head.split(' ').nth(1)?.into(), headers, body: vec![] };
        q.body.resize(q.header("content-length").parse().unwrap_or(0), 0);
        r.read_exact(&mut q.body).ok()?;
        Some(q)
    }

    /// A header's (first) value, "" when it has none.
    pub fn header(&self, name: &str) -> &str {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map_or("", |(_, v)| v)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// Its JSON document, null when it has none.
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_default()
    }
}

/// A test's own server: a webhook, say. Dropped, nothing listens there any
/// more.
pub struct Server {
    pub url: String,
    on: Arc<AtomicBool>,
    accepts: Option<JoinHandle<()>>,
}

impl Server {
    /// One that answers each request with what `answer` gives: a status will do.
    #[track_caller]
    pub fn start<A: Into<Answer>>(t: &T, answer: impl Fn(Request) -> A + Send + Sync + 'static) -> Server {
        Server::at(t, "127.0.0.1", answer)
    }

    /// `start` at the address host of this computer.
    #[track_caller]
    pub fn at<A: Into<Answer>>(t: &T, host: &str, answer: impl Fn(Request) -> A + Send + Sync + 'static) -> Server {
        let l = TcpListener::bind((host, 0)).or_fatal(t, "a server");
        let url = format!("http://{}", l.local_addr().or_fatal(t, "a server"));
        let on = Arc::new(AtomicBool::new(true));
        let (still, answer) = (on.clone(), Arc::new(answer));
        let accepts = std::thread::spawn(move || {
            for c in l.incoming().map_while(Result::ok) {
                if !still.load(Ordering::SeqCst) {
                    return;
                }
                let answer = answer.clone();
                std::thread::spawn(move || {
                    if let Some(q) = Request::read(&c) {
                        let a: Answer = answer(q).into();
                        let mut head = format!(
                            "HTTP/1.1 {} .\r\nContent-Length: {}\r\nConnection: close\r\n",
                            a.status,
                            a.body.len()
                        );
                        a.headers.iter().for_each(|(name, v)| head += &format!("{name}: {v}\r\n"));
                        let _ = (&c).write_all(&[head.as_bytes(), b"\r\n", &a.body].concat());
                    }
                });
            }
        });
        Server { url, on, accepts: Some(accepts) }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.on.store(false, Ordering::SeqCst);
        let _ = TcpStream::connect(self.url.trim_start_matches("http://"));
        let _ = self.accepts.take().map(JoinHandle::join);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers() {
        let a = parse(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nX-A: b\r\n\r\n5\r\nhello\r\n1;x\r\n!\r\n0\r\n\r\n",
        );
        let a = a.unwrap();
        assert_eq!((a.status, a.text().as_str(), a.header("x-a")), (200, "hello!", "b"));
        assert!(parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel").is_none());
        let a = parse(b"HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\n\r\nno").unwrap();
        assert_eq!((a.status, a.text().as_str()), (404, "no"));
    }

    #[test]
    fn urls() {
        assert_eq!(split("http://a:1/b?c=d").unwrap(), ("a:1", "/b?c=d"));
        assert_eq!(split("http://a:1").unwrap(), ("a:1", "/"));
        assert_eq!(param("http://a/b?c=d%20e&f=g#h", "c"), "d e");
        assert_eq!(param("http://a/b?c=d&f=g#h", "f"), "g");
        assert_eq!(query(&[("a b", "c&d")]), "a+b=c%26d");
    }
}
