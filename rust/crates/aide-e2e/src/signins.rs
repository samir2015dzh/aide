//! Stand-ins of the coding agents that keep a sign-in of their own, and what
//! a machine says of its agents.

use aide_proto::aide::local::v1 as lv1;
use aide_proto::aide::machine::v1 as mv1;

use crate::program::{bin_dir, program};
use crate::testing::{OrFatal, T};
use crate::util::*;
use crate::world::OwnerMac;

impl OwnerMac {
    /// What the first machine the app lists says of its agent name; an empty
    /// one while it says nothing.
    pub fn agent_status(&self, name: &str) -> mv1::AgentStatus {
        let first = self.machines().and_then(|ms| ms.into_iter().next());
        let agents = first.map(|m| m.status.agents.clone()).unwrap_or_default();
        agents.into_iter().find(|a| a.name == name).unwrap_or_default()
    }

    /// Starts signing this computer's machine's agent in, or as how says.
    #[track_caller]
    pub fn sign_in_agent(&self, agent: &str, how: lv1::StartMachineAgentLoginRequest) -> mv1::AgentLogin {
        let req =
            lv1::StartMachineAgentLoginRequest { machine_id: self.machine_id.clone(), agent: agent.into(), ..how };
        let r = self.app().start_machine_agent_login(req).or_fatal(&self.t, format_args!("sign {agent} in"));
        r.login.into_option().unwrap_or_default()
    }
}

/// Antigravity's folder with its server signed in; for GEMINI_HOME.
#[track_caller]
pub fn gemini_home(t: &T) -> String {
    let gemini = t.temp_dir();
    write(t, &join(&[&gemini, "antigravity-acp", "settings.json"]), r#"{"auth":{"type":"oauth-personal"}}"#);
    gemini
}

/// The environment of a machine with Antigravity's server (the scripted
/// agent) keeping its sign-in where GEMINI_HOME says, as the real one does
/// (工单 #191): signed in in its normal folder; an account the owner adds is
/// signed in to from Aide, the server writing its sign-in in that account's
/// folder.
#[cfg(unix)]
#[track_caller]
pub fn accounts_world(t: &T) -> Vec<String> {
    let bin = join(&[&t.temp_dir(), "antigravity"]);
    let fake = program(&bin_dir(t), "fakeacp");
    let text = format!("#!/bin/sh\nexport FAKE_ACP_AUTH=oauth-personal FAKE_ACP_AUTH_HOME=1\nexec '{fake}' \"$@\"\n");
    write_script(t, &bin, &text);
    vec![format!("GEMINI_HOME={}", gemini_home(t)), format!("AIDE_ANTIGRAVITY_BIN={bin}")]
}

/// A stand-in Claude Code for 工单 #118 (fakeclaude), keeping its sign-in in
/// a folder: its `auth login` prints the address to open and takes the code
/// back. What aided needs to run it, and the folder.
#[track_caller]
pub fn address_login_claude(t: &T) -> (Vec<String>, String) {
    let dir = t.temp_dir();
    let fake = program(&bin_dir(t), "fakeclaude");
    (vec![format!("AIDE_CLAUDE_BIN={fake}"), format!("FAKE_CLAUDE_DIR={dir}")], dir)
}

/// A stand-in Claude Code whose command line keeps its own sign-in (工单
/// #108), in a folder: signed in while signed-in is there, its `auth status`
/// saying nothing clear while vague is, and saying signed in while claims-in
/// is whatever its sessions find (a stale answer). `auth login` signs it in,
/// writing what it was run with to login-args. A session signed in answers;
/// one not signed in fails as Claude Code does, "Not logged in · Please run
/// /login". The Claude desktop app beside it is signed in (LOCALAPPDATA in
/// the environment), which signs none of this in. The folder, and what aided
/// needs.
#[cfg(unix)]
#[track_caller]
pub fn sign_in_claude(t: &T) -> (String, Vec<String>) {
    let dir = t.temp_dir();
    let local = join(&[&dir, "local"]);
    let data = join(&[&local, "Claude-Data", "claude_somepub"]);
    std::fs::create_dir_all(join(&[&data, "claude-code", "2.1.330"])).or_fatal(t, "the desktop app's folder");
    write(
        t,
        &join(&[&data, "config.json"]),
        r#"{"oauth:tokenCacheV2":"opaque","lastKnownAccountUuid":"00000000-0000-4000-8000-000000000000","windowSizeWasSignedIn":true}"#,
    );
    let bin = join(&[&dir, "claude"]);
    let text = r#"#!/bin/sh
d=DIR
case "$1 $2" in
"--version ") echo "2.1.330 (Claude Code)"; exit;;
"auth status") if [ -f $d/vague ]; then echo "unknown command: auth"; exit 1; elif [ -f $d/signed-in ] || [ -f $d/claims-in ]; then echo '{"loggedIn":true}'; else echo '{"loggedIn":false}'; fi; exit;;
"auth login") echo "$@" > $d/login-args; sleep 3; touch $d/signed-in; exit;;
esac
[ "$2" = /usage ] && exit 0
id=
while [ $# -gt 0 ]; do case "$1" in --session-id|--resume) id=$2;; esac; shift; done
read first
case "$first" in *'"aide-models"'*) exit;; esac
if [ ! -f $d/signed-in ]; then
	echo '{"type":"result","subtype":"success","is_error":true,"result":"Not logged in · Please run /login"}'
	exit 1
fi
echo '{"type":"system","subtype":"init","session_id":"'$id'","model":"claude-sonnet-5-5"}'
while :; do
	echo '{"type":"user","message":{"role":"user","content":"x"},"isReplay":true}'
	echo '{"type":"assistant","message":{"content":[{"type":"text","text":"done, signed in"}]}}'
	echo '{"type":"result","subtype":"success","result":"done, signed in"}'
	read prompt || exit 0
done
"#;
    write_script(t, &bin, &text.replace("DIR", &dir));
    (dir, vec![format!("AIDE_CLAUDE_BIN={bin}"), format!("LOCALAPPDATA={local}")])
}
