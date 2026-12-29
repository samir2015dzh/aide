//! `agents.go`: the ACP agents Aide knows, and how each is started.

use std::sync::LazyLock;

use super::{Agent, App, Layout, Provider};

fn s(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|x| x.to_string()).collect()
}

fn agent(name: &str, command: &str, args: &[&str]) -> Agent {
    Agent { name: name.into(), command: command.into(), args: s(args), ..Default::default() }
}

/// `Agents`: the ACP agents Aide knows, in the order a machine lists them.
pub static AGENTS: LazyLock<Vec<Agent>> = LazyLock::new(|| {
    vec![
        agent("gemini", "gemini", &["--acp"]),
        antigravity_agent(std::env::consts::OS),
        Agent {
            paths: s(&[
                ".local/bin/cursor-agent",
                ".local/share/cursor-agent/cursor-agent",
                "AppData/Local/cursor-agent/cursor-agent.exe",
            ]),
            desktop_apps: s(&["Cursor.app"]),
            auth: s(&["cursor_login"]),
            ..agent("cursor", "cursor-agent", &["acp"])
        },
        agent("copilot", "copilot", &["--acp"]),
        Agent {
            paths: s(&[".opencode/bin/opencode", ".local/bin/opencode"]),
            desktop_apps: s(&["OpenCode.app"]),
            env: s(&["OPENCODE_DISABLE_AUTOUPDATE=1"]),
            ..agent("opencode", "opencode", &["acp"])
        },
        agent("qwen", "qwen", &["--acp"]),
        agent("goose", "goose", &["acp"]),
        agent("auggie", "auggie", &["--acp"]),
        Agent {
            paths: s(&[".kimi-code/bin/kimi", ".kimi/bin/kimi", ".local/bin/kimi"]),
            names: s(&["Kimi Code", "Kimi"]),
            ..agent("kimi", "kimi", &["acp"])
        },
        Agent {
            paths: s(&[".local/bin/kiro-cli", "AppData/Local/Kiro-Cli/kiro-cli.exe"]),
            desktop_apps: s(&["Kiro.app"]),
            names: s(&["Kiro"]),
            ..agent("kiro", "kiro-cli", &["acp"])
        },
        Agent {
            paths: s(&[".qoder/bin/qodercli", ".qoder/entry/qoder", ".local/bin/qodercli"]),
            desktop_apps: s(&["Qoder.app"]),
            names: s(&["Qoder"]),
            ..agent("qoder", "qodercli", &["--acp"])
        },
        Agent {
            paths: s(&[".qoder-cn/bin/qoderclicn", ".qoder-cn/entry/qodercn", ".local/bin/qoderclicn"]),
            names: s(&["Qoder CN"]),
            ..agent("qodercn", "qoderclicn", &["--acp"])
        },
        Agent { paths: s(&[".local/bin/mcode"]), names: s(&["MiniMax Code"]), ..agent("mcode", "mcode", &["acp"]) },
        Agent {
            dsh_presets: true,
            version_not_in_handshake: true,
            apps: vec![
                App {
                    bundle: "DSH Desktop.app".into(),
                    exec: "Contents/MacOS/DSH Desktop".into(),
                    script: "Contents/Resources/app.asar.unpacked/lib/desktop-cli.js".into(),
                    ..Default::default()
                },
                // Windows also finds it where its installer says.
                App {
                    bundle: "DeepSeek Harness".into(),
                    exec: "DeepSeek Harness.exe".into(),
                    script: "resources/app.asar/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js".into(),
                    windows: crate::WindowsApp {
                        names: s(&["DeepSeek Harness", "DSH Desktop"]),
                        exes: s(&["DeepSeek Harness.exe", "DSH Desktop.exe"]),
                        guids: s(&["1bf39983-50d0-5fe0-9ef4-cece76f67c5e"]), // com.deepseek.dsh
                    },
                },
            ],
            ..agent("deepseek", "dsh", &["--profile", "acp"])
        },
        Agent { names: s(&["CodeBuddy", "WorkBuddy"]), ..agent("codebuddy", "codebuddy", &["--acp"]) },
        Agent {
            auth: s(&["cached_token", "xai.api_key"]),
            ..agent("grok", "grok", &["--no-auto-update", "agent", "stdio"])
        },
    ]
});

/// `antigravityAgent`: Antigravity's ACP server, as it is installed on
/// goos ("linux", "macos", "windows").
pub fn antigravity_agent(goos: &str) -> Agent {
    let mut command = "agy_acp_server.par".to_string();
    let mut args = Vec::new();
    let mut paths = vec![format!(".local/share/antigravity-acp/{command}")];
    if goos == "windows" {
        command = "agy_acp_server.exe".into();
        paths =
            vec![format!(".local/share/antigravity-acp/{command}"), format!("AppData/Local/antigravity-acp/{command}")];
    } else if goos == "linux" {
        args = s(&["--uid="]); // the entry point in Google's ACP registry
    }
    let last = paths.last().cloned().unwrap_or_default();
    let dir = last.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default();
    Agent {
        name: "antigravity".into(),
        command,
        args,
        layouts: antigravity_cli(goos, &dir),
        paths,
        desktop_apps: s(&["Antigravity.app"]),
        ..Default::default()
    }
}

/// `AntigravityDir`: where Aide installs Google's Antigravity ACP server
/// (with what its archive keeps beside it) for the built-in agent to find
/// it (工单 #133): the last of the places it looks, under home.
pub fn antigravity_dir(home: &str, goos: &str) -> String {
    let paths = antigravity_agent(goos).paths;
    let dir = paths.last().and_then(|p| p.rsplit_once('/')).map(|(d, _)| d).unwrap_or_default();
    aide_base::paths::join(&[home, dir])
}

/// `antigravityCLI`: Antigravity's CLI, which serves ACP too.
fn antigravity_cli(goos: &str, dir: &str) -> Vec<Layout> {
    let args = s(&["acp", "--process-per-session"]);
    if goos == "windows" {
        return vec![
            Layout { path: format!("{dir}/cli_windows_x64.exe"), args: args.clone() },
            Layout { path: format!("{dir}/cli_windows_arm64.exe"), args },
        ];
    }
    vec![Layout { path: format!("{dir}/antigravity"), args }]
}

/// `Providers`: a provider of each agent, its binary looked up on
/// path_env ("": the login shell's PATH).
pub fn providers(path_env: &str) -> Vec<Provider> {
    AGENTS.iter().map(|a| Provider::new(a.clone(), path_env)).collect()
}
