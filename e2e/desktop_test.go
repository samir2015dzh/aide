package e2e

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider/acp"
)

// desktopFixture is what the desktop app's Playwright tests get
// (AIDE_E2E_FIXTURE): the owner daemon's socket, the sessions by title,
// and the agent CLI to change things while the app looks.
type desktopFixture struct {
	Socket   string            `json:"socket"`
	Sessions map[string]string `json:"sessions"`
	CLI      string            `json:"cli"`
	CLIEnv   []string          `json:"cliEnv"`
	// Owner daemons nobody has set up yet, for the first-run tests (each
	// can be set up once: that claims its relay).
	Fresh []freshOwner `json:"fresh"`
	// The process group of a second Mac, a machine only with a finished
	// session on it, for the spec to take offline (0 when none).
	OtherMac int `json:"otherMac"`
	// Where git on this Mac finds github.com: owner/name is
	// <github>/owner/name.git (url.insteadOf, in the daemon's environment).
	GitHub string `json:"github"`
	// The dsh spec: the stand-in DSH Host running the Aide bridge plugin,
	// for the spec to stop it as DSH Desktop quitting would (0 when none).
	DSHHost int    `json:"dshHost,omitempty"`
	DSHHome string `json:"dshHome,omitempty"`
	// The owner's session's log there: what the stand-in DSH Host was asked to set goes beside it (.actions).
	DSHLog string `json:"dshLog,omitempty"`
	// The batchj-login spec: the stand-in Claude Code's folder (signInClaude), where the spec signs it out.
	ClaudeDir string `json:"claudeDir,omitempty"`
	// The prpanel spec: the fake gh's folder, its log of what it was asked there (fakeGhEnv).
	GhDir string `json:"ghDir,omitempty"`
	// The unseen285 spec: a folder where a file named restart has the owner
	// daemon (this Mac's machine with it) stop and start again while the app
	// stays open; restarted appears once it answers again (restartOnAsk).
	RestartDir string `json:"restartDir,omitempty"`
	Worktrees  string `json:"worktrees,omitempty"` // rollback: where the sessions' worktrees are
	owner      *ownerMac
}

// freshOwner is an owner daemon not set up yet: its socket, a relay of its
// own and that relay's claim code. A test signer watches it: it creates the
// root key when asked and approves every signature.
type freshOwner struct {
	Socket    string `json:"socket"`
	RelayURL  string `json:"relayURL"`
	ClaimCode string `json:"claimCode"`
	// Gate, when set, is a directory: each coding agent's version check
	// waits there for a file named after it, so a test sees the agents
	// being checked and lets each check end when it chooses.
	Gate string `json:"gate,omitempty"`
}

// windowsSpecs are the specs that run on Windows too (docs/windows.md §14);
// the others are the Mac's (its menu bar, Touch ID, moving to
// Applications, the process limit).
var windowsSpecs = map[string]bool{"attention": true, "windows": true, "tray": true, "dsh": true, "shell": true, "motion": true, "search": true, "overview": true, "sheets": true, "settings": true, "session": true, "sessionlist": true, "rollback": true, "diffnotes": true, "workspace": true, "batchk": true, "ui-polish-132": true, "archiveddelete": true, "batch205": true}

// These specs read back what they copied. The clipboard is the whole
// computer's, so they run one at a time, before the specs that run side by
// side (a parallel subtest starts only when the serial ones are done).
var clipboardSpecs = map[string]bool{"health": true, "longpaste": true, "session": true, "settings": true, "sheets": true, "batch248": true}

