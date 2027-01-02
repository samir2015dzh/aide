//! The desktop app, driven by its Playwright specs (apps/desktop/e2e)
//! against a test's world.

use serde_json::{Value, json};

use crate::dsh::repo_file;
use crate::machines::look_path;
use crate::program::{Out, run};
use crate::testing::{OrFatal, T};
use crate::util::*;
use crate::world::{NO_ENV, OwnerMac};

/// The app, built once for a test's specs.
pub struct Desktop {
    pub dir: String,
    pnpm: String,
    out: String,
}

impl Desktop {
    /// Builds it with env; the end of a test on a computer without pnpm.
    #[track_caller]
    pub fn build(t: &T, env: &[&str]) -> Desktop {
        let Some(pnpm) = look_path("pnpm") else { t.skip("pnpm not installed") };
        let d = Desktop { dir: repo_file(&["apps", "desktop"]), pnpm, out: join(&[&t.temp_dir(), "app"]) };
        let env = concat(env, &[format!("AIDE_DESKTOP_OUT={}", d.out)]);
        d.pnpm(t, &env, &["build"]).must(t, "build the desktop app", 0, &[]);
        d
    }

    #[track_caller]
    fn pnpm(&self, t: &T, env: &[String], args: &[&str]) -> Out {
        run(t, env, 10 * MINUTE, &self.pnpm, &concat(&["--dir", &self.dir], args))
    }

    /// Gets over with what Electron does once: it fetches its program on
    /// first use, and its first run is slow (macOS checks a newly downloaded
    /// app). Not from every spec at the same time.
    #[track_caller]
    pub fn warm_up(&self, t: &T) {
        let install = join(&[&self.dir, "node_modules", "electron", "install.js"]);
        let node = look_path("node").or_fatal(t, "node");
        run(t, NO_ENV, 5 * MINUTE, &node, &[&install]).must(t, "install Electron", 0, &[]);
        self.pnpm(t, &[], &["exec", "electron", "--version"]).must(t, "electron --version", 0, &[]);
    }

    /// Runs the spec name with a fixture (app.ts's Fixture) and further
    /// arguments of Playwright's.
    #[track_caller]
    pub fn spec(&self, t: &T, name: &str, fixture: &Value, env: &[String], args: &[&str]) {
        let dir = t.temp_dir();
        let file = join(&[&dir, "fixture.json"]);
        write(t, &file, fixture.to_string());
        let own = [
            format!("AIDE_E2E_FIXTURE={file}"),
            format!("AIDE_DESKTOP_OUT={}", self.out),
            format!("AIDE_PW_OUT={}", join(&[&dir, "results"])),
        ];
        // A regular expression over the path: "session.spec.ts" alone would
        // run newsession.spec.ts too. No | or ^: on Windows pnpm is a .cmd,
        // and cmd.exe reads them in its arguments.
        let only = format!(r"[\\/]{}\.spec\.ts$", regex::escape(name));
        let args = [&["exec", "playwright", "test", &only][..], args].concat();
        let args = concat(&["--dir", &self.dir], &args);
        // On Linux each spec has a screen of its own: as another's window
        // opens or closes, the one shared has its real pointer, at rest in
        // its middle, come over this one's, off what the spec points at.
        let screen = if cfg!(target_os = "linux") { look_path("xvfb-run") } else { None };
        let env = concat(&own, env);
        let r = match screen {
            Some(x) => {
                run(t, &env, 10 * MINUTE, &x, &concat(&["-a", "-s", "-screen 0 1920x1200x24", &self.pnpm], &args))
            }
            None => run(t, &env, 10 * MINUTE, &self.pnpm, &args),
        };
        if r.code != 0 {
            t.fatal(format_args!("playwright:\n{}", r.both()));
        }
        t.log(r.stdout);
    }
}

/// w as the specs read it, without sessions.
pub fn fixture(w: &OwnerMac) -> Value {
    json!({"socket": w.sock, "sessions": {}, "cli": w.program("aide"), "cliEnv": w.cli_env,
        "fresh": [], "otherMac": 0, "github": ""})
}
