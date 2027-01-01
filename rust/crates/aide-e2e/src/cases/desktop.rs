//! The desktop app's specs, each with a world of its own.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use aide_e2e::desktop::{Desktop, fixture};
use aide_e2e::dsh::{DshHost, dsh_home, dsh_session, old_dsh_bridge, put_dsh_plugin, repo_file, write_dsh_session};
use aide_e2e::releases::{Releases, Updatable, VERSIONS};
use aide_e2e::worlds::{ClaudeSession, accounts294_world, agy_app_world, continue_on_world};
use aide_e2e::*;
use iv1::{TaskVisibility::TASK_VISIBILITY_ALL as ALL, Workspace::WORKSPACE_IN_PLACE as IN_PLACE};

/// The specs that run on Windows too (docs/windows.md §14); the others are
/// the Mac's (its menu bar, Touch ID, moving to Applications, the process
/// limit). scripts/e2e_shards.py reads the names here.
const WINDOWS_SPECS: &[&str] = &[
    "archiveddelete",
    "attention",
    "batch205",
    "batchk",
    "diffnotes",
    "dsh",
    "motion",
    "overview",
    "rollback",
    "search",
    "session",
    "sessionlist",
    "settings",
    "sheets",
    "shell",
    "tray",
    "ui-polish-132",
    "windows",
    "workspace",
];

/// These specs read back what they copied. The clipboard is the whole
/// computer's, so they run one at a time, before the specs that run side by
/// side.
const CLIPBOARD_SPECS: &[&str] = &["batch248", "health", "longpaste", "session", "settings", "sheets", "sidechat"];

/// Playwright drives the real Electron app (apps/desktop/e2e) against
/// sessions in every state the app shows, played by a scripted ACP agent
/// through the real relay, owner's aided and agent CLI. Each spec file gets a
/// world of its own (the specs change it), and they run side by side.
/// AIDE_DESKTOP_GREP picks tests by name.
///
/// With AIDE_DESKTOP_PREVIEW=<seconds> it keeps one world up instead, so the
/// app can be looked at against it:
///
///     AIDE_DESKTOP_PREVIEW=1800 cargo run -p aide-e2e -- -run TestDesktop -timeout 60m
///     AIDE_SOCKET=<socket it prints> pnpm --dir apps/desktop dev
pub fn TestDesktop(t: &T) {
    if let Some(n) = env("AIDE_DESKTOP_PREVIEW").and_then(|n| n.parse().ok()) {
        let w = World::with_sessions(t, "", vec![]);
        println!("sessions ready; open the app with:\nAIDE_SOCKET={} pnpm --dir apps/desktop dev", w.mac.sock);
        std::thread::sleep(secs(n));
        return;
    }
    // The app bundles the release notes up to VERSION: the oldest release's
    // alone, so the specs read the same history however many follow.
    let app = Desktop::build(t, &["VERSION=0.1.0-rc7"]);
    app.warm_up(t);
    let grep = env("AIDE_DESKTOP_GREP");
    let mut args = vec!["--pass-with-no-tests"];
    args.extend(grep.iter().flat_map(|g| ["--grep", g]));
    let spec = |t: &T, name: &str| {
        let w = world(t, name);
        app.spec(t, name, &w.fixture, &[], &args);
    };
    let here = |name: &String| match name.as_str() {
        "health" => cfg!(target_os = "macos"), // the Mac's process limit
        n => WINDOWS_SPECS.contains(&n) == cfg!(windows) || !only_windows(n),
    };
    let files = std::fs::read_dir(join(&[&app.dir, "e2e"])).or_fatal(t, "the specs").flatten();
    let names = files.filter_map(|f| Some(f.file_name().to_str()?.strip_suffix(".spec.ts")?.to_string()));
    let mut names: Vec<String> = names.filter(here).collect();
    names.sort();
    let (alone, together): (Vec<_>, Vec<_>) = names.iter().partition(|n| CLIPBOARD_SPECS.contains(&n.as_str()));
    for name in alone {
        t.run(name, |t| spec(t, name));
    }
    let spec = &spec;
    t.run_parallel(together.into_iter().map(|n| (n.clone(), Box::new(move |t: &T| spec(t, n)) as _)).collect());
}

/// The owner's Mac a spec finds, and what the spec reads of it.
struct World {
    t: T,
    mac: Arc<OwnerMac>,
    /// app.ts's Fixture.
    fixture: Value,
}

