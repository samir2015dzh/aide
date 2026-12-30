//! The relay's side of the concurrency audit of 2026-12-03 (工单 #239),
//! against a real aide-relay: what a user of the server sees.

use aide_e2e::joined::{join_relay, joiner, public};
use aide_e2e::local::block;
use aide_e2e::*;
use aide_peer::RelayConn;
use rv1::{JoinKind, MachineControlServiceClient};

/// A server set up with the test account, from a device.
#[track_caller]
fn server(t: &T) -> RelayServer {
    let r = RelayServer::start(t);
    let (_, joiner) = joiner(JoinKind::JOIN_KIND_DEVICE, "mac");
    let req = rv1::SetUpRequest {
        setup_code: r.setup_code(),
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        joiner: joiner.into(),
        ..Default::default()
    };
    block(public(&r.url).set_up(req)).or_fatal(t, "set the server up");
    r
}

/// Logs a new machine, laptop, in and connects it.
#[track_caller]
fn laptop(t: &T, r: &RelayServer, password: &str) -> RelayConn {
    let l = join_relay(&r.url, JoinKind::JOIN_KIND_MACHINE, "laptop", password).or_fatal(t, "log a machine in");
    l.dial(&r.url).or_fatal(t, "connect the machine")
}

/// A machine's control calls on its connection.
#[track_caller]
fn control(t: &T, c: &RelayConn) -> MachineControlServiceClient<aide_peer::h2::H2Client> {
    let h = block(c.control()).or_fatal(t, "the machine's control calls");
    MachineControlServiceClient::new(h, aide_peer::client_config("http://relay".parse().unwrap()))
}

/// #239 L-03: aide-relay password, run while the server runs, signs out an
/// agent for good: the server removing a machine before it is restarted does
/// not bring the agent back, and after the restart it is refused.
pub fn TestRelayPasswordCommandWhileServing(t: &T) {
    let r = server(t);
    let agent = join_relay(&r.url, JoinKind::JOIN_KIND_AGENT, "agent", PASSWORD).or_fatal(t, "log an agent in");

    const NEW_PASSWORD: &str = "a new password, typed on the server";
    let mut cmd = command(NO_ENV, &r.bin, &["password", "--account", ACCOUNT, "--data-dir", &r.data]);
    let out = run_input(t, secs(20), &mut cmd, &format!("{NEW_PASSWORD}\n"));
    if out.code != 0 || !out.both().contains("were signed out") {
        fatal!(t, "aide-relay password: {out:?}");
    }

    // Before it is restarted, the server removes a machine (it leaves).
    let c = laptop(t, &r, NEW_PASSWORD);
    let _ = block(control(t, &c).leave(rv1::LeaveRequest::default()));
    c.close();

    r.restart();
    let again = agent.dial(&r.url).map(|c| c.close());
    if !again.as_ref().is_err_and(|e| e.is_admission()) {
        fatal!(t, "the agent the password command signed out connects again: {again:?}");
    }
}

/// #239 L-04: aide-relay stops at once on SIGTERM while a connection has not
/// said who it is yet.
#[cfg(unix)]
pub fn TestRelayClosesWithConnectionBeingAdmitted(t: &T) {
    use std::io::{Read, Write};
    let r = RelayServer::start(t);
    let addr = r.url.trim_start_matches("http://");
    let mut c = std::net::TcpStream::connect(addr).or_fatal(t, "connect");
    let ask = format!(
        "GET /v1/connect HTTP/1.1\r\nHost: {addr}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n\
         Sec-WebSocket-Protocol: aide.v1\r\n\r\n"
    );
    c.write_all(ask.as_bytes()).or_fatal(t, "ask for a WebSocket");
    c.set_read_timeout(Some(secs(30))).or_fatal(t, "a time limit");
    // The answer, then the relay's challenge: a binary message (0x82).
    let mut got = vec![];
    let challenge = |got: &[u8]| {
        got.windows(4)
            .position(|x| x == b"\r\n\r\n")
            .is_some_and(|i| got.get(i + 4) == Some(&0x82) && got.len() > i + 6)
    };
    while !challenge(&got) {
        let mut b = [0; 4096];
        let n = c.read(&mut b).or_fatal(t, "the relay's challenge");
        got.extend_from_slice(&b[..n]);
        if n == 0 || !got.starts_with(b"HTTP/1.1 101") {
            fatal!(t, "no challenge: {}", String::from_utf8_lossy(&got));
        }
    }
    program::stop_group(r.proc().pid());
    if !r.proc().until(secs(5), |_, code| code.is_some()) {
        fatal!(t, "aide-relay did not stop while a connection was being admitted:\n{}", r.proc().output());
    }
}

/// #239 L-02: wrong passwords sent at once lock the account after five, as
/// one after the other do.
pub fn TestRelayConcurrentGuessesLock(t: &T) {
    let r = server(t);
    const GUESSES: usize = 18;
    let guess = |i: usize| join_relay(&r.url, JoinKind::JOIN_KIND_AGENT, "agent", &format!("guess {i}")).map(drop);
    let answers: Vec<_> = std::thread::scope(|s| {
        let all: Vec<_> = (0..GUESSES).map(|i| s.spawn(move || guess(i))).collect();
        all.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut compared = 0;
    for a in answers {
        match a.as_ref().map_err(|e| e.code) {
            Err(ErrorCode::PermissionDenied) => compared += 1,
            Err(ErrorCode::ResourceExhausted) => {}
            _ => fatal!(t, "a guess: {a:?}"),
        }
    }
    if compared > 5 {
        fatal!(t, "{compared} of {GUESSES} wrong passwords sent at once were compared; the account locks after 5");
    }
}

/// #239 L-05: a machine removed from the server, logged in again under a new
/// key (erased and set up again), keeps its name instead of being named
/// laptop-2.
pub fn TestRelayRemovedMachineNameFree(t: &T) {
    let r = server(t);
    let c = laptop(t, &r, PASSWORD);
    let ctl = control(t, &c);
    let status = rv1::ReportStatusRequest { name: "laptop".into(), version: "1".into(), ..Default::default() };
    block(ctl.report_status(status)).or_fatal(t, "report the machine's status");
    let _ = block(ctl.leave(rv1::LeaveRequest::default()));
    c.close();
    let again = join_relay(&r.url, JoinKind::JOIN_KIND_MACHINE, "laptop", PASSWORD).or_fatal(t, "log in again");
    let name = again.answer.machine_name;
    if name != "laptop" {
        fatal!(t, "logged in again, the machine is named {name:?}, not laptop");
    }
}
