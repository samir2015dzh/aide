package acp

import (
	"path"
	"path/filepath"
	"runtime"

	"github.com/samir2015dzh/aide/internal/provider"
)

// Agents are the ACP agents Aide knows how to start. Commands follow
// each vendor's documented ACP entry point; flags that pre-approve tools
// are not needed because the gate answers permission requests.
var Agents = []Agent{
	{Name: "gemini", Command: "gemini", Args: []string{"--acp"}},
	antigravityAgent(runtime.GOOS),
	{Name: "cursor", Command: "cursor-agent", Args: []string{"acp"},
		Paths:       []string{".local/bin/cursor-agent", ".local/share/cursor-agent/cursor-agent", "AppData/Local/cursor-agent/cursor-agent.exe"},
		DesktopApps: []string{"Cursor.app"}, Auth: []string{"cursor_login"}},
	{Name: "copilot", Command: "copilot", Args: []string{"--acp"}},
	{Name: "opencode", Command: "opencode", Args: []string{"acp"},
		Paths:       []string{".opencode/bin/opencode", ".local/bin/opencode"},
		DesktopApps: []string{"OpenCode.app"},
		Env:         []string{"OPENCODE_DISABLE_AUTOUPDATE=1"}},
	{Name: "qwen", Command: "qwen", Args: []string{"--acp"}},
	{Name: "goose", Command: "goose", Args: []string{"acp"}},
	{Name: "auggie", Command: "auggie", Args: []string{"--acp"}},
	{Name: "kimi", Command: "kimi", Args: []string{"acp"},
		Paths: []string{".kimi-code/bin/kimi", ".kimi/bin/kimi", ".local/bin/kimi"},
		Names: []string{"Kimi Code", "Kimi"}},
	{Name: "kiro", Command: "kiro-cli", Args: []string{"acp"},
		Paths:       []string{".local/bin/kiro-cli", "AppData/Local/Kiro-Cli/kiro-cli.exe"},
		DesktopApps: []string{"Kiro.app"}, Names: []string{"Kiro"}},
	{Name: "qoder", Command: "qodercli", Args: []string{"--acp"},
		Paths:       []string{".qoder/bin/qodercli", ".qoder/entry/qoder", ".local/bin/qodercli"},
		DesktopApps: []string{"Qoder.app"}, Names: []string{"Qoder"}},
	{Name: "qodercn", Command: "qoderclicn", Args: []string{"--acp"},
		Paths: []string{".qoder-cn/bin/qoderclicn", ".qoder-cn/entry/qodercn", ".local/bin/qoderclicn"},
		Names: []string{"Qoder CN"}},
	{Name: "mcode", Command: "mcode", Args: []string{"acp"},
		Paths: []string{".local/bin/mcode"},
		Names: []string{"MiniMax Code"}},
	// The DSH desktop apps keep their own dsh, with no `dsh` command; the
	// Windows one's script is inside its app.asar (tested on 0.2.1-rc.5),
	// and it is found wherever Windows says it is installed. Its ACP
	// bridge names a fixed version, not DSH's (工单 #225).
	{Name: "deepseek", Command: "dsh", Args: []string{"--profile", "acp"}, DSHPresets: true, VersionNotInHandshake: true, Apps: []App{
		{Bundle: "DSH Desktop.app", Exec: "Contents/MacOS/DSH Desktop", Script: "Contents/Resources/app.asar.unpacked/lib/desktop-cli.js"},
		{Bundle: "DeepSeek Harness", Exec: "DeepSeek Harness.exe", Script: "resources/app.asar/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js",
			Windows: provider.WindowsApp{Names: []string{"DeepSeek Harness", "DSH Desktop"}, Exes: []string{"DeepSeek Harness.exe", "DSH Desktop.exe"},
				GUIDs: []string{"1bf39983-50d0-5fe0-9ef4-cece76f67c5e"}}}, // com.deepseek.dsh
	}},
	{Name: "codebuddy", Command: "codebuddy", Args: []string{"--acp"}, Names: []string{"CodeBuddy", "WorkBuddy"}},
	{Name: "grok", Command: "grok", Args: []string{"--no-auto-update", "agent", "stdio"}, Auth: []string{"cached_token", "xai.api_key"}},
}

// Google's ACP distribution is separate from both the desktop app and agy.
// Keep localharness_external beside the server when installing the archive.
func antigravityAgent(goos string) Agent {
	command := "agy_acp_server.par"
	var args []string
	paths := []string{".local/share/antigravity-acp/" + command}
	if goos == "windows" {
		command = "agy_acp_server.exe"
		paths = []string{
			".local/share/antigravity-acp/" + command,
			"AppData/Local/antigravity-acp/" + command,
		}
	} else if goos == "linux" {
		args = []string{"--uid="} // the entry point in Google's ACP registry
	}
	return Agent{Name: "antigravity", Command: command, Args: args,
		Paths:       paths,
		Layouts:     antigravityCLI(goos, path.Dir(paths[len(paths)-1])),
		DesktopApps: []string{"Antigravity.app"}}
}

// antigravityCLI is the form the registry's antigravity-acp takes as an
// Antigravity CLI release (registry #834, 2026-12-03): ./antigravity — on
// Windows the download itself, named for its platform — run as `acp
// --process-per-session`, the only arguments the registry allows for it.
// Aide installs it in dir, where the older server goes (AntigravityDir).
func antigravityCLI(goos, dir string) []Layout {
	args := []string{"acp", "--process-per-session"}
	if goos == "windows" {
		return []Layout{{Path: dir + "/cli_windows_x64.exe", Args: args}, {Path: dir + "/cli_windows_arm64.exe", Args: args}}
	}
	return []Layout{{Path: dir + "/antigravity", Args: args}}
}

// AntigravityDir is where Aide installs Google's Antigravity ACP server
// (with what its archive keeps beside it) for the built-in agent to find it
// (工单 #133): the last of the places it looks, under home.
func AntigravityDir(home, goos string) string {
	paths := antigravityAgent(goos).Paths
	return filepath.Join(home, filepath.FromSlash(path.Dir(paths[len(paths)-1])))
}

// Providers returns a provider for every known ACP agent.
func Providers(pathEnv string) []*Provider {
	ps := make([]*Provider, len(Agents))
	for i, a := range Agents {
		ps[i] = &Provider{Agent: a, PathEnv: pathEnv}
	}
	return ps
}
