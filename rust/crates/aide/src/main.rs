//! aide, the command agents run (工单 #320 C1; cmd/aide): the commands are
//! aide-cli's.

fn main() {
    // Go takes arguments as they are, UTF-8 or not.
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    std::process::exit(aide_cli::main(&args));
}
