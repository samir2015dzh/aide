//! The phone apps' owner role: aide-mobile-core, a process of its own that
//! does what the app does, and a client of its LocalService on the loopback
//! port, as the app's.

use std::time::Instant;

use aide_cli::public::PublicTransport;
use aide_proto::aide::local::v1::{self as lv1, LocalServiceClient};
use serde_json::Value;

use crate::http::{Answer, ask};
use crate::local::Local;
use crate::program::{Talk, command, program, talk};
use crate::testing::{OrFatal, T};
use crate::util::*;
use crate::world::{ACCOUNT, NO_ENV, OwnerMac, PASSWORD};

pub struct Phone {
    t: T,
    talk: Talk,
    pub app: Local,
    /// Where the core serves the app, and what the app sends.
    pub port: u16,
    pub token: String,
    /// When the core answered with its port (the app's Core.start returned).
    pub started: Instant,
}

impl Phone {
    /// Starts the app's core with its data in dir. AIDE_E2E_MOBILE_CORE
    /// names another build of it.
    #[track_caller]
    pub fn start(t: &T, bin: &str, dir: &str) -> Phone {
        t.unix_only("the phone's core is a Unix program");
        let core = std::env::var("AIDE_E2E_MOBILE_CORE").ok().filter(|p| !p.is_empty());
        let core = core.unwrap_or_else(|| program(bin, "aide-mobile-core"));
        let talk = talk(t, "mobile core", &mut command(NO_ENV, &core, &[dir]));
        let line = talk.line(secs(30)).or_fatal(t, "mobile core did not start");
        let said: Vec<&str> = line.split_whitespace().collect();
        let ["core", port, token] = said[..] else { t.fatal(format_args!("mobile core: {line:?}")) };
        let port: u16 = port.parse().or_fatal(t, "the core's port");
        let auth = http::HeaderValue::from_str(&format!("Bearer {token}")).or_fatal(t, "the core's token");
        let config = aide_peer::client_config(format!("http://127.0.0.1:{port}").parse().unwrap());
        let config = config.with_default_header("authorization", auth);
        let client = LocalServiceClient::new(PublicTransport { connector: aide_peer::Connector::Network }, config);
        Phone { t: t.clone(), talk, app: Local { client }, port, token: token.into(), started: Instant::now() }
    }

    /// The core of a phone that logs in to w's account through relay_url,
    /// its data in dir.
    #[track_caller]
    pub fn join(w: &OwnerMac, relay_url: &str, dir: &str, label: &str, platform: &str) -> Phone {
        let p = Phone::start(&w.t, &w.bin, dir);
        let req = lv1::LogInRequest {
            relay_url: relay_url.into(),
            account: ACCOUNT.into(),
            password: PASSWORD.into(),
            label: label.into(),
            platform: platform.into(),
            ..Default::default()
        };
        p.app.log_in(req).or_fatal(&w.t, "log in on the phone");
        p
    }

    /// The Android app's, logged in to w's account as a Pixel 9; and w's
    /// status.
    #[track_caller]
    pub fn pixel(w: &OwnerMac) -> (Phone, lv1::GetStatusResponse) {
        let st = w.app().get_status(Default::default()).or_fatal(&w.t, "status");
        (Phone::join(w, &st.relay_url, &w.t.temp_dir(), "Pixel 9", "android"), st)
    }

    /// Tells the core "pause", "resume" or "network" and waits until it did
    /// it.
    #[track_caller]
    pub fn tell(&self, what: &str) {
        self.talk.say(&self.t, what);
        let line = self.talk.line(secs(30)).or_fatal(&self.t, format_args!("the core did not {what}"));
        if line != format!("did {what}") {
            self.t.fatal(format_args!("the core said {line:?} to {what}"));
        }
    }

    /// The system stops the app (SIGSTOP), or lets it go on (SIGCONT).
    #[cfg(unix)]
    pub fn signal(&self, sig: i32) {
        self.talk.proc.signal(sig);
    }

    /// The system ends the app.
    pub fn kill(&self) {
        self.talk.proc.kill();
    }

    /// LocalService's method in JSON, as the Android app calls it.
    #[track_caller]
    pub fn ask(&self, method: &str, body: &str) -> Answer {
        let url = format!("http://127.0.0.1:{}/aide.local.v1.LocalService/{method}", self.port);
        let auth = format!("Bearer {}", self.token);
        let h =
            [("Authorization", auth.as_str()), ("Content-Type", "application/json"), ("Connect-Protocol-Version", "1")];
        ask("POST", &url, &h, body.as_bytes()).or_fatal(&self.t, method)
    }
}

/// m as the app's JSON codec has it: compact protojson.
pub fn app_json<M: serde::Serialize>(m: &M) -> String {
    serde_json::to_string(m).expect("protojson")
}

/// m as the app reads it, for `record` and to look into.
pub fn app_value<M: serde::Serialize>(m: &M) -> Value {
    serde_json::to_value(m).expect("protojson")
}

/// Keeps what the phone read for a test of the Android app, in the file the
/// environment variable var names, if it names one.
#[track_caller]
pub fn record(t: &T, var: &str, doc: &Value) {
    if let Some(out) = env(var) {
        write(t, &out, format!("{doc:#}\n"));
    }
}