/// The world of a spec: most have a session in every state the app shows.
fn world(t: &T, name: &str) -> World {
    let deepseek = || format!("AIDE_DEEPSEEK_BIN={}", fake(t, "fakeacp"));
    let script = |name: &str, text: &str| {
        let bin = join(&[&t.temp_dir(), name]);
        write_script(t, &bin, &format!("#!/bin/sh\n{text}"));
        bin
    };
    let dsh = if name.starts_with("dsh") || name == "compaction292" { dsh_home(t) } else { String::new() };
    let in_dsh = |more: &[&str]| concat(&[format!("DSH_HOME={dsh}"), deepseek()], more);
    // What the spec's fixture has besides.
    let mut more = json!({});

    let env = match name {
        // Its Gemini tells the machine its models, as Gemini CLI does.
        "newsession" => strings(&["FAKE_ACP_CONFIG=1"]),
        // Its Gemini offers modes, to change a session's while it runs (工单 #170).
        "sessionmode" => strings(&["FAKE_ACP_MODES=ask,auto"]),
        // Qwen with models and efforts, to change a session's in place (工单 #296).
        "modelswitch296" => {
            let options = "FAKE_ACP_CONFIG=1 FAKE_ACP_MODELS=alpha,beta FAKE_ACP_EFFORTS='beta=low|high'";
            vec![format!(
                "AIDE_QWEN_BIN={}",
                script("qwen", &format!("{options} exec {} \"$@\"\n", fake(t, "fakeacp")))
            )]
        }
        // DeepSeek Harness is there; Claude Code is not, whatever this
        // computer has, nor Antigravity's server, which the Connect page
        // installs from a registry of the test's into a home of its own (工单 #133).
        "connect" => {
            let home = t.temp_dir();
            strings(&[
                deepseek(),
                format!("AIDE_CLAUDE_BIN={}", join(&[&home, "no-claude"])),
                format!("HOME={home}"),
                format!("USERPROFILE={home}"),
                format!("AIDE_ACP_REGISTRY_URL={}", super::antigravityinstall::registry(t, false).0),
            ])
        }
        // Claude Code signed in, listing its models with their efforts (工单
        // #180 C): one of the test's own, whatever this computer has.
        "agentsettings" | "batch180" | "batchd" | "batchg" | "link" => vec![models_claude(t)],
        // DSH on this Mac: for its bot page and its settings page (工单 #97),
        // failing its turns (工单 #105), and saying how large its context is,
        // as it does of the owner's own model (工单 #287).
        "batchj-botsettings" | "batchj-failures" | "context287" => vec![deepseek()],
        // DSH with its permission presets (工单 #89).
        "batchi-projects" => strings(&[&deepseek(), "FAKE_ACP_PRESETS="]),
        // Claude Code listing its models, and DSH telling its own in a
        // session (工单 #98, #99), not the world's Gemini's: by provider, as
        // DSH offers them, the same model by its API and its account lines,
        // and a custom provider's in a model option of its own.
        "batchj-models" => {
            let model = |id: &str, name: &str| json!({"value": id, "name": name});
            let api = [
                model("deepseek/deepseek-v4-flash", "deepseek-v4-flash"),
                model("deepseek/deepseek-v4-pro", "deepseek-v4-pro"),
            ];
            let account = [model("deepseek-account/deepseek-v4-flash", "DeepSeek-V4.1-Flash")];
            let custom = [model("magpie/group/deepseek-v4.1", "group/deepseek-v4.1")];
            let providers = json!([
                {"id": "llm", "groups": [{"name": "DeepSeek", "models": api},
                    {"name": "DeepSeek Account", "models": account}]},
                {"id": "custom_llm", "groups": [{"name": "magpie", "models": custom}]}]);
            let options = format!("FAKE_ACP_PRESETS= FAKE_ACP_CONFIG=1 FAKE_ACP_PROVIDERS='{providers}'");
            let dsh = script("dsh", &format!("{options} exec {} \"$@\"\n", fake(t, "fakeacp")));
            vec![models_claude(t), format!("AIDE_DEEPSEEK_BIN={dsh}")]
        }
        // Claude Code, its command line not signed in; `auth login` signs it
        // in (工单 #51).
        "batche" => {
            let text = r#"case "$1 $2" in
"--version ") echo "2.1.330 (Claude Code)";;
"auth status") if [ -f "$0-signed-in" ]; then echo '{"loggedIn":true}'; else echo '{"loggedIn":false}'; fi;;
"auth login") sleep 2; touch "$0-signed-in";;
esac
"#;
            vec![format!("AIDE_CLAUDE_BIN={}", script("claude", text))]
        }
        // Claude Code's command line keeping its own sign-in, the Claude
        // desktop app signed in beside it (工单 #108).
        #[cfg(unix)]
        "batchj-login" => {
            let (dir, env) = signins::sign_in_claude(t);
            more["claudeDir"] = dir.into();
            env
        }
        // Claude Code whose sign-in prints its address and takes the code
        // back (工单 #118).
        "batchk" => {
            let (env, dir) = signins::address_login_claude(t);
            more["claudeDir"] = dir.into();
            env
        }
        // Codex 0.170.0 here, 0.171.0 out on its release channel (所有者
        // 2026-12-16, 更新提醒样式 A), as TestAgentCLIUpdate has it.
        "updates286" => {
            let npm = http::serve(t, |path| match path {
                "/@openai%2Fcodex/latest" => http::Answer::of(200, r#"{"name":"@openai/codex","version":"0.171.0"}"#),
                _ => 503.into(),
            });
            let (codex, _) = super::agentupdate::updating_codex(t, r#"echo 0.171.0 > "$d/version""#);
            vec![format!("AIDE_CODEX_BIN={codex}"), format!("AIDE_NPM_REGISTRY={npm}")]
        }
        // A short stall limit, so a quiet turn reads stalled within the spec.
        "states" => strings(&["AIDE_STALL_AFTER=5"]),
        // The owner's own DSH session, and DSH (with the Aide plugin) to take
        // it over through; dsh283: the plugin out of date.
        "dsh" | "dsh283" => in_dsh(&["AIDE_DSH_DESKTOP_APP=DSH Desktop e2e none"]),
        // DSH Desktop open, its Aide plugin an old one that never comes up
        // (工单 #307).
        "dsh307" => in_dsh(&["AIDE_DSH_SILENT_AFTER=1s", "AIDE_DSH_DESKTOP_APP=DSH Desktop e2e 307"]),
        // DSH compacting its context (in its log), and the owner's own DSH
        // session that did (工单 #292).
        "compaction292" => {
            use super::dshnative::{dsh_log, events, turn};
            let compaction = |what: &str| json!({"type": what, "data": {"compactionId": "k", "turn": 1}});
            let done = events(6, vec![compaction("compaction/start"), compaction("compaction/end")]);
            let turn = [turn(0, "整理一下这个仓库的文档", "整理好了。"), done].concat();
            dsh_log(t, &dsh, "dsh-compacted", "/work/demo", json!({}), &[turn]);
            in_dsh(&[])
        }
        // The owner's ruling as it stands: a new agent's message to another's
        // session waits for them.
        "held" => strings(&["AIDE_TEST_NEW_AGENT_DAYS="]),
        // The Claude app's own session, in a checkout of a GitHub repository
        // that no project holds: going on with it in Aide adds it first (工单
        // #181). Claude Code answers a turn, resumed or not.
        "claudesessions" => {
            let (local, config, repo) = (t.temp_dir(), t.temp_dir(), t.temp_dir());
            git(t, &repo, &["init", "-q"]);
            git(t, &repo, &["remote", "add", "origin", "git@github.com:octo/site.git"]);
            let site = ClaudeSession {
                id: "c-site",
                title: "改首页",
                cwd: &repo,
                at: SystemTime::now() - 60 * MINUTE,
                prompt: "首页标题改一下",
                reply: "改好了。",
            };
            site.write(t, &join(&[&local, "Claude-Data", "claude_pubid", "claude-code-sessions"]), &config);
            vec![format!("LOCALAPPDATA={local}"), format!("CLAUDE_CONFIG_DIR={config}"), models_claude(t)]
        }
        // Antigravity, and the Antigravity app's own conversations (工单 #184).
        "agysessions" => agy_app_world(t),
        // Antigravity's, on every system: 工单 #205, #206, #208, #209, #211, #217.
        "batch205" => {
            let gemini = signins::gemini_home(t);
            let usage = r"### Session Usage\n- **Session total:** 800 tokens\n\n### Quota Limits\n- **Gemini Models**\n  - **Weekly Limit Remaining:** 86% remaining (resets Oct 09, 2026, 08:00 UTC)\n- **Claude and GPT models**\n  - **Weekly Limit Remaining:** 94% remaining";
            strings(&[
                format!("GEMINI_HOME={gemini}"),
                format!("AIDE_ANTIGRAVITY_BIN={}", fake(t, "fakeacp")),
                format!("FAKE_ACP_AGY_STORE={gemini}"),
                "FAKE_ACP_AGENT_VERSION=1.5.2".into(),
                format!("FAKE_ACP_USAGE={usage}"),
                "FAKE_ACP_FORK=1".into(),
            ])
        }
        // A gh of the test's own, with a pull request of a session's branch (工单 #190).
        "prpanel" => {
            let (gh, env) = fake_gh(t);
            more["ghDir"] = gh.into();
            env
        }
        // Claude Code's week running out before it resets, in the session
        // bar's badge (所有者 2026-12-19).
        #[cfg(unix)]
        "quotabadge" => fixtures::quota_badge_world(t),
        // Claude Code and Codex naming each account and reading its usage in
        // its folder (工单 #294).
        "accounts294" => accounts294_world(t),
        // Antigravity keeping each account's sign-in in its folder (工单 #191).
        #[cfg(unix)]
        "accounts" => signins::accounts_world(t),
        // Claude Code and Antigravity, each switched to another account (工单 #238).
        #[cfg(unix)]
        "relogin" => {
            let dir = t.temp_dir();
            write(t, &join(&[&dir, "models"]), "gemini-hydrogen");
            let gemini = format!("GEMINI_HOME={}", signins::gemini_home(t));
            concat(&super::relogin::relogin_env(t, &dir), &[gemini])
        }
        _ => vec![],
    };

    let mut w = match name {
        // A managed workspace's session.
        "workspace" => World::workspace(t),
        // Agents that can go back (ACP's can't, 工单 #113); 工单 #295/#296
        // write and link a page.
        "rollback" | "batch248" | "share" => World::in_place(t),
        "diffnotes" => World::with_changes(t),
        // The scripted agent, which leaves work running in the background
        // (工单 #276), writes a long conversation (工单 #308), or says and asks
        // what the spec needs (insession, answernext).
        "background276" | "longsession308" | "insession" | "answernext" => World::scripted(t, &[], "0"),
        // It takes a message in the middle of a turn; an ACP agent can't (工单 #302).
        // Nor can it be held to changing nothing, so it has no side chat.
        "steer302" | "sidechat" => World::scripted(t, &gemini_env(t), "0"),
        // It hits its quota, and a rate limit retried ten minutes later, long
        // enough for the spec to read when (工单 #293).
        "quota293" => World::scripted(t, &[], "10m"),
        "receipts277" => World::unfinished(t),
        _ => World::with_sessions(t, name, env),
    };
    w.fixture.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());

    match name {
        "dsh" | "dsh283" => {
            let log = dsh_session(t, &dsh);
            let plugin = if name == "dsh" {
                stopped_dsh_session(t, &dsh);
                repo_file(&["apps", "dsh-bridge", "src", "index.ts"])
            } else {
                old_dsh_bridge(t, "0.3.0") // than the one Aide ships (工单 #283)
            };
            let host = DshHost::with(t, "dsh-bridge-host.mjs", &dsh, &log, &plugin);
            w.fixture["dshHost"] = host.talk.proc.pid().into();
            w.fixture["dshHome"] = dsh.into();
            w.fixture["dshLog"] = log.into();
            t.cleanup(move || drop(host));
        }
        "dsh307" => {
            w.fixture["dshLog"] = dsh_session(t, &dsh).into();
            put_dsh_plugin(t, &dsh, "0.3.0", SystemTime::now() - 600 * 60 * MINUTE);
            w.fixture["dshHome"] = dsh.into();
            let app = super::dsh_offline307::desktop_app(t, "DSH Desktop e2e 307");
            t.cleanup(move || drop(app));
        }
        // work-mac: another machine in the rows, with a second project (工单
        // #292, #295); one a 继续 can't reach (工单 #306); one whose turn the
        // spec freezes; one on the map (工单 #119); one whose setting it changes.
        "list295" | "unfinished306" | "states" | "batchk" | "keepawake" => w.add_work_mac(),
        "session" => {
            w.add_work_mac();
            w.add_folder_sessions();
            w.add_repo_session();
        }
        // acme/widget on its GitHub, and an agent's session there.
        "newsession" => w.add_repo_session(),
        "held" => fixtures::held_message(&w.mac),
        // vps-1 as its service runs it, a newer version out (工单 #250).
        "machineupdate" => {
            if !cfg!(target_os = "linux") {
                t.skip("stands in for systemd");
            }
            let releases = Releases::new(t);
            let [old, new, ..] = VERSIONS;
            for v in [old, new] {
                releases.add(v);
            }
            releases.publish(old);
            let vps = Updatable::new(&w.mac, &releases, "vps-1", old, &["AIDE_FAKE_PROVIDERS=1"]);
            eventually(t, MINUTE, "vps-1 online on the old version", || {
                w.mac.app().machine(&vps.id).is_some_and(|m| m.online && m.status.version == old)
            });
            releases.publish(new);
            w.fixture["versions"] = json!([old, new]);
            t.cleanup(move || drop((vps, releases)));
        }
        // work-mac where 迁移我 can go on, lab-mac without its project (工单 #250).
        "continueon" => {
            let id = continue_on_world(&w.mac);
            w.keep("迁移我", id);
        }
        // Muse, a personal agent that logged in once and isn't connected
        // (工单 #82, #97, #202).
        "rosterdelete" | "batchj-botsettings" | "personalconvs" => {
            w.add_muse(None);
        }
        "prpanel" => w.add_pull_requests(),
        "agentcontrol284" => w.add_controlled(),
        // aided restarting under the open app (工单 #285).
        "unseen285" => w.fixture["restartDir"] = w.restart_on_ask().into(),
        _ => {}
    }
    w
}

