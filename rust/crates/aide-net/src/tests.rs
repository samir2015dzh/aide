use tokio::net::TcpListener;

use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Serves one connection: reads and answers each step of the talk, then
/// says "hi" as the target would; what it read.
async fn serve(l: &TcpListener, talk: &[(usize, &[u8])], then: &str) -> Vec<Vec<u8>> {
    let (mut c, _) = l.accept().await.unwrap();
    let mut asked = Vec::new();
    for (want, answer) in talk {
        let mut b = vec![0; *want];
        if *want > 0 {
            c.read_exact(&mut b).await.unwrap();
        }
        asked.push(b);
        c.write_all(answer).await.unwrap();
    }
    c.write_all(then.as_bytes()).await.unwrap();
    asked
}

async fn heard(p: &Proxy, host: &str, port: u16) -> Result<String, String> {
    let mut c = proxied::tunnel(p, host, port).await.map_err(|e| e.to_string())?;
    let mut b = String::new();
    c.read_to_string(&mut b).await.map_err(|e| e.to_string())?;
    Ok(b)
}

/// A tunnel asked for as Go asks, with the proxy's user; and a refusal in
/// the proxy's words.
#[tokio::test]
async fn through_an_http_proxy() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let p = Proxy::parse(&format!("http://a:b@{}", l.local_addr().unwrap())).unwrap();
    let want = "CONNECT relay.example:443 HTTP/1.1\r\nHost: relay.example:443\r\n\
                User-Agent: Go-http-client/1.1\r\nProxy-Authorization: Basic YTpi\r\n\r\n";
    for (answer, then, got) in [
        ("HTTP/1.1 200 Connection established\r\n\r\n", "hi", Ok("hi".to_string())),
        ("HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n", "", Err("Forbidden".to_string())),
    ] {
        let talk = [(want.len(), answer.as_bytes())];
        let (res, asked) = tokio::join!(heard(&p, "relay.example", 443), serve(&l, &talk, then));
        assert_eq!(res, got);
        assert_eq!(asked[0], want.as_bytes());
    }
}

/// SOCKS 5: a name goes to the proxy as it is, an address as bytes; the
/// user's password; and a refusal in Go's words.
#[tokio::test]
async fn through_a_socks_proxy() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    let (open, known) =
        (Proxy::parse(&format!("socks5://{at}")).unwrap(), Proxy::parse(&format!("socks5h://a:bc@{at}")).unwrap());

    let name = b"\x05\x01\x00\x03\x0drelay.example\x01\xbb";
    let talk: [(usize, &[u8]); 2] = [(3, b"\x05\x00"), (name.len(), b"\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x09")];
    let (res, asked) = tokio::join!(heard(&open, "relay.example", 443), serve(&l, &talk, "hi"));
    assert_eq!(res, Ok("hi".into()));
    assert_eq!(asked, [b"\x05\x01\x00".to_vec(), name.to_vec()]);

    let v4 = b"\x05\x01\x00\x01\xc0\x00\x02\x07\x00\x50";
    let talk: [(usize, &[u8]); 3] = [(4, b"\x05\x02"), (6, b"\x01\x00"), (v4.len(), b"\x05\x00\x00\x03\x01x\x00\x09")];
    let (res, asked) = tokio::join!(heard(&known, "192.0.2.7", 80), serve(&l, &talk, "hi"));
    assert_eq!(res, Ok("hi".into()));
    assert_eq!(asked, [b"\x05\x02\x00\x02".to_vec(), b"\x01\x01a\x02bc".to_vec(), v4.to_vec()]);

    let talk: [(usize, &[u8]); 2] = [(3, b"\x05\x00"), (name.len(), b"\x05\x05\x00\x01")];
    let (res, _) = tokio::join!(heard(&open, "relay.example", 443), serve(&l, &talk, ""));
    assert_eq!(res, Err(format!("socks connect tcp {at}->relay.example:443: unknown error connection refused")));

    let talk: [(usize, &[u8]); 2] = [(4, b"\x05\x02"), (6, b"\x01\x01")];
    let (res, _) = tokio::join!(heard(&known, "relay.example", 443), serve(&l, &talk, ""));
    let want = format!("socks connect tcp {at}->relay.example:443: username/password authentication failed");
    assert_eq!(res, Err(want));
}

/// A server whose certificate nobody here installed is refused, by the
/// system's own check on Windows and Apple's systems.
#[tokio::test]
async fn a_stranger_is_not_trusted() {
    let made = rcgen::generate_simple_self_signed(["localhost".to_string()]).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(made.signing_key.serialize_der().into());
    let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key)
        .unwrap();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (c, _) = l.accept().await.unwrap();
        let _ = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(server)).accept(c).await;
    });
    let io = Box::new(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
    let Err(e) = handshake(io, "localhost").await else { panic!("trusted") };
    assert!(e.to_string().starts_with("tls: "), "{e}");
    if cfg!(target_os = "linux") {
        assert_eq!(e.to_string(), "tls: failed to verify certificate: x509: certificate signed by unknown authority");
    }
}