// TestDesktop runs the desktop app's end-to-end tests: Playwright drives
// the real Electron app (apps/desktop/e2e) against sessions in every state
// the app shows, played by a scripted ACP agent through the real relay,
// owner daemon and agent CLI. Each spec file gets a world of its own (the
// tests change it), and they run side by side. AIDE_DESKTOP_GREP picks
// tests by name.
//
// With AIDE_DESKTOP_PREVIEW=<seconds> it keeps one world up instead, so
// the app can be looked at against it:
//
//	AIDE_DESKTOP_PREVIEW=1800 go test ./e2e -run TestDesktop -v -timeout 60m
//	AIDE_SOCKET=<socket it prints> pnpm --dir apps/desktop dev
func TestDesktop(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	if _, err := exec.LookPath("pnpm"); err != nil {
		t.Skip("pnpm not installed")
	}
	if secs, _ := strconv.Atoi(os.Getenv("AIDE_DESKTOP_PREVIEW")); secs > 0 {
		f := desktopWorld(t, false, false, false)
		t.Logf("sessions ready; open the app with:\nAIDE_SOCKET=%s pnpm --dir apps/desktop dev", f.Socket)
		time.Sleep(time.Duration(secs) * time.Second)
		return
	}
	dir, _ := filepath.Abs(filepath.Join("apps", "desktop")) // TestMain runs from the repository root
	out := filepath.Join(t.TempDir(), "app")
	// The app bundles the release notes up to VERSION: the oldest release's
	// alone, so the tests read the same history however many releases follow.
	if r := run(t, []string{"AIDE_DESKTOP_OUT=" + out, "VERSION=0.1.0-rc7"}, 5*time.Minute, "pnpm", "--dir", dir, "build"); r.code != 0 {
		t.Fatalf("build: %+v", r)
	}
	// Electron fetches its binary on first use; do it once, not from every spec at the same time.
	if r := run(t, nil, 5*time.Minute, "node", filepath.Join(dir, "node_modules", "electron", "install.js")); r.code != 0 {
		t.Fatalf("electron install: %+v", r)
	}
	// Its first run is slow (macOS checks a newly downloaded app): get that over with too.
	if r := run(t, nil, 5*time.Minute, "pnpm", "--dir", dir, "exec", "electron", "--version"); r.code != 0 {
		t.Fatalf("electron --version: %+v", r)
	}
	specs, _ := filepath.Glob(filepath.Join(dir, "e2e", "*.spec.ts"))
	for _, spec := range specs {
		name := strings.TrimSuffix(filepath.Base(spec), ".spec.ts")
		if name == "packaged" || name == "update" { // TestDesktopPackaged, TestDesktopUpdate
			continue
		}
		// Windows runs its own spec and those ported to it (docs/windows.md §11).
		if runtime.GOOS == "windows" && !windowsSpecs[name] || runtime.GOOS != "windows" && (name == "windows" || name == "tray") {
			continue
		}
		t.Run(name, func(t *testing.T) {
			if !clipboardSpecs[name] {
				t.Parallel()
			}
			var more []string
			if name == "newsession" { // its Gemini tells the machine its models, as Gemini CLI does
				more = append(more, "FAKE_ACP_CONFIG=1")
			}
			if name == "sessionmode" { // its Gemini offers modes, to change a session's while it runs (工单 #170)
				more = append(more, "FAKE_ACP_MODES=ask,auto")
			}
			if name == "modelswitch296" && runtime.GOOS != "windows" { // Qwen with models and efforts, to change a session's in place (工单 #296)
				qwen := filepath.Join(t.TempDir(), "qwen")
				os.WriteFile(qwen, []byte("#!/bin/sh\nFAKE_ACP_CONFIG=1 FAKE_ACP_MODELS=alpha,beta FAKE_ACP_EFFORTS='beta=low|high' exec "+filepath.Join(binaries(t), "fakeacp")+` "$@"`+"\n"), 0o755)
				more = append(more, "AIDE_QWEN_BIN="+qwen)
			}
			if name == "connect" { // DeepSeek Harness is there; Claude Code is not, whatever this computer has
				more = append(more, "AIDE_DEEPSEEK_BIN="+filepath.Join(binaries(t), "fakeacp"+exe), "AIDE_CLAUDE_BIN="+filepath.Join(t.TempDir(), "claude"))
				// Antigravity's server is not, and the Connect page installs it from a registry of the test's into a home of its own (工单 #133).
				home := t.TempDir()
				registry, _ := fakeAntigravityRegistry(t, false)
				more = append(more, "HOME="+home, "USERPROFILE="+home, "AIDE_ACP_REGISTRY_URL="+registry)
			}
			if name == "batch180" { // Claude Code listing its models with their efforts (工单 #180 C)
				more = append(more, "AIDE_CLAUDE_BIN="+modelsClaude(t))
			}
			if name == "batchj-botsettings" { // DSH on this Mac, for its bot page and its settings page (工单 #97)
				more = append(more, "AIDE_DEEPSEEK_BIN="+filepath.Join(binaries(t), "fakeacp"+exe))
			}
			if name == "batchj-failures" { // DSH failing its turns, for the words its failures are told in (工单 #105)
				more = append(more, "AIDE_DEEPSEEK_BIN="+filepath.Join(binaries(t), "fakeacp"+exe))
			}
			if name == "context287" { // DSH saying how large its context is, as it does of the owner's own model (工单 #287)
				more = append(more, "AIDE_DEEPSEEK_BIN="+filepath.Join(binaries(t), "fakeacp"+exe))
			}
			if name == "batchi-projects" { // DeepSeek Harness with its permission presets (工单 #89)
				more = append(more, "AIDE_DEEPSEEK_BIN="+filepath.Join(binaries(t), "fakeacp"+exe), "FAKE_ACP_PRESETS=")
			}
			if name == "batchj-models" { // Claude Code listing its models, and DSH telling its own in a session (工单 #98, #99)
				// Its own models, not the world's Gemini's: by provider, as DSH offers them (工单 #98 补充), the same
				// model by its API and its account lines, and a custom provider's in a model option of its own.
				providers := `[{"id":"llm","groups":[{"name":"DeepSeek","models":[{"value":"deepseek/deepseek-v4-flash","name":"deepseek-v4-flash"},{"value":"deepseek/deepseek-v4-pro","name":"deepseek-v4-pro"}]},` +
					`{"name":"DeepSeek Account","models":[{"value":"deepseek-account/deepseek-v4-flash","name":"DeepSeek-V4.1-Flash"}]}]},` +
					`{"id":"custom_llm","groups":[{"name":"magpie","models":[{"value":"magpie/group/deepseek-v4.1","name":"group/deepseek-v4.1"}]}]}]`
				dsh := filepath.Join(t.TempDir(), "dsh")
				os.WriteFile(dsh, []byte("#!/bin/sh\nFAKE_ACP_PRESETS= FAKE_ACP_CONFIG=1 FAKE_ACP_PROVIDERS='"+providers+"' exec "+filepath.Join(binaries(t), "fakeacp")+` "$@"`+"\n"), 0o755)
				more = append(more, "AIDE_CLAUDE_BIN="+modelsClaude(t), "AIDE_DEEPSEEK_BIN="+dsh)
			}
			if name == "batche" { // Claude Code here, its command line not signed in; `auth login` signs it in (工单 #51)
				dir := t.TempDir()
				signed := filepath.Join(dir, "signed-in")
				claude := filepath.Join(dir, "claude")
				os.WriteFile(claude, []byte(`#!/bin/sh
case "$1 $2" in
"--version ") echo "2.1.330 (Claude Code)";;
"auth status") if [ -f `+signed+` ]; then echo '{"loggedIn":true}'; else echo '{"loggedIn":false}'; fi;;
"auth login") sleep 2; touch `+signed+`;;
esac
`), 0o755)
				more = append(more, "AIDE_CLAUDE_BIN="+claude)
			}
			var claudeDir string
			if name == "batchj-login" { // Claude Code's command line keeping its own sign-in, the Claude desktop app signed in beside it (工单 #108)
				var env []string
				_, claudeDir, env = signInClaude(t)
				more = append(more, env...)
			}
			if name == "batchk" { // Claude Code whose sign-in prints its address and takes the code back (工单 #118)
				var env []string
				env, claudeDir = addressLoginClaude(t)
				more = append(more, env...)
			}
			if name == "updates286" { // Codex 0.170.0 here, 0.171.0 out on its release channel (所有者 2026-12-16, 更新提醒样式 A)
				if runtime.GOOS == "windows" {
					t.Skip("a shell script stands in for Codex")
				}
				more = append(more, codexUpdateWorld(t)...)
			}
			var dshHome string
			if name == "states" { // a short stall limit, so a quiet turn reads stalled within the spec
				more = append(more, "AIDE_STALL_AFTER=5")
			}
			if name == "dsh" || name == "dsh283" { // the owner's own DSH session, and DSH (with the Aide plugin) to take it over through; dsh283: the plugin out of date
				dshHome = dshDesktopHome(t)
				more = append(more, "DSH_HOME="+dshHome, "AIDE_DEEPSEEK_BIN="+filepath.Join(binaries(t), "fakeacp"+exe), "AIDE_DSH_DESKTOP_APP=DSH Desktop e2e none")
			}
			if name == "dsh307" { // DSH Desktop open, its Aide plugin an old one that never comes up (工单 #307)
				dshHome = dshDesktopHome(t)
				more = append(more, "DSH_HOME="+dshHome, "AIDE_DEEPSEEK_BIN="+filepath.Join(binaries(t), "fakeacp"+exe), "AIDE_DSH_SILENT_AFTER=1s", "AIDE_DSH_DESKTOP_APP=DSH Desktop e2e 307")
			}
			if name == "compaction292" { // DSH compacting its context (in its log), and the owner's own DSH session that did (工单 #292)
				home := dshDesktopHome(t)
				writeDSHLog(t, home, map[string]any{"id": "dsh-compacted", "cwd": "/work/demo"}, append(dshTurn(0, 1, "整理一下这个仓库的文档", "整理好了。"),
					dshEvents(6, dshEvent("compaction/start", map[string]any{"compactionId": "k", "turn": 1}), dshEvent("compaction/end", map[string]any{"compactionId": "k", "turn": 1}))...))
				more = append(more, "DSH_HOME="+home, "AIDE_DEEPSEEK_BIN="+filepath.Join(binaries(t), "fakeacp"+exe))
			}
			if name == "held" { // the owner's ruling as it stands: a new agent's message to another's session waits for them
				more = append(more, "AIDE_TEST_NEW_AGENT_DAYS=")
			}
			if name == "claudesessions" { // the Claude app's own session, in a checkout of a GitHub repository
				local, config, repo := t.TempDir(), t.TempDir(), t.TempDir()
				// A real checkout, which no project holds: going on with it in Aide adds it first (工单 #181).
				for _, args := range [][]string{{"init", "-q"}, {"remote", "add", "origin", "git@github.com:octo/site.git"}} {
					if out, err := exec.Command("git", append([]string{"-C", repo}, args...)...).CombinedOutput(); err != nil {
						t.Fatalf("git %v: %v %s", args, err, out)
					}
				}
				claudeAppSession(t, filepath.Join(local, "Claude-Data", "claude_pubid", "claude-code-sessions"), config, "c-site", "改首页", repo, time.Now().Add(-time.Hour), "首页标题改一下", "改好了。")
				// Claude Code that answers a turn, resumed or not.
				more = append(more, "LOCALAPPDATA="+local, "CLAUDE_CONFIG_DIR="+config, "AIDE_CLAUDE_BIN="+modelsClaude(t))
			}
			if name == "agysessions" { // Antigravity here, and the Antigravity app's own conversations (工单 #184)
				more = append(more, agyAppWorld(t)...)
			}
			if name == "batch205" { // Cross-platform Antigravity world for #205/#206/#208/#209/#211/#217
				gemini := t.TempDir()
				os.MkdirAll(filepath.Join(gemini, "antigravity-acp"), 0o700)
				os.WriteFile(filepath.Join(gemini, "antigravity-acp", "settings.json"), []byte(`{"auth":{"type":"oauth-personal"}}`), 0o600)
				usage := `### Session Usage\n- **Session total:** 800 tokens\n\n### Quota Limits\n- **Gemini Models**\n  - **Weekly Limit Remaining:** 86% remaining (resets Oct 09, 2026, 08:00 UTC)\n- **Claude and GPT models**\n  - **Weekly Limit Remaining:** 94% remaining`
				more = append(more,
					"GEMINI_HOME="+gemini,
					"AIDE_ANTIGRAVITY_BIN="+filepath.Join(binaries(t), "fakeacp"+exe),
					"FAKE_ACP_AGY_STORE="+gemini,
					"FAKE_ACP_AGENT_VERSION=1.5.2",
					"FAKE_ACP_USAGE="+usage,
					"FAKE_ACP_FORK=1",
				)
			}
			var ghDir string
			if name == "prpanel" { // a gh of the test's own, with a pull request of a session's branch (工单 #190)
				var env []string
				ghDir, env = fakeGhEnv(t)
				more = append(more, env...)
			}
			if name == "quotabadge" { // Claude Code's week running out before it resets, in the session bar's badge (所有者 2026-12-19)
				more = append(more, quotaBadgeWorld(t)...)
			}
			if name == "accounts294" { // Claude Code and Codex naming each account and reading its usage in its folder (工单 #294)
				more = append(more, accounts294World(t)...)
			}
			if name == "accounts" { // Antigravity here, keeping each account's sign-in in its folder (工单 #191)
				more = append(more, accountsWorld(t)...)
			}
			if name == "relogin" { // Claude Code and Antigravity, each switched to another account (工单 #238)
				env, _ := reloginWorld(t)
				more = append(more, env...)
			}
			var f desktopFixture
			if name == "workspace" { // a managed workspace's session, on the scripted fake agent (workspaceWorld)
				f = workspaceWorld(t)
			} else if name == "rollback" || name == "batch248" || name == "share" { // rollback-capable scripted fake provider (#113 refuses ACP rollback); 工单 #248 rolls back too; 工单 #295/#296 write and link a page
				f = rollbackWorld(t)
			} else if name == "background276" || name == "longsession308" { // the scripted fake agent, which leaves work running in the background (工单 #276), or writes a long conversation (工单 #308)
				f = backgroundWorld(t)
			} else if name == "steer302" { // the scripted fake agent, which takes a message mid-turn, and an ACP one, which can't (工单 #302)
				f = steer302World(t)
			} else if name == "quota293" { // the scripted fake agent hitting its quota, and a rate limit it retries (工单 #293)
				f = quota293World(t)
			} else if name == "receipts277" { // an agent's session whose turn ended with its work not done (工单 #277)
				f = receipts277World(t)
			} else if name == "diffnotes" { // the owner's session whose turn changed files, and an in-place one (工单 #188)
				f = diffNotesWorld(t)
			} else {
				f = desktopWorld(t, name == "onboarding", name == "health", name == "settings" || name == "hooks281", more...)
			}
			f.ClaudeDir = claudeDir
			if name == "dsh" {
				log := dshDesktopSession(t, dshHome)
				dshDesktopStoppedSession(t, dshHome)
				f.DSHHost, f.DSHHome, f.DSHLog = startDSHHost(t, dshHome, log), dshHome, log
			}
			if name == "dsh283" { // the Aide plugin in DSH Desktop older than the one Aide ships (工单 #283)
				log := dshDesktopSession(t, dshHome)
				f.DSHHost, f.DSHHome, f.DSHLog = startDSHHost(t, dshHome, log, oldDSHBridge(t, "0.3.0")), dshHome, log
			}
			if name == "dsh307" {
				f.DSHHome, f.DSHLog = dshHome, dshDesktopSession(t, dshHome)
				putDSHPlugin(t, dshHome, "0.3.0", time.Now().Add(-600*time.Hour))
				startDSHDesktopApp(t, "DSH Desktop e2e 307")
			}
			if name == "list295" { // work-mac: a second machine for the rows' machine names, and a second project (工单 #292, #295)
				f.OtherMac = otherMacSession(t, f)
			}
			if name == "unfinished306" { // work-mac: the machine a 继续 can't reach (工单 #306)
				f.OtherMac = otherMacSession(t, f)
			}
			if name == "states" || name == "batchk" { // work-mac: for states, a turn to start and freeze; for batchk, a second machine's project on the map (工单 #119)
				f.OtherMac = otherMacSession(t, f)
			}
			if name == "session" {
				f.OtherMac = otherMacSession(t, f)
				inPlaceSessions(t, f)
				repoSession(t, f)
			}
			if name == "held" {
				heldMessage(t, f)
			}
			if name == "machineupdate" { // vps-1 on 0.0.1 as its service runs it, 0.0.2 out (工单 #250)
				if runtime.GOOS != "linux" {
					t.Skip("stands in for systemd")
				}
				machineUpdateWorld(t, f)
			}
			if name == "continueon" { // work-mac where 迁移我 can go on, lab-mac without its project (工单 #250)
				continueOnWorld(t, f)
			}
			if name == "rosterdelete" || name == "batchj-botsettings" || name == "personalconvs" { // Muse, a personal agent that logged in once and isn't connected (工单 #82, #97, #202)
				f.owner.loginAgent([]string{"AIDE_HOME=" + t.TempDir(), "AIDE_LINK=off"}, "Muse", nil)
			}
			if name == "newsession" { // acme/widget on its GitHub, and an agent's session there
				repoSession(t, f)
			}
			if name == "prpanel" {
				prSessions(t, f, ghDir)
				f.GhDir = ghDir
			}
			if name == "agentcontrol284" {
				agentControlSessions(t, f)
			}
			if name == "unseen285" { // aided restarting under the open app (工单 #285)
				f.RestartDir = restartOnAsk(t, f.owner)
			}
			file := filepath.Join(t.TempDir(), "fixture.json")
			b, _ := json.Marshal(f)
			os.WriteFile(file, b, 0o644)
			args := []string{"--dir", dir, "exec", "playwright", "test", onlySpec(filepath.Base(spec)), "--pass-with-no-tests"}
			if g := os.Getenv("AIDE_DESKTOP_GREP"); g != "" {
				args = append(args, "--grep", g)
			}
			env := []string{"AIDE_E2E_FIXTURE=" + file, "AIDE_DESKTOP_OUT=" + out, "AIDE_PW_OUT=" + filepath.Join(t.TempDir(), "results")}
			if r := run(t, env, 10*time.Minute, "pnpm", args...); r.code != 0 {
				t.Fatalf("playwright:\n%s\n%s", r.stdout, r.stderr)
			} else {
				t.Log(r.stdout)
			}
		})
	}
}