/// AIDE_CLAUDE_BIN naming a Claude Code that lists its models as 2.1.330
/// does, asked as its SDK asks (each alias with the specific model it runs,
/// 工单 #99), and runs a session on the one --model names, saying so in its
/// init line and in each answer.
fn models_claude(t: &T) -> String {
    let answer =
        repo_file(&["rust", "crates", "aide-provider", "testdata", "claude", "claude-2.1.330-initialize.jsonl"]);
    let bin = join(&[&t.temp_dir(), "claude"]);
    let text = r#"#!/bin/sh
case "$1" in --version) echo "2.1.330 (Claude Code)"; exit;; auth) echo '{"loggedIn":true}'; exit;; esac
model=sonnet id=
while [ $# -gt 0 ]; do case "$1" in --model) model=$2;; --session-id|--resume) id=$2;; esac; shift; done
read first
case "$first" in *'"aide-models"'*) cat 'ANSWER'; exit;; esac
case "$model" in sonnet) m=claude-sonnet-5-5;; opus) m=claude-opus-5-5;; fable) m=claude-fable-5-2;; haiku) m=claude-haiku-5-5;; *) m=$model;; esac
echo '{"type":"system","subtype":"init","session_id":"'$id'","model":"'$m'"}'
while read prompt; do
	echo '{"type":"user","message":{"role":"user","content":"x"},"isReplay":true}'
	echo '{"type":"assistant","message":{"content":[{"type":"text","text":"running on '$m'"}]}}'
	echo '{"type":"result","subtype":"success","result":"running on '$m'"}'
