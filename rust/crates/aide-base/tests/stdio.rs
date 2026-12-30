//! A program that leaves a child running ends for whoever reads its output,
//! and a child given its streams still writes to them.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const ROLE: &str = "AIDE_TEST_STDIO";

/// This test's program again, in role.
fn me(role: &str) -> Command {
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.args(["the_output_ends_with_the_program", "--exact", "--nocapture", "--test-threads=1"]).env(ROLE, role);
    c
}

#[test]
fn the_output_ends_with_the_program() {
    match std::env::var(ROLE).as_deref() {
        Ok("parent") => {
            aide_base::stdio::own();
            me("stays").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
            assert!(me("says").status().unwrap().success());
            std::process::exit(0);
        }
        Ok("stays") => {
            std::thread::sleep(Duration::from_secs(20));
            std::process::exit(0);
        }
        Ok("says") => {
            println!("from the child");
            std::process::exit(0);
        }
        _ => {}
    }
    let at = Instant::now();
    let out = me("parent").output().unwrap();
    assert!(at.elapsed() < Duration::from_secs(15), "its output ended {:?} later, with its child", at.elapsed());
    assert!(String::from_utf8_lossy(&out.stdout).contains("from the child"), "{out:?}");
}