// modelsClaude is a Claude Code that lists its models as 2.1.330 does,
// asked as its SDK asks (each alias with the specific model it runs, 工单
// #99), and runs a session on the one --model names, saying so in its init
// line and in each answer.
func modelsClaude(t *testing.T) string {
	answer, _ := filepath.Abs(filepath.Join("internal", "provider", "claude", "testdata", "claude-2.1.330-initialize.jsonl"))
	bin := filepath.Join(t.TempDir(), "claude")
	os.WriteFile(bin, []byte(`#!/bin/sh
case "$1" in --version) echo "2.1.330 (Claude Code)"; exit;; auth) echo '{"loggedIn":true}'; exit;; esac
model=sonnet id=
while [ $# -gt 0 ]; do case "$1" in --model) model=$2;; --session-id|--resume) id=$2;; esac; shift; done
read first
case "$first" in *'"aide-models"'*) cat `+answer+`; exit;; esac
case "$model" in sonnet) m=claude-sonnet-5-5;; opus) m=claude-opus-5-5;; fable) m=claude-fable-5-2;; haiku) m=claude-haiku-5-5;; *) m=$model;; esac
echo '{"type":"system","subtype":"init","session_id":"'$id'","model":"'$m'"}'
while read prompt; do
	echo '{"type":"user","message":{"role":"user","content":"x"},"isReplay":true}'
	echo '{"type":"assistant","message":{"content":[{"type":"text","text":"running on '$m'"}]}}'
	echo '{"type":"result","subtype":"success","result":"running on '$m'"}'
done
`), 0o755)
	return bin
}