done
"#;
    write_script(t, &bin, &text.replace("ANSWER", &answer));
    format!("AIDE_CLAUDE_BIN={bin}")
}

/// A gh command line of the test's own (工单 #190, docs/pull-requests.md),
/// first on the PATH aided gives its agents, signed in and answering from
/// canned JSON (never the network): the branch its pr-branch file names has
/// pull request #7 with a failed check and a review comment; any other branch
/// has none. Each command it is given is written to its log. Its folder, and
/// the environment that has it: with a login shell that keeps the PATH as it
/// is (a real one may put the computer's own gh first).
fn fake_gh(t: &T) -> (String, Vec<String>) {
    let dir = t.temp_dir();
    let at = |name: &str| join(&[&dir, name]);
    let check = |name: &str, conclusion: &str, job: u32| {
        json!({"__typename": "CheckRun", "name": name, "workflowName": "CI", "status": "COMPLETED",
            "conclusion": conclusion,
            "detailsUrl": format!("https://github.com/acme/widget/actions/runs/101/job/{job}")})
    };
    let view = json!({"number": 7, "url": "https://github.com/acme/widget/pull/7", "title": "Fix the login page",
        "state": "OPEN", "isDraft": false, "reviewDecision": "CHANGES_REQUESTED", "headRefOid": "0123abc",
        "statusCheckRollup": [check("lint", "SUCCESS", 201), check("unit-tests", "FAILURE", 202)], "comments": []});
    let lines = json!([{"id": 501, "user": {"login": "alice"}, "body": "This returns before closing the file.",
        "path": "login.go", "line": 12, "html_url": "https://github.com/acme/widget/pull/7#discussion_r501",
        "created_at": "2026-11-01T09:00:00Z"}]);
    write(t, &at("view.json"), view.to_string());
    write(t, &at("lines.json"), lines.to_string());
    write(t, &at("pr-branch"), "none");
    let gh = r#"#!/bin/sh
d='DIR'
echo "$*" >> "$d/log"
case "$1 $2" in
"auth status") exit 0;;
"pr view") if [ "$3" = "$(cat "$d/pr-branch")" ]; then cat "$d/view.json"; else echo "no pull requests found for branch \"$3\"" >&2; exit 1; fi;;
"api -X") case "$4" in *comments*) cat "$d/lines.json";; *) echo '[]';; esac;;
*) echo "the fake gh does not do: $*" >&2; exit 2;;
esac
"#;
    write_script(t, &at("gh"), &gh.replace("DIR", &dir));
    let shell = join(&[&t.temp_dir(), "sh"]);
    write_script(
        t,
        &shell,
        "#!/bin/sh\n# As a login shell: run the command with the PATH given.\nexec /bin/sh -c \"$2\"\n",
    );
    let env = vec![format!("PATH={dir}:{}", env("PATH").unwrap_or_default()), format!("SHELL={shell}")];
    (dir, env)
}

