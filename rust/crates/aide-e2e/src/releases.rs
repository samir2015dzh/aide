//! Releases of Aide that a test signs itself and serves as GitHub serves
//! them (docs/machine-updates.md): the install scripts and the programs'
//! updates take them for the real ones.
//!
//! Their programs are built once, with placeholders for the version, the
//! releases' address and the key, which each release has replaced by its
//! own: a build of its own for each would take minutes.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

use base64::prelude::{BASE64_STANDARD, Engine as _};
use p256::ecdsa::{DerSignature, SigningKey, signature::Signer as _};
use p256::pkcs8::{EncodePublicKey as _, LineEnding};
use sha2::{Digest as _, Sha256};

use crate::http::{Answer, Request, Server};
use crate::program::{EXE, Out, Proc, repo_root, run, start};
use crate::testing::{OrFatal, T};
use crate::util::*;
use crate::world::{ACCOUNT, NO_ENV, OwnerMac, PASSWORD, logged_in_machine, login_env};

/// The releases' versions, each newer than the one before.
pub const VERSIONS: [&str; 4] = ["70.80.901", "70.80.902", "70.80.903", "70.80.904"];

/// What the programs are built with, to be replaced: as long as what comes in its place.
const VERSION: &str = "70.80.900";
const KEY: &str = concat!(
    "aide-e2e-public-key-aide-e2e-public-key-aide-e2e-public-key-ai",
    "de-e2e-public-key-aide-e2e-public-key-aide-e2e-public-key-aide"
);
const URL: &str = "http://aide-e2e-releases.invalid/aide-e2e-releases/aide-e2e-releases/releases";
/// Seconds an update's new version has to connect: as many as a release's,
/// and too few for any (`Releases::add_hopeless`).
const WITHIN: &str = "600.00001";
const HOPELESS: &str = "000.00100";
const PLACEHOLDERS: [&str; 4] = [VERSION, URL, KEY, WITHIN];

/// The programs of a release, by their names in it.
const PROGRAMS: &[&str] = if cfg!(windows) { &["aided", "aide", "aidedw"] } else { &["aided", "aide"] };

/// The name of this computer's system and processor in a release's files.
fn target() -> String {
    let os = if cfg!(target_os = "macos") { "darwin" } else { std::env::consts::OS };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        a => a,
    };
    format!("{os}-{arch}")
}

/// The file of the program name in a release.
pub fn asset(name: &str) -> String {
    format!("{name}-{}{EXE}", target())
}

/// Builds the releases' programs into dir (`aide-e2e -build-releases dir`,
/// as CI does before the tests).
pub fn build(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let cargo = |args: &[&str], names: &[(&str, &str)]| {
        let mut c = Command::new("cargo");
        c.current_dir(repo_root().join("rust")).args(["build", "--locked", "--message-format=json"]).args(args);
        c.env("AIDE_VERSION", VERSION).env("AIDE_UPDATE_RELEASES", URL).env("AIDE_UPDATE_PUBLIC_KEY", KEY);
        c.env("AIDE_UPDATE_TEST_INTERVAL", "2").env("AIDE_UPDATE_VERIFY_WITHIN", WITHIN);
        let out = c.stderr(Stdio::inherit()).output().map_err(|e| format!("cargo: {e}"))?;
        let made = String::from_utf8_lossy(&out.stdout).into_owned();
        let made = made.lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok());
        let made: Vec<String> = made.filter_map(|m| m["executable"].as_str().map(str::to_string)).collect();
        for (built, name) in names {
            let file = format!("{built}{EXE}");
            let from = made.iter().find(|p| Path::new(p).file_name().is_some_and(|f| *f == *file));
            let from = from.filter(|_| out.status.success()).ok_or(format!("cargo build: {}", out.status))?;
            let to = dir.join(format!("{name}{EXE}"));
            std::fs::copy(from, &to).map_err(|e| format!("{from}: {e}"))?;
            let _ = Command::new("strip").arg(&to).status(); // smaller where there is one
        }
        Ok::<(), String>(())
    };
    cargo(&["-p", "aide-daemon", "-p", "aide", "--bins"], &[("aided", "aided"), ("aide", "aide")])?;
    if cfg!(windows) {
        cargo(&["-p", "aide-daemon", "--bin", "aided", "--features", "windowless"], &[("aided", "aidedw")])?;
    }
    Ok(())
}

/// A program of the releases, with its placeholders and where each stands.
struct Built {
    name: &'static str,
    built: Vec<u8>,
    places: [Vec<usize>; 4],
}