// desktopWorld is an owner Mac with a session in every state the app
// shows, and (fresh) owner daemons nobody has set up yet for the first run.
// limited: its aided may start only 80 more processes than the user runs
// (health.spec.ts takes them). wake: its relay runs the MCP gateway, which
// keeps agents' doorbells, and may call webhooks on this computer
// (settings.spec.ts sets one up).
func desktopWorld(t *testing.T, fresh, limited, wake bool, more ...string) desktopFixture {
	fake := filepath.Join(binaries(t), "fakeacp")
	// Codex installed, not logged in, offering fakecodex's models: the same
	// whatever this machine has.
	codex := filepath.Join(t.TempDir(), "codex")
	os.WriteFile(codex, []byte(fmt.Sprintf("#!/bin/sh\ncase \"$1\" in --version) echo \"codex-cli 0.48.0\";; login) echo \"Not logged in\"; exit 1;; app-server) exec %q;; esac\n",
		filepath.Join(binaries(t), "fakecodex"))), 0o755)
	env := append([]string{"AIDE_GEMINI_BIN=" + fake, "FAKE_ACP_STATE=" + filepath.Join(t.TempDir(), "fakeacp"), "FAKE_ACP_MODELS=gemini-3-pro"}, more...)
	github := t.TempDir()
	env = append(env, githubEnv(github)...)
	brings := func(name string) bool {
		return slices.ContainsFunc(more, func(e string) bool { return strings.HasPrefix(e, name+"=") })
	}
	if !brings("AIDE_NPM_REGISTRY") { // no release channel says anything newer: the overview's update banner (#286) only where a spec asks for it
		npm := httptest.NewServer(http.NotFoundHandler())
		t.Cleanup(npm.Close)
		env = append(env, "AIDE_NPM_REGISTRY="+npm.URL)
	}
	if runtime.GOOS != "windows" && !brings("AIDE_CODEX_BIN") { // a shell script, unless the spec brings its own Codex
		env = append(env, "AIDE_CODEX_BIN="+codex)
	}
	w := newOwnerMac(t, env, &localv1.GrantSpec{Agents: []string{"gemini"}}, "--retry-delay", "0") // its rate limit fails at once
	if wake {
		w.relay.stop()
		w.relayArgs = append(w.relayArgs, "--mcp")
		w.relayEnv = []string{"AIDE_MCP_LOCAL_WEBHOOKS=1"}
		w.startRelay()
		eventually(t, 30*time.Second, "the machine back online", func() bool {
			return !strings.Contains(w.cli(30*time.Second, "project", "list").stdout, "offline")
		})
	}
	f := desktopFixture{Socket: w.sock, Sessions: desktopSessions(t, w), CLI: filepath.Join(w.bin, "aide"), CLIEnv: w.cliEnv, GitHub: github, owner: w}
	if limited {
		w.nproc = userProcesses(t) + 80
		w.restartOwner(false)
	}
	for i := 0; fresh && i < 12; i++ {
		f.Fresh = append(f.Fresh, newFreshOwner(t, w, fmt.Sprintf("fresh-%d", i), i == 0, i == 8))
	}
	return f
}