/// Writes the owner's session "dsh-stopped" (工单 #171): a turn stopped by its
/// owner, one cut short by DSH's process exiting, and the turn DSH ran on
/// with once it started again.
fn stopped_dsh_session(t: &T, home: &str) {
    let at = now_millis() - 3_600_000;
    let text = |s: &str| json!([{"type": "text", "text": s}]);
    let start = |n: u32| ("turn/start", json!({"turn": n}));
    let end = |n: u32, why: Value| ("turn/end", json!({"turn": n, "reason": why}));
    let asked = |id: &str, s: &str| {
        ("user/message", json!({"id": id, "role": "user", "content": text(s), "source": {"kind": "user"}}))
    };
    let said = json!({"id": "a3", "role": "assistant", "content": text("单测都过了。"), "source": {"kind": "model"}});
    let events = [
        start(1),
        asked("m1", "跑一遍全部测试"),
        end(1, json!({"kind": "aborted", "reason": {"kind": "user"}})),
        start(2),
        asked("m2", "只跑单测"),
        end(2, json!({"kind": "interrupted"})),
        start(3),
        ("assistant/message", json!({"message": said})),
        end(3, json!({"kind": "completed"})),
    ];
    let events: Vec<Value> = events
        .into_iter()
        .enumerate()
        .map(|(seq, (kind, data))| {
            let mut e = json!({"type": kind, "seq": seq, "time": at, "data": data});
            if kind.ends_with("/message") {
                e["surfaceOp"] = "append".into();
            }
            e
        })
        .collect();
    write_dsh_session(t, home, "dsh-stopped", at, &events);
}

impl World {
    fn of(mac: OwnerMac) -> World {
        World { t: mac.t.clone(), fixture: fixture(&mac), mac: Arc::new(mac) }
    }

    /// The scripted agent as every coding agent (it can go back, ACP's can't),
    /// a failed turn retried after retry.
    fn scripted(t: &T, env: &[String], retry: &str) -> World {
        let env = concat(env, &["AIDE_FAKE_PROVIDERS=1"]);
        World::of(OwnerMac::with(t, Setup { env, args: strings(&["--retry-delay", retry]), ..Setup::default() }))
    }

    /// A session in every state the app shows, played by a scripted ACP
    /// agent as Gemini; Codex installed, not logged in, offering fakecodex's
    /// models: the same whatever this computer has. env adds to its
    /// environment; a few specs need more.
    fn with_sessions(t: &T, name: &str, env: Vec<String>) -> World {
        let brings = |name: &str| env.iter().any(|e| e.starts_with(name));
        let github = t.temp_dir();
        let mut all = concat(&gemini_env(t), &["FAKE_ACP_MODELS=gemini-3-pro"]);
        all.extend(super::repo::github_env(&github));
        if !brings("AIDE_NPM_REGISTRY=") {
            // No release channel says anything newer: the overview's update
            // banner (#286) only where a spec asks for it.
            all.push(format!("AIDE_NPM_REGISTRY={}", http::serve(t, |_| 404.into())));
        }
        if !cfg!(windows) && !brings("AIDE_CODEX_BIN=") {
            all.push(format!("AIDE_CODEX_BIN={}", logged_out_codex(t, &t.temp_dir(), "")));
        }
        all.extend(env);
        let grant = Some(lv1::GrantSpec { agents: strings(&["gemini"]), ..Default::default() });
        // Its rate limit fails at once.
        let args = strings(&["--retry-delay", "0"]);
        // Agents' doorbells, which may call webhooks on this computer.
        let doorbells = matches!(name, "settings" | "hooks281");
        let mac = OwnerMac::with(t, Setup { env: all, args, grant, ..Setup::default() });
        if doorbells {
            mac.relay_args.lock().unwrap().push("--mcp".into());
            mac.relay_env.lock().unwrap().push("AIDE_MCP_LOCAL_WEBHOOKS=1".into());
            mac.restart_relay();
            eventually(t, secs(30), "the machine back online", || {
                !mac.cli(secs(30), &["project", "list"]).stdout.contains("offline")
            });
        }
        let mut w = World::of(mac);
        w.fixture["github"] = github.into();
        w.add_states();
        #[cfg(unix)]
        if name == "health" {
            // Its aided may start only 80 more processes than the user runs;
            // the spec takes them.
            *w.mac.nproc.lock().unwrap() = super::health::user_processes(t) + 80;
            w.mac.restart_owner(false);
        }
        if name == "onboarding" {
            w.fixture["fresh"] = (0..12).map(|i| fresh_owner(t, i)).collect();
        }
        w
    }

    /// A session of the agent's in a project worked on in place, 就地.
    fn in_place(t: &T) -> World {
        let mut w = World::scripted(t, &[], "0");
        w.add_project("live", &git_repo(t, &[("app.txt", "live\n")]), true);
        w.run_session("live", "claude", "就地");
        let any = w.mac.worktree("any");
        w.fixture["worktrees"] = any.trim_end_matches("any").trim_end_matches(['/', '\\']).into();
        w
    }

    /// `in_place` with sessions the owner started in the app: 批注改动, whose
    /// first turn added src/app.js and changed README.md (the owner's notes on
    /// its changes go to it as the owner's message), and two in a folder that
    /// only holds others, no repository itself (工单 #314): 仓库在外面 works
    /// in a repository elsewhere, 没有仓库 in none.
    fn with_changes(t: &T) -> World {
        let mut w = World::in_place(t);
        w.add_project("box", &t.temp_dir(), false);
        let elsewhere = join(&[&git_repo(t, &[("plc.txt", "one\n")]), "plc.txt"]);
        let changes = r"write src/app.js const a = 1;\nconst b = 2;\nconst c = 3;
write README.md # demo\n\n更多说明
say 写好了";
        for (project, title, prompt) in [
            ("demo", "批注改动", changes),
            ("box", "仓库在外面", &format!("write {elsewhere} two\nsay 改好了")),
            ("box", "没有仓库", "write todo.txt 买牛奶\nsay 记下了"),
        ] {
            let id = w.start(project, "claude", title, prompt);
            let s = w.mac.app_idle(MINUTE, &id, 1);
            if s.created_by != "owner" {
                fatal!(t, "the owner's session: {s:?}");
            }
            w.opened(&id);
        }
        w
    }

