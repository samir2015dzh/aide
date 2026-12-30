//! aide, the command agents run (工单 #320 C1; cmd/aide): the commands are
//! aide-cli's.

use std::io::Write;
use std::path::PathBuf;

use aide_provider::acp;
use futures_util::future::BoxFuture;

fn main() {
    aide_base::stdio::own();
    // Go takes arguments as they are, UTF-8 or not.
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    std::process::exit(aide_cli::main(&args, antigravity, update));
}

fn antigravity<'a>(
    method: &'a str,
    output: &'a mut (dyn Write + Send),
    stop: BoxFuture<'a, ()>,
) -> BoxFuture<'a, Result<(), String>> {
    Box::pin(async move {
        let p = acp::providers("").into_iter().find(|p| p.agent.name == "antigravity").ok_or("unknown agent")?;
        p.login_until(method, output, stop).await.map_err(|e| e.to_string())
    })
}

fn update(check: bool, yes: bool, output: &mut (dyn Write + Send)) -> BoxFuture<'_, Result<(), String>> {
    let data = PathBuf::from(aide_base::paths::data_dir());
    Box::pin(async move { aide_update::Updates::new(&data, aide_cli::VERSION, None).run(output, check, yes).await })
}