/// The releases' programs: those of the folder
/// "releases" beside the programs under test, or built now, once a run.
fn programs(t: &T) -> &'static [Built] {
    static DONE: OnceLock<Result<Vec<Built>, String>> = OnceLock::new();
    let done = DONE.get_or_init(|| {
        let built = std::env::var("AIDE_E2E_BIN_DIR").ok().filter(|d| !d.is_empty());
        let built = built.map(|d| Path::new(&d).join("releases")).filter(|d| d.is_dir());
        let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
        if built.is_none() {
            build(temp.path())?;
        }
        let dir = built.as_deref().unwrap_or(temp.path());
        let read = |name: &&'static str| {
            let path = dir.join(format!("{name}{EXE}"));
            let built = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let places = PLACEHOLDERS.map(|p| places(&built, p));
            // How long an update may take is aided's to know.
            match places.iter().take(if *name == "aide" { 3 } else { 4 }).position(Vec::is_empty) {
                Some(i) => Err(format!("{} was built without {}", path.display(), PLACEHOLDERS[i])),
                None => Ok(Built { name, built, places }),
            }
        };
        PROGRAMS.iter().map(read).collect()
    });
    match done {
        Ok(p) => p,
        Err(e) => t.fatal(format_args!("the releases' programs: {e}")),
    }
}

/// Where what stands in b.
fn places(b: &[u8], what: &str) -> Vec<usize> {
    let what = what.as_bytes();
    let (mut at, mut found) = (0, vec![]);
    // The first byte is looked for first: a program has a hundred million.
    while let Some(i) = b[at..].iter().position(|c| *c == what[0]) {
        at += i;
        if b[at..].starts_with(what) {
            found.push(at);
        }
        at += 1;
    }
    found
}

/// Releases signed by a key of the test's own and served as GitHub serves
/// them; `publish` makes one the latest.
pub struct Releases {
    t: T,
    dir: String,
    /// The releases' address, as programs know it.
    pub url: String,
    pub key: SigningKey,
    latest: Arc<Mutex<String>>,
    _server: Server,
}

impl Releases {
    /// None yet, served on this computer alone.
    #[track_caller]
    pub fn new(t: &T) -> Releases {
        Releases::at(t, "127.0.0.1")
    }

    /// None yet, served at the address host of this computer.
    #[track_caller]
    pub fn at(t: &T, host: &str) -> Releases {
        let dir = t.temp_dir();
        let latest = Arc::new(Mutex::new(String::new()));
        let (files, newest) = (dir.clone(), latest.clone());
        let server = Server::at(t, host, move |q: Request| {
            let latest = newest.lock().unwrap().clone();
            let path = q.path.replacen("/latest/download/", &format!("/download/v{latest}/"), 1);
            let of = path.split_once("/releases/download/v").and_then(|(_, p)| p.split_once('/'));
            let file = of.filter(|(_, name)| !latest.is_empty() && !name.contains('/'));
            let file = file.and_then(|(v, name)| std::fs::read(join(&[&files, v, name])).ok());
            file.map_or(Answer::from(404), |b| Answer::of(200, b))
        });
        // As long as the placeholder, for it goes in its place.
        let end = "/releases";
        let url = format!("{}/", server.url);
        let url = format!("{url}{}{end}", "r".repeat(URL.len() - url.len() - end.len()));
        Releases { t: t.clone(), dir, url, key: new_key(t), latest, _server: server }
    }

    /// The folder of release v.
    pub fn dir(&self, v: &str) -> String {
        join(&[&self.dir, v])
    }

    /// Makes release v as scripts/release.sh does, but naming these releases and this key.
    #[track_caller]
    pub fn add(&self, v: &str) {
        self.with(v, WITHIN);
    }

    /// `add`, with programs that go back from an update to v at once: it had
    /// a millisecond to connect.
    #[track_caller]
    pub fn add_hopeless(&self, v: &str) {
        self.with(v, HOPELESS);
    }

    #[track_caller]
    fn with(&self, v: &str, within: &str) {
        let t = &self.t;
        let key = BASE64_STANDARD.encode(self.key.verifying_key().to_public_key_der().or_fatal(t, "the key"));
        for p in programs(t) {
            let mut b = p.built.clone();
            for ((from, places), to) in PLACEHOLDERS.iter().zip(&p.places).zip([v, &self.url, &key, within]) {
                assert_eq!(from.len(), to.len(), "{from} by {to}");
                places.iter().for_each(|i| b[*i..i + to.len()].copy_from_slice(to.as_bytes()));
            }
            let path = join(&[&self.dir(v), &asset(p.name)]);
            write(t, &path, b);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = std::fs::Permissions::from_mode(0o755);
                std::fs::set_permissions(&path, mode).or_fatal(t, &path);
            }
        }
        write(t, &join(&[&self.dir(v), "version"]), format!("{v}\n"));
        sign(t, &self.dir(v), &self.key);
        for script in ["install.sh", "install.ps1"] {
            write(t, &join(&[&self.dir(v), script]), install_script(t, script, &self.key));
        }
    }

    /// Makes v the latest release.
    pub fn publish(&self, v: &str) {
        *self.latest.lock().unwrap() = v.into();
    }

    /// The install command of the latest release for a shell, with args,
    /// logging the machine in with the test account.
    pub fn install_command(&self, args: &str) -> String {
        let base = format!("{}/latest/download", self.url);
        format!(
            "curl -fsSL {base}/install.sh | AIDE_DOWNLOAD_BASE={base} AIDE_ACCOUNT={ACCOUNT} AIDE_PASSWORD='{PASSWORD}' sh -s -- {args}"
        )
    }
}

