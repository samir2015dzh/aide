use aide_e2e::*;

/// Sets up sessions in every state the app's sessions page shows, with this
/// computer's real Claude Code and Codex, then keeps them up for
/// AIDE_APP_PREVIEW seconds so a dev build of the desktop app can be looked
/// at against them:
///
///     AIDE_APP_PREVIEW=900 aide-e2e -run TestAppPreview
///     AIDE_SOCKET=<socket it prints> pnpm --dir apps/desktop dev
pub fn TestAppPreview(t: &T) {
    let up = env("AIDE_APP_PREVIEW").and_then(|s| s.parse().ok()).unwrap_or(0);
    if up == 0 {
        t.skip("set AIDE_APP_PREVIEW=<seconds>");
    }
    let path = env("PATH").unwrap_or_default();
    let path = format!("PATH={path}:/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin");
    let w = OwnerMac::with_agents(t, &[path], &["claude", "codex"]);
    let calc = "function add(a, b) {\n  return a - b\n}\n\nmodule.exports = { add }\n";
    write(t, &join(&[&w.repo, "calc.js"]), calc);
    git(t, &w.repo, &["add", "."]);
    git(t, &w.repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "calc"]);

    let session = |code: i32, args: &[&str]| {
        let (s, r) = w.start_session(secs(480), args);
        if r.code != code {
            fatal!(t, "start {args:?}: {r:?}");
        }
        s.session_id
    };
    let haiku = |code: i32, args: &[&str]| session(code, &[&["--agent", "claude", "--model", "haiku"], args].concat());
    haiku(
        0,
        &[
            "--wait",
            "--prompt",
            "修复 calc.js 里 add 函数的 bug（现在返回的是两数之差），再写一个 calc.test.js 用 node 的 assert 验证，然后用 node 运行它。",
        ],
    );
    let about = "读一下 README.md 和 calc.js，用两三句话说明这个项目是做什么的。不要修改任何文件。";
    session(0, &["--agent", "codex", "--wait", "--title", "说明项目用途", "--prompt", about]);
    haiku(
        8,
        &[
            "--wait",
            "--prompt",
            "Ask me which color I prefer, Red or Blue, with your tool for asking the user a question, and wait for my answer. Then reply with only the chosen color.",
        ],
    );
    haiku(0, &["--prompt", "用 shell 运行 `sleep 900`，结束后回复 done。"]);
    let id = haiku(0, &["--wait", "--prompt", "Reply with just: hello"]);
    w.cli_ok(secs(30), &["session", "archive", &id]);

    t.log(format_args!("sessions ready; open the app with:\nAIDE_SOCKET={} pnpm --dir apps/desktop dev", w.sock));
    std::thread::sleep(secs(up));
    let out = w.owner().output();
    if t.failed() || out.contains("panic") {
        t.log(out);
    }
}