// rollbackWorld is an owner Mac running the scripted fake provider (which
// supports conversation + workspace rollback, unlike ACP per 工单 #113), with
// an in-place project and session ("就地") for rollback.spec.ts.
func rollbackWorld(t *testing.T) desktopFixture {
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{}, "--retry-delay", "0")
	ctx := context.Background()
	st, err := w.app.client.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := w.app.client.AddProject(ctx, &localv1.AddProjectRequest{
		MachineId: st.LocalMachineId, ProjectId: "live",
		Path:      gitRepo(t, map[string]string{"app.txt": "live\n"}),
		Workspace: identityv1.Workspace_WORKSPACE_IN_PLACE,
	}); err != nil {
		t.Fatalf("add in-place project: %v", err)
	}
	s := firstSession(w.cli(2*time.Minute, "session", "start", "--project", "live", "-o", "json", "--agent", "claude", "--title", "就地", "--prompt", "say 好", "--wait").stdout)
	if s.SessionID == "" {
		t.Fatal("就地: no session")
	}
	ownerOpened(t, w, s.SessionID)
	return desktopFixture{
		Socket:    w.sock,
		Sessions:  map[string]string{"就地": s.SessionID},
		CLI:       filepath.Join(w.bin, "aide"),
		CLIEnv:    w.cliEnv,
		Worktrees: filepath.Dir(w.worktree("any")),
		owner:     w,
	}
}

// backgroundWorld is an owner Mac running the scripted fake provider as
// Claude Code, whose script leaves work running in the background between
// turns (background <d> <w>): the spec starts its sessions as the app does.
func backgroundWorld(t *testing.T) desktopFixture {
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{}, "--retry-delay", "0")
	return desktopFixture{Socket: w.sock, Sessions: map[string]string{}, CLI: filepath.Join(w.bin, "aide"), CLIEnv: w.cliEnv, owner: w}
}

// steer302World is backgroundWorld with fakeacp as Gemini, whose protocol
// has no way into a running turn (工单 #302).
func steer302World(t *testing.T) desktopFixture {
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1", "AIDE_GEMINI_BIN=" + filepath.Join(binaries(t), "fakeacp"),
		"FAKE_ACP_STATE=" + filepath.Join(t.TempDir(), "fakeacp")}, &localv1.GrantSpec{}, "--retry-delay", "0")
	return desktopFixture{Socket: w.sock, Sessions: map[string]string{}, CLI: filepath.Join(w.bin, "aide"), CLIEnv: w.cliEnv, owner: w}
}

// quota293World is backgroundWorld retrying a turn stopped by a rate limit
// ten minutes later, long enough for the spec to read when (工单 #293 #4).
func quota293World(t *testing.T) desktopFixture {
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{}, "--retry-delay", "10m")
	return desktopFixture{Socket: w.sock, Sessions: map[string]string{}, CLI: filepath.Join(w.bin, "aide"), CLIEnv: w.cliEnv, owner: w}
}

