//! The library as the Android app loads it: the Java classes in
//! android/java, compiled and run on this computer's JVM against the
//! library built for it, calling the native methods the app calls (as
//! e2e/android_test.go drives the Go core's binding). Skipped where there
//! is no JDK.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const CHECK: &str = r#"
import io.aide.android.aidecore.Aidecore;
import io.aide.android.aidecore.Info;
import java.io.BufferedReader;
import java.io.InputStreamReader;

public class Check {
    public static void main(String[] a) throws Exception {
        System.out.println("before " + Aidecore.port());
        try {
            Aidecore.start(a[2]);
            System.out.println("started where it cannot");
        } catch (Exception e) {
            System.out.println("threw " + e.getClass().getName() + " " + !e.getMessage().isEmpty());
        }
        Info i = Aidecore.start(a[0]);
        Info j = Aidecore.start(a[1]);
        System.out.println("same " + (i.getPort() == j.getPort() && i.getToken().equals(j.getToken())));
        System.out.println("info " + i.getPort() + " " + i.getToken());
        new BufferedReader(new InputStreamReader(System.in)).readLine();
        Aidecore.pause();
        Aidecore.resume();
        Aidecore.networkChanged();
        Aidecore.pathChanged();
        System.out.println("after " + (Aidecore.port() > 0));
        Aidecore.pause();
        System.exit(0);
    }
}
"#;

fn has(tool: &str) -> bool {
    Command::new(tool).arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// The library as cargo build makes it, in this test's own profile folder
/// (built now, if it is not there yet).
fn library() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let profile_dir = exe
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "deps" || n == "build"))
        .and_then(Path::parent)
        .expect("the profile folder")
        .to_path_buf();
    let profile = match profile_dir.file_name().and_then(|n| n.to_str()) {
        Some("debug") | None => "dev".to_string(),
        Some(p) => p.to_string(),
    };
    let name = format!("{}aidecore{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
    let lib = profile_dir.join(&name);
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let st = Command::new(cargo)
        .args(["build", "--offline", "-p", "aide-mobile", "--lib", "--profile", &profile])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .status()
        .unwrap();
    assert!(st.success() && lib.exists(), "no {}", lib.display());
    lib
}

fn get_status(port: &str, token: &str) -> u16 {
    let mut c = std::net::TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
    write!(
        c,
        "POST /aide.local.v1.LocalService/GetStatus HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    )
    .unwrap();
    let mut b = String::new();
    c.read_to_string(&mut b).unwrap();
    b.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0)
}

#[test]
fn the_app_s_calls_through_jni() {
    if !has("javac") || !has("java") {
        eprintln!("no JDK here: skipped");
        return;
    }
    let lib = library();
    let tmp = tempfile::tempdir().unwrap();
    let classes = tmp.path().join("classes");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("android/java/io/aide/android/aidecore");
    std::fs::write(tmp.path().join("Check.java"), CHECK).unwrap();
    let st = Command::new("javac")
        .arg("-d")
        .arg(&classes)
        .arg(src.join("Aidecore.java"))
        .arg(src.join("Info.java"))
        .arg(tmp.path().join("Check.java"))
        .status()
        .unwrap();
    assert!(st.success(), "javac");

    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    let blocked = tmp.path().join("file");
    std::fs::write(&blocked, "").unwrap();
    let mut java = Command::new("java")
        .arg(format!("-Djava.library.path={}", lib.parent().unwrap().display()))
        .arg("-cp")
        .arg(&classes)
        .arg("Check")
        .arg(&a)
        .arg(&b)
        .arg(blocked.join("under-a-file"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(java.stdout.take().unwrap()).lines();
    let mut next = || out.next().expect("a line").unwrap();
    assert_eq!(next(), "before 0");
    assert_eq!(next(), "threw java.lang.Exception true");
    assert_eq!(next(), "same true");
    let info = next();
    let mut f = info.strip_prefix("info ").expect(&info).split(' ');
    let (port, token) = (f.next().unwrap().to_string(), f.next().unwrap().to_string());
    assert_eq!(get_status(&port, &token), 200);
    assert_eq!(get_status(&port, "wrong"), 401);
    writeln!(java.stdin.as_mut().unwrap()).unwrap();
    assert_eq!(next(), "after true");
    assert!(java.wait().unwrap().success());
}