/// A key to sign releases with.
#[track_caller]
pub fn new_key(t: &T) -> SigningKey {
    let mut b = [0; 32];
    getrandom::fill(&mut b).or_fatal(t, "random bytes");
    b[0] = 1; // below the curve's order, as a key has to be
    SigningKey::from_slice(&b).or_fatal(t, "a key")
}

/// Writes the checksums of dir's files beside them, signed by key.
#[track_caller]
pub fn sign(t: &T, dir: &str, key: &SigningKey) {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .or_fatal(t, dir)
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| !n.starts_with("checksums.txt"))
        .collect();
    names.sort();
    let mut sums = String::new();
    for name in names {
        let b = std::fs::read(join(&[dir, &name])).or_fatal(t, &name);
        let sum: String = Sha256::digest(&b).iter().map(|b| format!("{b:02x}")).collect();
        sums += &format!("{sum}  {name}\n");
    }
    let sig: DerSignature = key.sign(sums.as_bytes());
    write(t, &join(&[dir, "checksums.txt"]), &sums);
    write(t, &join(&[dir, "checksums.txt.sig"]), sig.as_bytes());
}

/// The install script name of scripts/, for releases signed by key.
#[track_caller]
pub fn install_script(t: &T, name: &str, key: &SigningKey) -> String {
    let script = std::fs::read_to_string(repo_root().join("scripts").join(name)).or_fatal(t, name);
    let pem = key.verifying_key().to_public_key_pem(LineEnding::LF).or_fatal(t, "the key");
    script.replacen("__AIDE_RELEASE_PUBKEY__", pem.trim(), 1)
}

/// A machine that updates itself: its programs in a folder of their own,
/// run as its service would be, its automatic updates off, so that only a
/// device's ask updates it.
pub struct Updatable {
    pub id: String,
    pub data: String,
    pub bin: String,
    /// It, started again whenever it exits, as systemd's Restart=always does.
    service: Arc<Proc>,
}

impl Updatable {
    /// Logs the machine name in, on release v (env is its aided's).
    #[track_caller]
    pub fn new(w: &OwnerMac, releases: &Releases, name: &str, v: &str, env: &[&str]) -> Updatable {
        let t = &w.t;
        let bin = join(&[&w.tmp, &format!("{name}-bin")]);
        std::fs::create_dir_all(&bin).or_fatal(t, &bin);
        for b in ["aided", "aide"] {
            let from = join(&[&releases.dir(v), &asset(b)]);
            // Another process writes it, as `write_script` says.
            let r = run(t, NO_ENV, MINUTE, "cp", &["-p", &from, &join(&[&bin, b])]);
            if r.code != 0 {
                t.fatal(format_args!("{r:?}"));
            }
        }
        let data = join(&[&w.tmp, name]);
        let aided = join(&[&bin, "aided"]);
        let args = ["login", &w.server, "--name", name, "--no-service", "--data-dir", &data];
        let r = run(t, &concat(env, &login_env()), MINUTE, &aided, &args);
        let id = logged_in_machine(&r.stdout).filter(|_| r.code == 0);
        let id = id.or_fatal(t, format_args!("aided login: {r:?}"));
        // Its service: the unit that runs it, and what systemd sets.
        let config = join(&[&w.tmp, &format!("{name}-config")]);
        let unit = format!("[Service]\nExecStart={aided} run --data-dir {data}\n");
        write(t, &join(&[&config, "systemd", "user", "aided.service"]), unit);
        updates(&data).edit(|s| s.off = true).or_fatal(t, "turn automatic updates off");
        let env = concat(env, &[format!("XDG_CONFIG_HOME={config}"), "INVOCATION_ID=e2e".into()]);
        let again = r#"while :; do echo "service: start"; "$0" "$@"; sleep 0.2; done"#;
        let service = start(t, name, &env, "sh", &["-c", again, &aided, "run", "--data-dir", &data]);
        w.log(&service);
        Updatable { id, data, bin, service }
    }

    /// Its updates' state, as it keeps it.
    pub fn state(&self) -> aide_update::State {
        updates(&self.data).load()
    }

    /// How often its service started it.
    pub fn starts(&self) -> usize {
        self.service.output().matches("service: start\n").count()
    }

    /// Runs its program name with args.
    #[track_caller]
    pub fn run(&self, t: &T, name: &str, args: &[&str]) -> Out {
        run(t, NO_ENV, MINUTE, &join(&[&self.bin, name]), args)
    }
}

fn updates(data: &str) -> aide_update::Updates {
    aide_update::Updates::new(Path::new(data), "", None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders() {
        assert_eq!(places(b"70.80.70.80.900\x0070.80.900x70.80.90", VERSION), [6, 16]);
        assert!(VERSIONS.iter().all(|v| v.len() == VERSION.len()));
        // A P-256 public key's length in base64, and numbers aided can read.
        let key = SigningKey::from_slice(&[1; 32]).unwrap().verifying_key().to_public_key_der().unwrap();
        assert_eq!(BASE64_STANDARD.encode(key).len(), KEY.len());
        assert_eq!((WITHIN.parse(), HOPELESS.parse()), (Ok(600.00001), Ok(0.001)));
    }
}