// receipts277World is backgroundWorld with an agent's session 点检工单 #18,
// started by the CLI's agent under the name muse expecting a pull request,
// whose turn ended saying its branch tasks still run (工单 #277): unfinished,
// its receipt delivered.
func receipts277World(t *testing.T) desktopFixture {
	f := backgroundWorld(t)
	w := f.owner
	s, r := w.startSession(30*time.Second, "--as", "muse", "--expect-pr", "--title", "点检工单 #18", "--prompt",
		"say 采集端与主系统两个分支任务还在跑，待收拢后跑验证、开成对 PR。")
	if s.SessionID == "" {
		t.Fatalf("start: %+v", r)
	}
	eventually(t, time.Minute, "its receipt delivered", func() bool {
		var g struct {
			Receipt *struct {
				Recipients []struct{ State string } `json:"recipients"`
			} `json:"receipt"`
		}
		unmarshalSession(w.cli(30*time.Second, "session", "get", s.SessionID, "-o", "json").stdout, &g)
		return g.Receipt != nil && len(g.Receipt.Recipients) == 1 && g.Receipt.Recipients[0].State == "sent"
	})
	return f
}

// diffNotesWorld is rollbackWorld (the scripted fake provider, the in-place
// session 就地) with the owner's own session 批注改动, started as the app
// starts one, whose first turn added src/app.js and changed README.md: the
// owner's notes on its changes go to it as the owner's message.
func diffNotesWorld(t *testing.T) desktopFixture {
	f := rollbackWorld(t)
	w := f.owner
	ctx := context.Background()
	st, err := w.app.client.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	start := func(project, title, prompt string) {
		t.Helper()
		r, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{MachineId: st.LocalMachineId, Session: &sessionv1.StartSessionRequest{
			ProjectId: project, Agent: "claude", Title: title, Prompt: prompt}})
		if err != nil || r.GetSession().GetCreatedBy() != "owner" {
			t.Fatalf("the owner's session: %v %v", r, err)
		}
		id := r.GetSession().GetSessionId()
		eventually(t, time.Minute, title+"'s first turn", func() bool {
			l, err := w.app.client.ListSessions(ctx, &localv1.ListSessionsRequest{MachineId: st.LocalMachineId})
			for _, s := range l.GetSessions() {
				if s.GetSessionId() == id {
					return err == nil && s.GetStatus() == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.GetProgress().GetTurnCount() == 1
				}
			}
			return false
		})
		ownerOpened(t, w, id)
		f.Sessions[title] = id
	}
	start("demo", "批注改动", `write src/app.js const a = 1;\nconst b = 2;\nconst c = 3;`+"\n"+`write README.md # demo\n\n更多说明`+"\nsay 写好了")
	// A folder that only holds others, no repository itself (工单 #314): one
	// session works in a repository elsewhere, one in none.
	if _, err := w.app.client.AddProject(ctx, &localv1.AddProjectRequest{MachineId: st.LocalMachineId, ProjectId: "box", Path: t.TempDir()}); err != nil {
		t.Fatalf("add the container folder: %v", err)
	}
	bridge := gitRepo(t, map[string]string{"plc.txt": "one\n"})
	start("box", "仓库在外面", "write "+filepath.Join(bridge, "plc.txt")+" two\nsay 改好了")
	start("box", "没有仓库", "write todo.txt 买牛奶\nsay 记下了")
	return f
}

// restartOnAsk is a folder: a file named restart put there has the owner
// daemon (with this Mac's machine) stop and start again, as an update or a
// restart of the service does; restarted appears there once it answers.
func restartOnAsk(t *testing.T, w *ownerMac) string {
	dir := t.TempDir()
	done := make(chan struct{})
	t.Cleanup(func() { close(done) })
	go func() {
		for {
			select {
			case <-done:
				return
			case <-time.After(200 * time.Millisecond):
			}
			if os.Remove(filepath.Join(dir, "restart")) != nil {
				continue
			}
			os.Remove(filepath.Join(dir, "restarted"))
			w.owner.stop()
			w.startOwner()
			w.app = newTestApp(t, w.sock) // once it answers
			os.WriteFile(filepath.Join(dir, "restarted"), nil, 0o644)
		}
	}()
	return dir
}

// otherMacSession joins a second Mac, work-mac, as a machine only, runs two
// sessions there (在另一台 Mac 上 and 也在另一台 Mac 上, added to f's
// sessions), and returns its daemon's process group.
func otherMacSession(t *testing.T, f desktopFixture) int {
	w := f.owner
	ctx := context.Background()
	home, err := w.app.client.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	work, _ := w.otherMac("work-mac", []string{"AIDE_GEMINI_BIN=" + filepath.Join(binaries(t), "fakeacp"), "FAKE_ACP_STATE=" + filepath.Join(t.TempDir(), "fakeacp")})
	daemon := w.logs[len(w.logs)-1] // the one otherMac started
	st := w.logInMachineOnly(work, home, "work-mac")
	if _, err := work.AddProject(ctx, &localv1.AddProjectRequest{MachineId: st.LocalMachineId, ProjectId: "billing", Path: gitRepo(t, map[string]string{"README.md": "# billing\n"})}); err != nil {
		t.Fatal(err)
	}
	for _, title := range []string{"在另一台 Mac 上", "也在另一台 Mac 上"} {
		var s sessionJSON
		eventually(t, time.Minute, "a session on work-mac", func() bool {
			s = firstSession(w.cli(2*time.Minute, "session", "start", "--project", "work-mac/billing", "-o", "json", "--agent", "gemini", "--title", title, "--prompt", "say 在那边", "--wait").stdout)
			return s.SessionID != ""
		})
		f.Sessions[title] = s.SessionID
		ownerOpened(t, w, s.SessionID)
	}
	return daemon.cmd.Process.Pid
}

// ownerOpened marks a finished session opened, as if the owner had looked
// at it before the specs start: it is done, not a new result
// (docs/session-states.md §7; attention.spec.ts has its own new ones).
func ownerOpened(t *testing.T, w *ownerMac, id string) {
	t.Helper()
	eventually(t, time.Minute, id+" opened by the owner", func() bool {
		_, err := w.app.client.MarkSessionSeen(context.Background(), &sessionv1.MarkSessionSeenRequest{SessionId: id, Opened: true})
		return err == nil
	})
}

