//! A network that can be cut, and a relay of a test's own.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::program::{Proc, bin_dir, program, run, start};
use crate::testing::{OrFatal, T};
use crate::util::*;
use crate::world::NO_ENV;

/// A network path to target: a proxy whose connections can die without a
/// word, as when a phone changes networks or a computer slept.
pub struct CutProxy {
    /// The proxy's own address ("host:port").
    pub addr: String,
    now: Arc<Path>,
}

#[derive(Default)]
struct Path {
    /// Whether it is cut, and how often it was.
    cut: Mutex<(bool, u32)>,
    down: AtomicI64,
    rate: AtomicI64,
}

impl Path {
    /// Whether a connection made after the epoch'th cut is dead.
    fn dead(&self, epoch: u32) -> bool {
        self.cut.lock().unwrap().1 != epoch
    }

    fn pump(&self, mut from: TcpStream, mut to: TcpStream, epoch: u32, down: bool) {
        let mut b = [0; 32 << 10];
        while let Ok(n @ 1..) = from.read(&mut b) {
            if self.dead(epoch) {
                continue; // what a dead path takes goes nowhere
            }
            if down {
                self.down.fetch_add(n as i64, Ordering::SeqCst);
                let rate = self.rate.load(Ordering::SeqCst);
                if rate > 0 {
                    std::thread::sleep(Duration::from_secs_f64(n as f64 / rate as f64));
                }
            }
            if to.write_all(&b[..n]).is_err() {
                break;
            }
        }
        if self.dead(epoch) {
            // Closed, they would tell the other end.
            std::mem::forget((from, to));
            return;
        }
        let _ = from.shutdown(Shutdown::Both);
        let _ = to.shutdown(Shutdown::Both);
    }
}

impl CutProxy {
    /// A path to target ("host:port") whose connections take setup longer
    /// to come about.
    #[track_caller]
    pub fn new(t: &T, target: &str, setup: Duration) -> CutProxy {
        let l = TcpListener::bind("127.0.0.1:0").or_fatal(t, "a proxy");
        let addr = l.local_addr().or_fatal(t, "a proxy").to_string();
        let now = Arc::<Path>::default();
        let (path, target) = (now.clone(), target.to_string());
        std::thread::spawn(move || {
            for c in l.incoming().map_while(Result::ok) {
                let (cut, epoch) = *path.cut.lock().unwrap();
                if cut {
                    continue;
                }
                let (path, target) = (path.clone(), target.clone());
                std::thread::spawn(move || {
                    std::thread::sleep(setup);
                    let Ok(r) = TcpStream::connect(&target) else { return };
                    for s in [&c, &r] {
                        let _ = s.set_nodelay(true);
                    }
                    let (Ok(c2), Ok(r2)) = (c.try_clone(), r.try_clone()) else { return };
                    let up = path.clone();
                    std::thread::spawn(move || up.pump(c2, r2, epoch, false));
                    path.pump(r, c, epoch, true);
                });
            }
        });
        CutProxy { addr, now }
    }

    /// The path to the relay at url ("http://host:port").
    #[track_caller]
    pub fn to_relay(t: &T, url: &str, setup: Duration) -> CutProxy {
        CutProxy::new(t, url.trim_start_matches("http://"), setup)
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Cuts it: its connections die without a word, and there are no new
    /// ones; or has new ones get through again.
    pub fn set_cut(&self, cut: bool) {
        let mut now = self.now.cut.lock().unwrap();
        if cut && !now.0 {
            now.1 += 1;
        }
        now.0 = cut;
    }

    /// Its connections die without a word; new ones get through.
    pub fn drop_connections(&self) {
        self.set_cut(true);
        self.set_cut(false);
    }

    /// The bytes that came to whoever connected here.
    pub fn down(&self) -> i64 {
        self.now.down.load(Ordering::SeqCst)
    }

    /// How many bytes a second come that way; 0: as many as can.
    pub fn set_rate(&self, bytes: i64) {
        self.now.rate.store(bytes, Ordering::SeqCst);
    }
}

/// An aide-relay of a test's own, set up by nobody yet.
pub struct RelayServer {
    t: T,
    pub bin: String,
    pub data: String,
    pub url: String,
    args: Vec<String>,
    now: Mutex<Arc<Proc>>,
}

impl RelayServer {
    #[track_caller]
    pub fn start(t: &T) -> RelayServer {
        RelayServer::with(t, &[])
    }

    /// One started with further arguments.
    #[track_caller]
    pub fn with(t: &T, args: &[&str]) -> RelayServer {
        let listen = format!("127.0.0.1:{}", free_port(t));
        let (bin, data) = (program(&bin_dir(t), "aide-relay"), join(&[&t.temp_dir(), "relay"]));
        let args = concat(&["serve", "--data-dir", &data, "--listen", &listen], args);
        let now = Mutex::new(serve(t, &bin, &args));
        RelayServer { t: t.clone(), bin, data, url: format!("http://{listen}"), args, now }
    }

    pub fn proc(&self) -> Arc<Proc> {
        self.now.lock().unwrap().clone()
    }

    #[track_caller]
    pub fn restart(&self) {
        self.proc().stop();
        *self.now.lock().unwrap() = serve(&self.t, &self.bin, &self.args);
    }

    /// The code its first owner sets it up with.
    #[track_caller]
    pub fn setup_code(&self) -> String {
        let r = run(&self.t, NO_ENV, secs(10), &self.bin, &["setup-code", "--data-dir", &self.data]);
        r.stdout.trim().into()
    }
}

#[track_caller]
fn serve(t: &T, bin: &str, args: &[String]) -> Arc<Proc> {
    let p = start(t, "relay", NO_ENV, bin, args);
    p.told_on_failure(t);
    if !p.until(secs(20), |out, _| out.contains("relay listening")) {
        t.fatal("timed out waiting for the relay to listen");
    }
    p
}
