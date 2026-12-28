//! `aide-mobile-core`: the phone app's owner role in a process of its own
//! (e2e/mobile_test.go's TestMobileCoreProcess, in Rust). It starts the
//! core with its data in the directory named by its argument, or else by
//! `AIDE_TEST_MOBILE_CORE`, and says on stdout `core <port> <token>`, or
//! `error <err>` (and exits 1). Then each line on stdin is done as the app
//! does it: `pause` when it leaves the front, `resume` when it comes back,
//! `network` when its network changed; `did <line>` says it was. At the
//! end of stdin it exits.

use tokio::io::AsyncBufReadExt;

#[tokio::main]
async fn main() {
    let dir =
        std::env::args_os().nth(1).or_else(|| std::env::var_os("AIDE_TEST_MOBILE_CORE")).filter(|d| !d.is_empty());
    let Some(dir) = dir else {
        eprintln!("usage: aide-mobile-core DIR (or AIDE_TEST_MOBILE_CORE=DIR)");
        std::process::exit(2);
    };
    let c = match aide_owner::mobile::Core::start(&dir, aide_owner::stderr_log()).await {
        Ok(c) => c,
        Err(e) => {
            println!("error {}", aide_owner::go_text(&e));
            std::process::exit(1);
        }
    };
    println!("core {} {}", c.port(), c.token());
    let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        match line.as_str() {
            "pause" => c.pause().await,
            "resume" => c.resume().await,
            "network" => c.reconnect(),
            _ => {}
        }
        println!("did {line}");
    }
    std::process::exit(0);
}