// inPlaceSessions adds two projects worked on in place on this Mac, a
// plain folder (notes) and a git repository on branch feature/card (live),
// and runs a session in each (不在仓库里 and 就地), added to f's sessions.
func inPlaceSessions(t *testing.T, f desktopFixture) {
	w := f.owner
	ctx := context.Background()
	st, err := w.app.client.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	notes := t.TempDir()
	os.WriteFile(filepath.Join(notes, "notes.md"), []byte("notes\n"), 0o644)
	live := gitRepo(t, map[string]string{"README.md": "# live\n"})
	if out, err := exec.Command("git", "-C", live, "checkout", "-q", "-b", "feature/card").CombinedOutput(); err != nil {
		t.Fatalf("git checkout: %v %s", err, out)
	}
	for _, p := range []*localv1.AddProjectRequest{{MachineId: st.LocalMachineId, ProjectId: "notes", Path: notes},
		{MachineId: st.LocalMachineId, ProjectId: "live", Path: live, Workspace: identityv1.Workspace_WORKSPACE_IN_PLACE}} {
		if _, err := w.app.client.AddProject(ctx, p); err != nil {
			t.Fatalf("add in-place project: %v", err)
		}
	}
	for title, project := range map[string]string{"不在仓库里": "notes", "就地": "live"} {
		s := firstSession(w.cli(2*time.Minute, "session", "start", "--project", project, "-o", "json", "--agent", "gemini", "--title", title, "--prompt", "say 好", "--wait").stdout)
		if s.SessionID == "" {
			t.Fatalf("%s: no session", title)
		}
		f.Sessions[title] = s.SessionID
		ownerOpened(t, w, s.SessionID)
	}
}

// repoSession puts acme/widget on f's GitHub, with a main branch, and runs
// a session in it (来自 GitHub), added to f's sessions.
func repoSession(t *testing.T, f desktopFixture) {
	w := f.owner
	bare := filepath.Join(f.GitHub, "acme", "widget.git")
	gitOut(t, w.repo, "init", "-q", "--bare", "-b", "main", bare)
	gitOut(t, w.repo, "push", "-q", bare, "HEAD:refs/heads/main")
	// work-mac is online too: the session names this Mac.
	r := w.cli(2*time.Minute, "session", "start", "--repo", "acme/widget", "--machine", "owner-mac", "-o", "json", "--agent", "gemini", "--title", "来自 GitHub", "--prompt", "say 好", "--wait")
	s := firstSession(r.stdout)
	if s.SessionID == "" {
		t.Fatalf("来自 GitHub: no session\n%s", r.stdout+r.stderr)
	}
	f.Sessions["来自 GitHub"] = s.SessionID
	ownerOpened(t, w, s.SessionID)
}

// agentControlSessions (工单 #284): two sessions the owner started in the
// app, one Muse (a personal agent of the owner's that sees every session)
// stopped in its turn, the other it archived, both for the owner.
func agentControlSessions(t *testing.T, f desktopFixture) {
	w := f.owner
	ctx := context.Background()
	st, err := w.app.client.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	museEnv := []string{"AIDE_HOME=" + t.TempDir(), "AIDE_LINK=off"}
	w.loginAgent(museEnv, "Muse", &localv1.GrantSpec{Agents: []string{"gemini"}, TaskVisibility: identityv1.TaskVisibility_TASK_VISIBILITY_ALL})
	muse := func(args ...string) {
		t.Helper()
		if r := run(t, museEnv, time.Minute, filepath.Join(w.bin, "aide"), args...); r.code != 0 {
			t.Fatalf("Muse: aide %v: %+v", args, r)
		}
	}
	for _, c := range []struct{ title, prompt, verb string }{{"代停示例", "sleep 120s", "interrupt"}, {"代归档示例", "say 好了", "archive"}} {
		started, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{MachineId: st.LocalMachineId,
			Session: &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "gemini", Title: c.title, Prompt: c.prompt}})
		if err != nil {
			t.Fatal(err)
		}
		id := started.Session.SessionId
		want := "running"
		if c.verb == "archive" {
			want = "idle"
		}
		eventually(t, time.Minute, c.title+" "+want, func() bool {
			r := run(t, museEnv, 30*time.Second, filepath.Join(w.bin, "aide"), "session", "get", id, "-o", "json")
			return firstSession(r.stdout).Status == want
		})
		muse("session", c.verb, id)
		f.Sessions[c.title] = id
	}
}

// desktopSessions starts a session in every state the app shows and
// returns their ids by title. Its agent must take the model gemini-3-pro
// (FAKE_ACP_MODELS).
func desktopSessions(t *testing.T, w *ownerMac) map[string]string {
	ids := map[string]string{}
	start := func(title, prompt string, wait bool, more ...string) string {
		t.Helper()
		args := append([]string{"--agent", "gemini", "--title", title, "--prompt", prompt}, more...)
		if wait {
			args = append(args, "--wait")
		}
		s, r := w.startSession(2*time.Minute, args...)
		if s.SessionID == "" {
			t.Fatalf("%s: %+v", title, r)
		}
		ids[title] = s.SessionID
		return s.SessionID
	}
	// The one named a model (for its context card); the others follow the agent's own.
	done := start("写 hello", "say 先写文件\nwrite hello.txt hello\nshell echo ran > ran.txt\nsay 好了", true, "--model", "gemini-3-pro")
	if s, r := w.send(time.Minute, done, "write hello.txt hello again\nsay 改好了"); s.Status != "idle" {
		t.Fatalf("second turn: %+v", r)
	}
	ownerOpened(t, w, done)
	start("限流", "fail rate limited", true)
	start("崩溃", "say 开始\ncrash", true)
	start("选颜色", "ask 选哪个颜色|红,蓝", true)
	// A long command, the fake agent's own (REQ-20261124-01: no system sleep on any OS), shown as a running tool call.
	running := start("跑很久", "tool-sleep 1800s", false)
	archived := start("归档的", "say hi", true)
	if r := w.cli(30*time.Second, "session", "archive", archived); r.code != 0 {
		t.Fatalf("archive: %+v", r)
	}
	eventually(t, time.Minute, "the long session runs its command", func() bool {
		return w.get(running).Status == "running" && strings.Contains(w.cli(30*time.Second, "session", "events", running).stdout, "sleep 1800")
	})
	return ids
}