    /// A session of muse's, 点检工单 #18, that is to open a pull request and
    /// whose turn ended saying its branch tasks still run (工单 #277):
    /// unfinished, its receipt delivered.
    fn unfinished(t: &T) -> World {
        let w = World::scripted(t, &[], "0");
        let prompt = "say 采集端与主系统两个分支任务还在跑，待收拢后跑验证、开成对 PR。";
        let args = ["--as", "muse", "--expect-pr", "--title", "点检工单 #18", "--prompt", prompt];
        let (s, r) = w.mac.start_session(secs(30), &args);
        if s.session_id.is_empty() {
            fatal!(t, "start: {r:?}");
        }
        eventually(t, MINUTE, "its receipt delivered", || {
            let to = &w.mac.get(&s.session_id).all["receipt"]["recipients"];
            matches!(list(to), [one] if one["state"] == "sent")
        });
        w
    }

    /// 工作区申请, a session in a managed workspace that asked for a tool
    /// (approved, provisioned, then confirmed) and a piece of information
    /// (rejected), muse being both its starter and the workspace's
    /// coordinator.
    fn workspace(t: &T) -> World {
        use super::workspace_requests::{address_of, managed_project};
        let mut w = World::of(OwnerMac::fake(t));
        let mac = w.mac.clone();
        let all = lv1::GrantSpec { task_visibility: ALL.into(), ..Default::default() };
        let muse = mac.add_agent("muse", Some(all));
        let channel = json!({"coordinator": address_of(&mac, &muse, "muse"), "coordinator_name": "muse"});
        let mark = json!({"workspace_id": "ws-desk", "channel": channel});
        managed_project(&mac, "wsdesk", &join(&[&t.temp_dir(), "桌面 工作区"]), "app", &mark);
        let does = |args: &[&str]| mac.cli_as(&muse, 2 * MINUTE, args).must(t, args.join(" "), 0, &[]);

        let tool = json!({"kind": "tool", "item": "ripgrep", "version": "14.1.0", "purpose": "search", "repo": "app",
            "source": "https://example.com/ripgrep"});
        let info = json!({"kind": "info", "item": "本机时区", "purpose": "日志时间"});
        let prompt = format!("tool workspace_request {tool}\ntool workspace_request {info}");
        let start = ["session", "start", "--project", "wsdesk", "--title", "工作区申请", "-o", "json", "--wait"];
        let id = SessionJson::first(&does(&[&start[..], &["--prompt", &prompt]].concat()).stdout).session_id;
        let events = does(&["session", "events", &id, "--limit", "500", "-o", "json"]).json();
        let mut asked: Vec<&str> = vec![];
        find(&events, "request_id", &mut |v| {
            let id = text(v);
            if asked.last() != Some(&id) {
                asked.push(id);
            }
        });
        let [tool, info] = asked[..] else { fatal!(t, "the requests: {asked:?} in {events}") };
        let send = ["message", "send", "--to", &id, "--wait"];
        for (request, status, note) in [
            (info, "rejected", "探测类默认拒绝：日志一律用 UTC。"),
            (tool, "approved", "低风险，直批。"),
            (tool, "provisioned", "已放进工具库，版本 14.1.0。"),
        ] {
            let reply = ["--workspace-request", request, "--status", status, "--message", note];
            does(&[&send[..], &reply].concat());
        }
        let confirm = format!("tool workspace_confirm {}", json!({"request_id": tool}));
        does(&[&send[..], &["--message", &confirm]].concat());
        w.keep("工作区申请", id);
        w
    }

    /// Has the spec find the session under title.
    fn keep(&mut self, title: &str, id: String) {
        self.fixture["sessions"][title] = id.into();
    }

    /// Starts a session as the app does; its id.
    fn start(&mut self, project: &str, agent: &str, title: &str, prompt: &str) -> String {
        let session = sv1::StartSessionRequest { title: title.into(), ..in_project(project, agent, prompt) };
        let id = self.mac.app_start(&self.mac.machine_id, session);
        self.keep(title, id.clone());
        id
    }

    /// Runs a short session of the agent's in project, which the owner then
    /// opened.
    fn run_session(&mut self, project: &str, agent: &str, title: &str) {
        self.run_with(&["--project", project], agent, title, "say 好");
    }

    /// `run_session` with a prompt, in the project, or repository, that at
    /// says; asked again for a minute.
    fn run_with(&mut self, at: &[&str], agent: &str, title: &str, prompt: &str) {
        let args = ["-o", "json", "--agent", agent, "--title", title, "--prompt", prompt, "--wait"];
        let args = [&["session", "start"], at, &args].concat();
        let mut id = String::new();
        eventually(&self.t, MINUTE, &format!("the session {title}"), || {
            id = SessionJson::first(&self.mac.cli(2 * MINUTE, &args).stdout).session_id;
            !id.is_empty()
        });
        self.opened(&id);
        self.keep(title, id);
    }

    /// Marks a finished session opened, as if the owner had looked at it
    /// before the spec starts: it is done, not a new result
    /// (docs/session-states.md §7; attention.spec.ts has its own new ones).
    fn opened(&self, id: &str) {
        let seen = sv1::MarkSessionSeenRequest { session_id: id.into(), opened: true, ..Default::default() };
        eventually(&self.t, MINUTE, &format!("{id} opened by the owner"), || {
            self.mac.app().mark_session_seen(seen.clone()).is_ok()
        });
    }

    fn add_project(&self, id: &str, path: &str, in_place: bool) {
        let mut req = lv1::AddProjectRequest {
            machine_id: self.mac.machine_id.clone(),
            project_id: id.into(),
            path: path.into(),
            ..Default::default()
        };
        if in_place {
            req.workspace = IN_PLACE.into();
        }
        self.mac.app().add_project(req).or_fatal(&self.t, format_args!("add the project {id}"));
    }

