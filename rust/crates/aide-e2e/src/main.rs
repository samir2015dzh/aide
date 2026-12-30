//! Aide's end-to-end tests: `aide-e2e [-run re] [-skip re] [-list re]
//! [-timeout 45m] [-parallel n]`, as go test takes them. `aide-e2e
//! -build-releases dir` makes what the tests of updates install.

// The tests are named as they always were: their times and the shards of CI
// go by the name.
#![allow(non_snake_case)]

mod cases;

use aide_e2e::testing::{self, Test};

include!(concat!(env!("OUT_DIR"), "/tests.rs"));

fn main() {
    // What a test leaves running on Windows must not hold the pipe a CI step
    // reads to its end.
    aide_base::stdio::own();
    std::env::set_current_dir(aide_e2e::program::repo_root()).expect("the repository's folder");
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [what, dir] = args.as_slice()
        && what == "-build-releases"
    {
        let dir = std::path::absolute(dir).expect("the releases' folder");
        std::process::exit(aide_e2e::releases::build(&dir).map_err(|e| eprintln!("{e}")).is_err() as i32);
    }
    std::process::exit(testing::main(TESTS, aide_e2e::program::isolate));
}