// newFreshOwner starts a relay and an owner daemon that is not set up, with
// a test signer watching it. Its coding agents are stand-ins, so the first
// run shows the same on every computer: Claude Code logged in, Codex
// installed but not logged in, and Gemini CLI played by the scripted ACP
// agent (the one that can run sessions). gated: its agents' checks wait
// for the test (freshOwner.Gate). bare: a computer with no coding agent
// at all (each one's check fails).
func newFreshOwner(t *testing.T, w *ownerMac, name string, gated, bare bool) freshOwner {
	t.Helper()
	tmp := t.TempDir()
	relayBin := filepath.Join(w.bin, "aide-relay")
	port := freePort(t)
	relayData := filepath.Join(tmp, "relay")
	relay := start(t, name+" relay", nil, relayBin, "serve", "--data-dir", relayData, "--listen", fmt.Sprintf("127.0.0.1:%d", port))
	w.logs = append(w.logs, relay)
	eventually(t, 20*time.Second, "relay up", func() bool { return strings.Contains(relay.output(), "relay listening") })
	claim := strings.TrimSpace(run(t, nil, 10*time.Second, relayBin, "setup-code", "--data-dir", relayData).stdout)

	stub := func(file, script string) string {
		p := filepath.Join(tmp, file)
		os.WriteFile(p, []byte("#!/bin/sh\n"+script), 0o755)
		return p
	}
	gate, wait := "", func(string) string { return "" }
	if gated {
		gate = filepath.Join(tmp, "gate")
		os.Mkdir(gate, 0o755)
		wait = func(agent string) string {
			return fmt.Sprintf(`[ "$1" = --version ] && while [ ! -e %q ]; do sleep 0.1; done`+"\n", filepath.Join(gate, agent))
		}
	}
	claude := stub("claude", wait("claude")+`case "$1" in --version) echo "2.1.4 (Claude Code)";; auth) echo '{"loggedIn":true}';; esac`+"\n")
	codex := stub("codex", wait("codex")+fmt.Sprintf(`case "$1" in --version) echo "codex-cli 0.48.0";; login) echo "Not logged in"; exit 1;; app-server) exec %q;; esac`, filepath.Join(w.bin, "fakecodex"))+"\n")
	gemini := stub("gemini", wait("gemini")+fmt.Sprintf("exec %q \"$@\"\n", filepath.Join(w.bin, "fakeacp")))
	antigravity := stub("antigravity", wait("antigravity")+fmt.Sprintf("exec %q \"$@\"\n", filepath.Join(w.bin, "fakeacp")))
	sockDir, _ := os.MkdirTemp(shortTemp, "hm")
	t.Cleanup(func() { os.RemoveAll(sockDir) })
	sock := filepath.Join(sockDir, "o.sock")
	env := []string{"AIDE_CLAUDE_BIN=" + claude, "AIDE_CODEX_BIN=" + codex,
		"AIDE_GEMINI_BIN=" + gemini, "FAKE_ACP_STATE=" + filepath.Join(tmp, "fakeacp"),
		"AIDE_ANTIGRAVITY_BIN=" + antigravity, "GEMINI_HOME=" + filepath.Join(tmp, "gemini")}
	if bare {
		missing := filepath.Join(tmp, "not-installed") // no such file
		env = []string{"AIDE_CLAUDE_BIN=" + missing, "AIDE_CODEX_BIN=" + missing}
		for _, a := range acp.Agents {
			env = append(env, "AIDE_"+strings.ToUpper(a.Name)+"_BIN="+missing)
		}
	}
	owner := start(t, name+" owner", env, filepath.Join(w.bin, "aided"),
		"run", "--owner", "--data-dir", filepath.Join(tmp, "owner"), "--socket", sock)
	w.logs = append(w.logs, owner)
	newTestApp(t, sock)
	return freshOwner{Socket: sock, RelayURL: fmt.Sprintf("http://127.0.0.1:%d", port), ClaimCode: claim, Gate: gate}
}

// onlySpec is the playwright filter for the spec file named file alone:
// playwright takes a filter as a regular expression over the path, so
// "session.spec.ts" alone would run newsession.spec.ts too (in session's
// fixture, not its own). No | or ^: on Windows pnpm is a .cmd, and cmd.exe
// reads them in its arguments.
func onlySpec(file string) string {
	return `[\\/]` + regexp.QuoteMeta(file) + `$`
}

// codexUpdateWorld is Codex 0.170.0 on this Mac with 0.171.0 out on its
// release channel (npm, a server of the test's), whose own updater takes it
// to 0.171.0, as TestAgentCLIUpdate has it: the update reminder's world
// (updates286.spec.ts).
func codexUpdateWorld(t *testing.T) []string {
	npm := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.EscapedPath() != "/@openai%2Fcodex/latest" {
			http.Error(w, "no", http.StatusServiceUnavailable)
			return
		}
		w.Write([]byte(`{"name":"@openai/codex","version":"0.171.0"}`))
	}))
	t.Cleanup(npm.Close)
	dir := t.TempDir()
	os.WriteFile(filepath.Join(dir, "version"), []byte("0.170.0\n"), 0o600)
	codex := filepath.Join(dir, "codex")
	os.WriteFile(codex, []byte(`#!/bin/sh
d=$(dirname "$0")
case "$1" in
--version) echo "codex-cli $(cat "$d/version")";;
login) echo "Logged in using ChatGPT";;
update) echo 0.171.0 > "$d/version"; echo "Updated to 0.171.0";;
*) exec `+filepath.Join(binaries(t), "fakecodex")+` "$@";;
esac
`), 0o755)
	return []string{"AIDE_CODEX_BIN=" + codex, "AIDE_NPM_REGISTRY=" + npm.URL}
}