    /// Starts a session in every state the app shows.
    fn add_states(&mut self) {
        let (t, mac) = (self.t.clone(), self.mac.clone());
        let mut start = |title: &str, prompt: &str, more: &[&str]| {
            let args = [&["--agent", "gemini", "--title", title, "--prompt", prompt], more].concat();
            let (s, r) = mac.start_session(2 * MINUTE, &args);
            if s.session_id.is_empty() {
                fatal!(t, "{title}: {r:?}");
            }
            self.keep(title, s.session_id.clone());
            s.session_id
        };
        // This one named a model (for its context card); the others follow
        // the agent's own.
        let hello = "say 先写文件\nwrite hello.txt hello\nshell echo ran > ran.txt\nsay 好了";
        let done = start("写 hello", hello, &["--wait", "--model", "gemini-3-pro"]);
        mac.turn(&done, "write hello.txt hello again\nsay 改好了");
        start("限流", "fail rate limited", &["--wait"]);
        start("崩溃", "say 开始\ncrash", &["--wait"]);
        start("选颜色", "ask 选哪个颜色|红,蓝", &["--wait"]);
        // A long command, the fake agent's own (REQ-20261124-01: no system
        // sleep on any OS), shown as a running tool call.
        let long = start("跑很久", "tool-sleep 1800s", &[]);
        let archived = start("归档的", "say hi", &["--wait"]);
        self.opened(&done);
        mac.cli_ok(secs(30), &["session", "archive", &archived]);
        eventually(&t, MINUTE, "the long session runs its command", || {
            let events = mac.cli(secs(30), &["session", "events", &long]).stdout;
            mac.get(&long).status == "running" && events.contains("sleep 1800")
        });
    }

    /// Joins a second Mac, work-mac, as a machine only, with two sessions run
    /// there; the spec may take it offline.
    fn add_work_mac(&mut self) {
        let (t, mac) = (self.t.clone(), self.mac.clone());
        let (work, _) = mac.other_mac("work-mac", &gemini_env(&t));
        self.fixture["otherMac"] = mac.logged().last().unwrap().pid().into(); // the one other_mac started
        let id = mac.log_in_machine_only(&work, &mac.app().status(&t), "work-mac").local_machine_id;
        let billing = git_repo(&t, &[("README.md", "# billing\n")]);
        work.new_project(&id, "billing", &billing).or_fatal(&t, "add billing");
        for title in ["在另一台 Mac 上", "也在另一台 Mac 上"] {
            self.run_with(&["--project", "work-mac/billing"], "gemini", title, "say 在那边");
        }
    }

    /// Adds two projects worked on in place on this Mac, a plain folder
    /// (notes) and a git repository on branch feature/card (live), and runs a
    /// session in each.
    fn add_folder_sessions(&mut self) {
        let t = self.t.clone();
        let notes = t.temp_dir();
        write(&t, &join(&[&notes, "notes.md"]), "notes\n");
        let live = git_repo(&t, &[("README.md", "# live\n")]);
        git(&t, &live, &["checkout", "-q", "-b", "feature/card"]);
        self.add_project("notes", &notes, false);
        self.add_project("live", &live, true);
        self.run_session("notes", "gemini", "不在仓库里");
        self.run_session("live", "gemini", "就地");
    }

    /// Puts acme/widget on the world's GitHub, with a main branch.
    fn put_on_github(&self) {
        let bare = join(&[text(&self.fixture["github"]), "acme", "widget.git"]);
        git(&self.t, &self.mac.repo, &["init", "-q", "--bare", "-b", "main", &bare]);
        git(&self.t, &self.mac.repo, &["push", "-q", &bare, "HEAD:refs/heads/main"]);
    }

    /// Runs a session in acme/widget, 来自 GitHub, on this Mac (work-mac may
    /// be online too).
    fn add_repo_session(&mut self) {
        self.put_on_github();
        self.run_with(&["--repo", "acme/widget", "--machine", "owner-mac"], "gemini", "来自 GitHub", "say 好");
    }

    /// Starts two sessions of the owner's in acme/widget: 修登录页, whose
    /// branch has the fake gh's pull request, and 开个 PR, whose branch has
    /// none yet.
    fn add_pull_requests(&mut self) {
        self.put_on_github();
        for title in ["修登录页", "开个 PR"] {
            let session = sv1::StartSessionRequest {
                repo: "acme/widget".into(),
                title: title.into(),
                ..in_project("", "gemini", "write login.go package login\nsay 好了")
            };
            let id = self.mac.app_start(&self.mac.machine_id, session);
            let s = self.mac.app_idle(2 * MINUTE, &id, 1);
            if s.created_by != "owner" || s.branch.is_empty() {
                fatal!(self.t, "{title}: {s:?}");
            }
            self.opened(&id);
            self.keep(title, id);
        }
        let branch = format!("aide/{}", text(&self.fixture["sessions"]["修登录页"]));
        write(&self.t, &join(&[text(&self.fixture["ghDir"]), "pr-branch"]), branch);
    }

    /// Logs in Muse, a personal agent of the owner's; its environment.
    fn add_muse(&self, scope: Option<lv1::GrantSpec>) -> Vec<String> {
        let env = vec![format!("AIDE_HOME={}", self.t.temp_dir()), "AIDE_LINK=off".into()];
        self.mac.login_agent(&env, "Muse", scope);
        env
    }

    /// Two sessions the owner started in the app (工单 #284), one that Muse,
    /// which sees every session, stopped in its turn, the other it archived,
    /// both for the owner.
    fn add_controlled(&mut self) {
        let (t, mac) = (self.t.clone(), self.mac.clone());
        let scope = lv1::GrantSpec { agents: strings(&["gemini"]), task_visibility: ALL.into(), ..Default::default() };
        let muse = self.add_muse(Some(scope));
        for (title, prompt, status, verb) in
            [("代停示例", "sleep 120s", "running", "interrupt"), ("代归档示例", "say 好了", "idle", "archive")]
        {
            let id = self.start("demo", "gemini", title, prompt);
            eventually(&t, MINUTE, &format!("{title} {status}"), || {
                let r = mac.cli_as(&muse, secs(30), &["session", "get", &id, "-o", "json"]);
                SessionJson::first(&r.stdout).status == status
            });
            mac.cli_as(&muse, MINUTE, &["session", verb, &id]).must(&t, verb, 0, &[]);
        }
    }

    /// A folder where a file named restart has the owner's aided (this Mac's
    /// machine with it) stop and start again, as an update or a restart of the
    /// service does; restarted appears there once it answers.
    fn restart_on_ask(&self) -> String {
        let dir = self.t.temp_dir();
        let (ask, done) = (join(&[&dir, "restart"]), join(&[&dir, "restarted"]));
        let (over, mac, t) = (Arc::new(AtomicBool::new(false)), self.mac.clone(), self.t.clone());
        let on = over.clone();
        let watch = std::thread::spawn(move || {
            while !on.load(Ordering::SeqCst) {
                std::thread::sleep(millis(200));
                if std::fs::remove_file(&ask).is_ok() {
                    let _ = std::fs::remove_file(&done);
                    mac.owner().stop();
                    mac.start_owner();
                    mac.connect_app();
                    write(&t, &done, "");
                }
            }
        });
        self.t.cleanup(move || {
            over.store(true, Ordering::SeqCst);
            let _ = watch.join();
        });
        dir
    }
}

/// Calls f with every value under key in v, in order.
fn find<'a>(v: &'a Value, key: &str, f: &mut impl FnMut(&'a Value)) {
    match v {
        Value::Object(m) => {
            for (k, v) in m {
                if k == key { f(v) } else { find(v, key, f) }
            }
        }
        Value::Array(l) => l.iter().for_each(|v| find(v, key, f)),
        _ => {}
    }
}

/// A Codex in dir, installed and not logged in, that offers fakecodex's
/// models; it runs first before all.
fn logged_out_codex(t: &T, dir: &str, first: &str) -> String {
    let bin = join(&[dir, "codex"]);
    let text =
        r#"case "$1" in --version) echo "codex-cli 0.48.0";; login) echo "Not logged in"; exit 1;; app-server) exec"#;
    write_script(t, &bin, &format!("#!/bin/sh\n{first}{text} '{}';; esac\n", fake(t, "fakecodex")));
    bin
}

/// An owner's aided nobody has set up yet, and a relay of its own, for a
/// first-run test (each can be set up once: that claims its relay). Its
/// coding agents are stand-ins, so the first run shows the same on every
/// computer: Claude Code logged in, Codex installed but not logged in, and
/// Gemini CLI played by the scripted ACP agent (the one that can run
/// sessions). The first one's checks wait each for a file named after
/// the agent in the folder gate, so a test sees the agents being checked and
/// lets each check end when it chooses; the ninth's computer has no coding
/// agent at all.
fn fresh_owner(t: &T, i: usize) -> Value {
    let (tmp, relay) = (t.temp_dir(), RelayServer::start(t));
    let gate = if i == 0 { join(&[&tmp, "gate"]) } else { String::new() };
    // This computer's own agents are none of its (a workflow's runner has some).
    let mut names = strings(&["claude", "codex"]);
    names.extend(aide_provider::acp::AGENTS.iter().map(|a| a.name.to_string()));
    let missing = join(&[&tmp, "not-installed"]);
    let mut env: Vec<String> = names.iter().map(|n| format!("AIDE_{}_BIN={missing}", n.to_uppercase())).collect();
    if i != 8 {
        let wait = |agent: &str| match gate.as_str() {
            "" => String::new(),
            gate => format!("[ \"$1\" = --version ] && while [ ! -e '{gate}/{agent}' ]; do sleep 0.1; done\n"),
        };
        if !gate.is_empty() {
            std::fs::create_dir(&gate).or_fatal(t, &gate);
        }
        let stub = |name: &str, text: &str| {
            let bin = join(&[&tmp, name]);
            write_script(t, &bin, &format!("#!/bin/sh\n{}{text}\n", wait(name)));
            format!("AIDE_{}_BIN={bin}", name.to_uppercase())
        };
        // An ACP agent is checked by starting it, and asked for no version.
        let started = |agent: &str| wait(agent).replace("[ \"$1\" = --version ] && ", "");
        let acp = |agent: &str| format!("{}exec '{}' \"$@\"", started(agent), fake(t, "fakeacp"));
        let claude = r#"case "$1" in --version) echo "2.1.4 (Claude Code)";; auth) echo '{"loggedIn":true}';; esac"#;
        env.extend([
            stub("claude", claude),
            stub("gemini", &acp("gemini")),
            stub("antigravity", &acp("antigravity")),
            format!("AIDE_CODEX_BIN={}", logged_out_codex(t, &tmp, &wait("codex"))),
            format!("FAKE_ACP_STATE={}", join(&[&tmp, "fakeacp"])),
            format!("GEMINI_HOME={}", join(&[&tmp, "gemini"])),
        ]);
    }
    let sock = join(&[&program::short_temp(t), "o.sock"]);
    let args = ["run", "--owner", "--data-dir", &join(&[&tmp, "owner"]), "--socket", &sock];
    let aided = start(t, &format!("fresh-{i} owner"), &env, &program(&bin_dir(t), "aided"), &args);
    aided.told_on_failure(t);
    Local::connect(t, &sock);
    let mut f = json!({"socket": sock, "relayURL": relay.url, "claimCode": relay.setup_code()});
    if !gate.is_empty() {
        f["gate"] = gate.into();
    }
    f
}

/// Whether a spec is for Windows alone.
fn only_windows(name: &str) -> bool {
    matches!(name, "windows" | "tray")
}
