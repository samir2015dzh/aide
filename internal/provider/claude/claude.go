// Package claude drives Claude Code in headless stream-json mode.
package claude

import (
	"cmp"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

type Provider struct {
	// PathEnv is the PATH used to find binaries ("": the login shell's).
	PathEnv string
	// Binary overrides discovery (tests use a fake CLI).
	Binary string
	// Log is where what happens beside the session goes (nil: slog's
	// default).
	Log *slog.Logger
	// Home is the account's folder its checks, sign-in, models and usage
	// run with (工单 #191).
	provider.Home
}

func (p *Provider) Name() string { return "claude" }

// HomeVar: Claude Code keeps its sign-in and settings where
// CLAUDE_CONFIG_DIR says (工单 #191).
func (p *Provider) HomeVar() string { return HomeVar }

// HomeVar is the variable naming Claude Code's folder.
const HomeVar = "CLAUDE_CONFIG_DIR"

func (p *Provider) binary() string {
	if p.Binary != "" {
		return p.Binary
	}
	home, _ := os.UserHomeDir()
	return provider.LookPath("claude", withoutAppAliases(provider.SearchPath(p.PathEnv)),
		filepath.Join(home, ".local/bin/claude"), filepath.Join(home, ".claude/local/claude"),
		"/opt/homebrew/bin/claude", "/usr/local/bin/claude", desktopCLI(home),
		windowsDesktopCLI(os.Getenv("APPDATA"), os.Getenv("LOCALAPPDATA")),
		runningCLI(provider.RunningExecutables("claude.exe")))
}

// withoutAppAliases is path without Windows' app execution aliases
// (%LOCALAPPDATA%\Microsoft\WindowsApps): the Claude desktop app puts a
// Claude.exe there that starts the app, not Claude Code.
func withoutAppAliases(path string) string {
	var keep []string
	for _, d := range filepath.SplitList(path) {
		if !strings.EqualFold(filepath.Base(d), "WindowsApps") || !strings.EqualFold(filepath.Base(filepath.Dir(d)), "Microsoft") {
			keep = append(keep, d)
		}
	}
	return strings.Join(keep, string(filepath.ListSeparator))
}

// runningCLI is the first of the claude.exe programs running now that is
// Claude Code, not the Claude desktop app (an Electron app: resources\app.asar
// beside it): the one the app's Code page runs, wherever the app keeps it.
func runningCLI(running []string) string {
	for _, p := range running {
		if isDesktopApp(p) {
			continue
		}
		if q := provider.LookPath("", "", p); q != "" {
			return q
		}
	}
	return ""
}

// desktopCLI is the newest Claude Code the Claude desktop app keeps for
// itself (macOS), so its users need no separate install:
// Claude/claude-code/<version>/<build>/claude.app/Contents/MacOS/claude.
func desktopCLI(home string) string {
	dirs, _ := filepath.Glob(filepath.Join(home, "Library/Application Support/Claude/claude-code/*"))
	slices.SortFunc(dirs, func(a, b string) int {
		return slices.Compare(versionKey(filepath.Base(b)), versionKey(filepath.Base(a)))
	})
	for _, d := range dirs {
		bins, _ := filepath.Glob(filepath.Join(d, "*/claude.app/Contents/MacOS/claude"))
		if p := provider.LookPath("claude", "", bins...); p != "" {
			return p
		}
	}
	return ""
}

// windowsDesktopCLI is the newest Claude Code the Claude desktop app keeps
// for itself on Windows: claude-code\<version>\claude.exe, some versions
// with a <build> folder between, in a claude-code folder at most two
// folders down one of windowsRoots (seen: Claude\claude-code, Claude-3p\
// claude-code, Claude-Data\claude_<package id>\claude-code). Found by that
// rule, not by a list of the app's folders: the app has kept it somewhere
// new more than once. "" when none has one (or not Windows: the variables
// are unset there).
func windowsDesktopCLI(appData, localAppData string) string {
	var dirs []string
	for _, root := range windowsRoots(appData, localAppData) {
		for _, code := range codeDirs(root) {
			d, _ := filepath.Glob(filepath.Join(code, "*"))
			dirs = append(dirs, d...)
		}
	}
	slices.SortStableFunc(dirs, func(a, b string) int {
		return slices.Compare(versionKey(filepath.Base(b)), versionKey(filepath.Base(a)))
	})
	for _, d := range dirs {
		bins, _ := filepath.Glob(filepath.Join(d, "*", "claude.exe"))
		if p := provider.LookPath("claude", "", append([]string{filepath.Join(d, "claude.exe")}, bins...)...); p != "" {
			return p
		}
	}
	return ""
}

// windowsRoots are the folders the Claude desktop app may keep its data in
// on Windows: those whose name begins with Claude (any case) in %APPDATA%,
// in %LOCALAPPDATA%, and, for the MSIX package whose folders are
// redirected, in %LOCALAPPDATA%\Packages\Claude_*\LocalCache\{Roaming,Local}.
func windowsRoots(appData, localAppData string) []string {
	var parents []string
	if appData != "" {
		parents = append(parents, appData)
	}
	if localAppData != "" {
		parents = append(parents, localAppData)
		pkgs := filepath.Join(localAppData, "Packages")
		for _, pkg := range append(namedLike(pkgs, "claude_"), namedLike(pkgs, "anthropicpbc.claude_")...) {
			parents = append(parents, filepath.Join(pkg, "LocalCache", "Roaming"), filepath.Join(pkg, "LocalCache", "Local"))
		}
	}
	var roots []string
	for _, p := range parents {
		roots = append(roots, namedLike(p, "claude")...)
	}
	return roots
}

// namedLike are the folders in dir whose name begins with prefix, without
// case.
func namedLike(dir, prefix string) []string {
	entries, _ := os.ReadDir(dir)
	var out []string
	for _, e := range entries {
		if e.IsDir() && strings.HasPrefix(strings.ToLower(e.Name()), prefix) {
			out = append(out, filepath.Join(dir, e.Name()))
		}
	}
	return out
}

// codeDirs are the folders named claude-code (any case; not claude-code-vm
// and the like) in root or at most two folders below it.
func codeDirs(root string) []string { return foldersNamed(root, "claude-code") }

// foldersNamed are the folders named name (any case) in root or at most two
// folders below it.
func foldersNamed(root, name string) []string {
	var out []string
	level := []string{root}
	for depth := 0; depth <= 2 && len(level) > 0; depth++ {
		var next []string
		for _, d := range level {
			entries, _ := os.ReadDir(d)
			for _, e := range entries {
				if !e.IsDir() {
					continue
				}
				p := filepath.Join(d, e.Name())
				if strings.EqualFold(e.Name(), name) {
					out = append(out, p)
				} else {
					next = append(next, p)
				}
			}
		}
		level = next
	}
	return out
}

// windowsApp: the Claude desktop app is installed on Windows though it has
// not fetched Claude Code yet, as its program says, not its data (which its
// uninstall leaves behind): the installer's claude.exe in
// %LOCALAPPDATA%\AnthropicClaude, its MSIX package's folder in
// %LOCALAPPDATA%\Packages or its package registered (packages:
// provider.WindowsStorePackages), or the app running (running: the
// claude.exe programs running now).
func windowsApp(appData, localAppData string, running, packages []string) bool {
	if slices.ContainsFunc(running, isDesktopApp) || provider.StorePackageNamed(packages, "Claude", "AnthropicPBC.Claude") {
		return true
	}
	if localAppData == "" {
		return false
	}
	if st, err := os.Stat(filepath.Join(localAppData, "AnthropicClaude", "claude.exe")); err == nil && st.Mode().IsRegular() {
		return true
	}
	pkgs := filepath.Join(localAppData, "Packages")
	return len(namedLike(pkgs, "claude_"))+len(namedLike(pkgs, "anthropicpbc.claude_")) > 0
}

// isDesktopApp: the program at p is the Claude desktop app itself, not
// Claude Code: an Electron app (resources\app.asar beside it), its
// installer's folder (AnthropicClaude: the claude.exe there starts the
// app-<version> one), or run from WindowsApps (its MSIX package, or the
// alias of it).
func isDesktopApp(p string) bool {
	if lower := strings.ToLower(filepath.ToSlash(p)); strings.Contains(lower, "/windowsapps/") || strings.Contains(lower, "/anthropicclaude/") {
		return true
	}
	_, err := os.Stat(filepath.Join(filepath.Dir(p), "resources", "app.asar"))
	return err == nil
}

// WindowsApp is how the Claude desktop app is named on Windows when it is
// there without the Claude Code it fetches the first time its Code page is
// opened.
const WindowsApp = "Claude"

func versionKey(v string) []int {
	var k []int
	for _, s := range strings.Split(v, ".") {
		n, _ := strconv.Atoi(s)
		k = append(k, n)
	}
	return k
}

var versionRE = regexp.MustCompile(`\d+\.\d+\.\d+`)

func (p *Provider) Discover(ctx context.Context) provider.Info {
	info := provider.Info{Name: "claude"}
	// The desktop app on its own: its sign-in is not the command line's,
	// so both are told apart wherever they are shown.
	home, _ := os.UserHomeDir()
	info.DesktopInstalled, info.DesktopSignedIn = desktopState(desktopUserData(home, os.Getenv("APPDATA"), os.Getenv("LOCALAPPDATA")))
	bin := p.binary()
	if !provider.Exists(bin) {
		info.Problem, info.Detail = provider.ProblemNotFound, "claude not found"
		if app := provider.AppWithoutCLI("Claude.app"); app != "" && p.Binary == "" {
			info.Problem, info.Detail = provider.ProblemAppWithoutCLI, app
		} else if p.Binary == "" && windowsApp(os.Getenv("APPDATA"), os.Getenv("LOCALAPPDATA"), provider.RunningExecutables("claude.exe"), provider.WindowsStorePackages()) {
			info.Problem, info.Detail = provider.ProblemAppWithoutCLI, WindowsApp
		}
		return info
	}
	info.Binary = bin
	ctx, cancel := context.WithTimeout(ctx, 20*time.Second)
	defer cancel()
	env := p.WithHome(provider.ProbeEnv(p.PathEnv), HomeVar)
	// Its --version is a reading of its version, no verdict on whether it
	// runs (工单 #176): one that fails as a program does (an exit, what it
	// printed) leaves its version unknown, and what its sessions do says
	// the rest. What tells why it can't run is kept: a runtime missing, no
	// processes left, a launcher with no agent, no answer.
	out, problem, detail := provider.Probe(ctx, env, bin, "--version")
	switch problem {
	case provider.ProblemNone:
		info.Version = versionRE.FindString(string(out))
	case provider.ProblemFailed:
	default:
		info.Problem, info.Detail = problem, detail
		return info
	}
	info.Available = true
	var told bool // the CLI said whether it is signed in
	info.LoggedIn, told, info.SignedInAs = authStatus(ctx, env, bin)
	// An API key in its environment is what its sessions run with (they
	// inherit aided's environment), whatever its own sign-in.
	if !info.LoggedIn && os.Getenv("ANTHROPIC_API_KEY") != "" {
		info.LoggedIn, told = true, true
	}
	// It did not say: unconfirmed (工单 #108). Never the desktop app's
	// sign-in, which does not reach it: its sessions would fail "Not
	// logged in" while Aide said it was signed in.
	info.LoginUnconfirmed = !told
	// Its models as it lists them here (工单 #99); one too old to, the
	// aliases it takes, their specific models unknown. Listing them starts
	// Claude Code: only on purpose (工单 #112), else an earlier list stands.
	// Asked on purpose, a signed-in one is asked its plan usage on the same
	// process too (工单 #143): the machine takes it into 工单 #86's reading.
	if provider.IsOnPurpose(ctx) {
		info.Models, info.Own.Model, info.PlanUsage = listModels(ctx, env, bin, provider.AsksUsage(ctx) && info.LoggedIn)
	} else {
		info.ModelsSkipped = true
	}
	if len(info.Models) == 0 {
		info.Models = Models
	}
	// Its permission modes: its own, auto among them (工单 #200, modes.go),
	// then the presets Aide's gate enforces (工单 #180 C); no mode chosen is
	// full access, what it always was here.
	info.Modes, info.Own.Mode = Modes(), DefaultMode
	return info
}

// authStatus is what `claude auth status` says of its sign-in in env:
// signed in, whether it said, and the account's email when it says one
// (工单 #238: a claude.ai sign-in's; none with an API key).
func authStatus(ctx context.Context, env []string, bin string) (in, told bool, email string) {
	if out, problem, _ := provider.Probe(ctx, env, bin, "auth", "status"); problem == provider.ProblemNone {
		var st struct {
			LoggedIn *bool  `json:"loggedIn"`
			Email    string `json:"email"`
		}
		if json.Unmarshal(out, &st) == nil && st.LoggedIn != nil {
			if *st.LoggedIn {
				email = st.Email
			}
			return *st.LoggedIn, true, email
		}
	}
	return false, false, ""
}

// SignedIn is whether Claude Code is signed in to the account whose folder
// is home (工单 #191), as `claude auth status` says it; false when it does
// not say.
func (p *Provider) SignedIn(ctx context.Context, home string) bool {
	bin := p.binary()
	if !provider.Exists(bin) {
		return false
	}
	ctx, cancel := context.WithTimeout(ctx, 20*time.Second)
	defer cancel()
	in, _, _ := authStatus(ctx, append(provider.ProbeEnv(p.PathEnv), HomeVar+"="+home), bin)
	return in
}

// ReadAccount says whether Claude Code is signed in to the account whose
// folder is home ("" its normal one) and its email, as `claude auth
// status` says them (工单 #294). Its plan usage is the machine's to read
// (docs/claude-usage.md): never asked here.
func (p *Provider) ReadAccount(ctx context.Context, home, _ string, _ bool) provider.AccountReading {
	bin := p.binary()
	if !provider.Exists(bin) {
		return provider.AccountReading{}
	}
	ctx, cancel := context.WithTimeout(ctx, 20*time.Second)
	defer cancel()
	env := provider.ProbeEnv(p.PathEnv)
	if home != "" {
		env = append(env, HomeVar+"="+home)
	}
	var r provider.AccountReading
	r.In, r.Told, r.As = authStatus(ctx, env, bin)
	return r
}

// DefaultMode is a Claude Code session's mode when none is chosen: full
// access, as its sessions always ran here (工单 #180 C keeps them so).
const DefaultMode = provider.PresetFullAccess

// ValidMode: one of its own modes or the presets (Modes), or none
// (DefaultMode).
func ValidMode(mode string) bool {
	return mode == "" || slices.ContainsFunc(Modes(), func(m provider.Mode) bool { return m.ID == mode })
}

// Models are the aliases Claude Code takes for its latest models, for one
// that does not list its models.
var Models = []provider.Model{
	{ID: "fable", Name: "Fable", Efforts: efforts},
	{ID: "opus", Name: "Opus", Efforts: efforts},
	{ID: "sonnet", Name: "Sonnet", Efforts: efforts},
	{ID: "haiku", Name: "Haiku", Efforts: efforts},
}

var efforts = []string{"low", "medium", "high", "xhigh", "max"}

// Args returns the CLI arguments (exported for tests).
func Args(spec provider.StartSpec) []string {
	// --replay-user-messages echoes each message when the agent takes it
	// (isReplay), which tells whether steered input is still waiting.
	// --permission-prompt-tool stdio makes Aide the permission host:
	// without one Claude offers no AskUserQuestion in -p mode. Anything
	// else that would prompt is denied, as with --permission-prompts none.
	// --include-partial-messages streams the reply as it is written
	// (stream_event lines), for drafts.
	// crossSessionInbound refuse shuts Claude Code's own inbox: a message
	// posted there by another session, or by anything holding the session's
	// token, would start a turn Aide never asked for. --settings outranks
	// the user's and the project's settings.
	args := []string{"-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--replay-user-messages",
		"--include-partial-messages", "--permission-prompt-tool", "stdio"}
	args = append(args, permissionArgs(spec.Mode)...)
	args = append(args, "--settings", `{"crossSessionInbound":"refuse"}`)
	for _, d := range spec.ReadDirs {
		args = append(args, "--add-dir", d)
	}
	if spec.ResumeRef != "" {
		args = append(args, "--resume", spec.ResumeRef)
	} else if spec.NewRef != "" {
		args = append(args, "--session-id", spec.NewRef)
	}
	if spec.Model != "" {
		args = append(args, "--model", spec.Model)
	}
	if spec.Effort != "" {
		args = append(args, "--effort", spec.Effort)
	}
	// A one-off turn (工单 #222): kept nowhere, with none of the owner's MCP
	// servers (as magpie warms an account's window).
	if spec.Ephemeral {
		args = append(args, "--no-session-persistence", "--strict-mcp-config")
	}
	if spec.Instructions != "" {
		args = append(args, "--append-system-prompt", spec.Instructions)
	}
	if len(spec.MCPServers) > 0 {
		servers := map[string]any{}
		for _, m := range spec.MCPServers {
			servers[m.Name] = map[string]any{"type": "stdio", "command": m.Command, "args": m.Args, "env": m.Env}
		}
		b, _ := json.Marshal(map[string]any{"mcpServers": servers})
		args = append(args, "--mcp-config", string(b))
	}
	return args
}

func argsWithMCPConfig(spec provider.StartSpec, mcpConfigPath string) []string {
	noMCP := spec
	noMCP.MCPServers = nil
	args := Args(noMCP)
	if mcpConfigPath != "" {
		args = append(args, "--mcp-config", mcpConfigPath)
	}
	return args
}

func writeMCPConfigFile(spec provider.StartSpec) (string, error) {
	if len(spec.MCPServers) == 0 {
		return "", nil
	}
	servers := map[string]any{}
	for _, m := range spec.MCPServers {
		servers[m.Name] = map[string]any{"type": "stdio", "command": m.Command, "args": m.Args, "env": m.Env}
	}
	b, err := json.Marshal(map[string]any{"mcpServers": servers})
	if err != nil {
		return "", err
	}
	dir := spec.TempDir
	if dir != "" {
		_ = os.MkdirAll(dir, 0o700)
	}
	f, err := os.CreateTemp(dir, "aide-mcp-*.json")
	if err != nil {
		return "", err
	}
	path := f.Name()
	_ = os.Chmod(path, 0o600)
	if _, err := f.Write(b); err != nil {
		f.Close()
		os.Remove(path)
		return "", err
	}
	if err := f.Close(); err != nil {
		os.Remove(path)
		return "", err
	}
	return path, nil
}

func (p *Provider) Start(ctx context.Context, spec provider.StartSpec) (provider.Session, error) {
	bin := p.binary()
	if bin == "" {
		return nil, errors.New("claude not found")
	}
	// A preset is enforced by Aide's gate, for each call with the mode it
	// has then (SetMode, 工单 #170 / #180 C); one of its own modes by Claude
	// Code, within the ceiling the gate holds it to (工单 #200).
	if !ValidMode(spec.Mode) {
		return nil, provider.Fail(sessionv1.FailureKind_FAILURE_KIND_INVALID_REQUEST,
			fmt.Sprintf("claude: mode %q: not offered (available: %s)", spec.Mode, modeList()))
	}
	mcpPath, err := writeMCPConfigFile(spec)
	if err != nil {
		return nil, err
	}
	mode := &atomic.Value{}
	mode.Store(cmp.Or(spec.Mode, DefaultMode))
	gate := modeGate(mode, spec)
	proc, err := provider.StartProc(ctx, bin, argsWithMCPConfig(spec, mcpPath), spec.WorkDir, spec.Env)
	if err != nil {
		if mcpPath != "" {
			os.Remove(mcpPath)
		}
		return nil, err
	}
	s := &session{proc: proc, events: make(chan provider.Event, 256), closing: make(chan struct{}), qwake: make(chan struct{}, 1), gate: gate, mode: mode, cliMode: cliMode(mode.Load().(string)), ctx: ctx, log: cmp.Or(p.Log, slog.Default()), mcpConfigPath: mcpPath}
	if spec.NewRef != "" {
		s.desktop = &desktopEntry{id: spec.NewRef, workDir: spec.WorkDir, title: desktopTitle(spec.Project, spec.Requester, spec.Title)}
	}
	// Read before writing: Claude may fill stdout before it reads stdin.
	go s.read()
	go s.forward()
	// The writes below block while Claude does not read stdin (a prompt
	// larger than the pipe); ctx ends them by ending the process (工单 #239
	// P-01).
	stop := context.AfterFunc(ctx, func() { s.Close() })
	init := map[string]any{"type": "control_request", "request_id": titleInit,
		"request": map[string]any{"subtype": "initialize",
			"hooks": map[string]any{"PreToolUse": []any{map[string]any{"matcher": nil, "hookCallbackIds": []string{"gate"}}}}}}
	err = s.write(init)
	// A title Aide holds that is not its default is Claude Code's too
	// (titles.go): given before the first prompt, it makes up none.
	if err == nil && !spec.AutoTitle && spec.Title != "" && !spec.Ephemeral {
		err = s.SetTitle(ctx, spec.Title)
	}
	if err == nil && !spec.Standby {
		err = s.Send(ctx, provider.Input{Text: spec.Prompt, Images: spec.Images})
	}
	// A new session titled by default: the title Claude Code makes up.
	if err == nil && spec.AutoTitle && spec.ResumeRef == "" && !spec.Standby {
		err = s.askTitle(spec.Prompt)
	}
	if !stop() { // ctx ended: the process is being stopped
		s.Close()
		return nil, ctx.Err()
	}
	if err != nil {
		if isStdinClosed(err) {
			// The process exited before reading stdin (e.g. auth failure); let
			// s.read() drain stdout so structured errors like FAILURE_KIND_AUTH
			// or stderr diagnostics are not swallowed as a raw broken pipe (#126).
			return s, nil
		}
		s.Close()
		return nil, err
	}
	return s, nil
}

// isStdinClosed reports whether a stdin write failed because the child process
// already exited and closed its stdin pipe: the OS's closed-pipe error
// (EPIPE on Unix, ERROR_NO_DATA / ERROR_BROKEN_PIPE on Windows, matched by
// number because Windows words them in the system's language; see
// isPipeClosedErrno), or os.ErrClosed once exec.Cmd.Wait closed the pipe.
func isStdinClosed(err error) bool {
	if isPipeClosedErrno(err) || errors.Is(err, io.ErrClosedPipe) || errors.Is(err, os.ErrClosed) {
		return true
	}
	// Last resort for an error that reached here as text only; English
	// systems' wording.
	msg := strings.ToLower(err.Error())
	return strings.Contains(msg, "broken pipe") ||
		strings.Contains(msg, "pipe is being closed") ||
		strings.Contains(msg, "pipe has been ended")
}

type permRequest struct {
	toolName string
	input    json.RawMessage
}

type session struct {
	proc          *provider.Proc
	events        chan provider.Event
	gate          provider.Gate
	mode          *atomic.Value // string: its mode now, a preset its gate enforces or one of Claude Code's own
	ctx           context.Context
	log           *slog.Logger
	mcpConfigPath string
	// desktop is how the Claude desktop app is to list a new session, once
	// Claude Code started it (desktop.go); nil after.
	desktop *desktopEntry
	// quotaReset is when the window a rate_limit_event of this turn said
	// rejected the request resets (zero: none did), for the turn's quota
	// failure (工单 #292).
	quotaReset time.Time

	reqSeq        int
	cliMode       string // last CLI permission mode requested on the wire
	pendingModeID string // request_id of in-flight set_permission_mode control_request
	pendingModeTo string // mode to activate once pendingModeID succeeds
	mu            sync.Mutex
	// The current turn: whether one is running, how many messages were
	// written and echoed back, and the last result held back while the
	// agent still had messages to take (with the usage of all held ones).
	inTurn      bool
	interrupted bool
	sent, seen  int
	held        *provider.Event
	// ctxTokens is the prompt of the main conversation's last model request
	// since the last result: how full the context is (a result's usage
	// adds up all of the turn's requests).
	ctxTokens uint64
	// asks are AskUserQuestion permission requests waiting for an answer,
	// by request id; askCalls are their tool calls (no tool events: the
	// question is the event).
	asks     map[string]askRequest
	askCalls map[string]bool
	// perms are what Claude Code, in one of its own modes, asks permission
	// for, by request id (工单 #200); ref is its session id.
	perms map[string]permRequest
	ref   string

	// titleReady: Claude Code answered initialize, after which a
	// session_title_changed is a rename; myTitles: renames Aide asked for
	// whose echo is still to come (titles.go).
	titleReady bool
	myTitles   []string

	// The work the main conversation left running in the background, as
	// Claude Code last listed it (bgListed: it lists it), what of it ended
	// between turns since a turn last ran, and Aide's own wake for that
	// should Claude Code begin no turn (background.go, 工单 #276).
	bg           []bgTask
	bgListed     bool
	ended        []string
	wakeTimer    *time.Timer
	wakeGraceDur time.Duration

	// closing is closed by Close: events are not read any more. The events
	// read and not handed to the reader of events yet (forward), and
	// whether read ended.
	closing   chan struct{}
	closeOnce sync.Once
	qmu       sync.Mutex
	queue     []provider.Event
	qended    bool
	qwake     chan struct{}
}

// SetMode changes its mode from its next tool call on (工单 #180 C): a
// preset Aide's gate enforces, or one of Claude Code's own, which Claude
// Code is told to take while it runs (工单 #200, setMode).
func (s *session) SetMode(_ context.Context, mode string) error {
	if mode == "" || !ValidMode(mode) {
		return fmt.Errorf("mode %q: not offered (available: %s)", mode, modeList())
	}
	return s.setMode(mode)
}

type askRequest struct {
	input     map[string]any
	questions []askQuestion
}

// askQuestion is one question of AskUserQuestion's input.
type askQuestion struct {
	Question string `json:"question"`
	Header   string `json:"header"`
	Options  []struct {
		Label       string `json:"label"`
		Description string `json:"description"`
	} `json:"options"`
	MultiSelect bool `json:"multiSelect"`
}

// Answer answers an AskUserQuestion: the permission request is allowed
// with the answers (by question text) added to the tool's input, or
// denied with the reason.
func (s *session) Answer(ctx context.Context, id string, r provider.Reply) error {
	if ok, err := s.answerPermission(id, r); ok {
		return err
	}
	s.mu.Lock()
	a, ok := s.asks[id]
	delete(s.asks, id)
	s.mu.Unlock()
	if !ok {
		return errors.New("no such question")
	}
	resp := map[string]any{"behavior": "deny", "message": r.Message}
	if !r.Declined {
		answers := map[string]string{}
		for _, x := range r.Answers {
			var i int
			if _, err := fmt.Sscanf(x.ItemID, "%d", &i); err == nil && i >= 1 && i <= len(a.questions) {
				answers[a.questions[i-1].Question] = x.Value()
			}
		}
		input := map[string]any{}
		for k, v := range a.input {
			input[k] = v
		}
		input["answers"] = answers
		resp = map[string]any{"behavior": "allow", "updatedInput": input}
	}
	return s.write(map[string]any{"type": "control_response", "response": map[string]any{"subtype": "success", "request_id": id, "response": resp}})
}

func (s *session) Events() <-chan provider.Event { return s.events }
func (s *session) Done() <-chan struct{}         { return s.proc.Done() }
func (s *session) Err() error                    { return s.proc.Err() }
func (s *session) Pgid() int                     { return s.proc.Pgid() }
func (s *session) LastActivity() time.Time       { return s.proc.LastOutput() }
func (s *session) Diagnose() provider.Diagnosis  { return s.proc.Diagnose() }
func (s *session) Close() error {
	s.closeOnce.Do(func() { close(s.closing) })
	s.mu.Lock()
	if s.wakeTimer != nil {
		s.wakeTimer.Stop()
		s.wakeTimer = nil
	}
	s.mu.Unlock()
	s.proc.Stop(3 * time.Second)
	if s.mcpConfigPath != "" {
		os.Remove(s.mcpConfigPath)
	}
	return nil
}

func (s *session) write(v any) error {
	b, err := json.Marshal(v)
	if err != nil {
		return err
	}
	return s.proc.WriteLine(b)
}

func (s *session) Send(ctx context.Context, in provider.Input) error {
	s.mu.Lock()
	s.inTurn = true
	s.interrupted = false
	s.sent++
	s.mu.Unlock()
	return s.writeUser(in)
}

// Steer writes a message while a turn runs. Claude takes it at the next
// tool boundary of the turn; when the turn has no boundary left it ends
// with a result and runs the message as one more turn. Results are held
// back until every message was taken, so either way it is one turn here.
func (s *session) Steer(ctx context.Context, in provider.Input) error {
	s.mu.Lock()
	if !s.inTurn {
		s.mu.Unlock()
		return errors.New("no turn is running")
	}
	s.sent++ // with the check: a result read meanwhile is held back
	s.mu.Unlock()
	return s.writeUser(in)
}

// writeUser writes a message already counted in sent; images go as
// base64 image blocks after the text.
func (s *session) writeUser(in provider.Input) error {
	var content any = in.Text
	if len(in.Images) > 0 {
		blocks := []any{map[string]any{"type": "text", "text": in.Text}}
		for _, img := range in.Images {
			b, err := os.ReadFile(img.Path)
			if err == nil {
				blocks = append(blocks, map[string]any{"type": "image",
					"source": map[string]any{"type": "base64", "media_type": img.MediaType, "data": base64.StdEncoding.EncodeToString(b)}})
			}
		}
		content = blocks
	}
	err := s.write(map[string]any{"type": "user", "message": map[string]any{"role": "user", "content": content}})
	if err != nil {
		s.mu.Lock()
		s.sent--
		s.mu.Unlock()
	}
	return err
}

func (s *session) Interrupt(ctx context.Context) error {
	s.mu.Lock()
	s.interrupted = true
	s.reqSeq++
	id := fmt.Sprintf("aide-int-%d", s.reqSeq)
	s.mu.Unlock()
	return s.write(map[string]any{"type": "control_request", "request_id": id, "request": map[string]any{"subtype": "interrupt"}})
}

type line struct {
	Type      string          `json:"type"`
	Subtype   string          `json:"subtype"`
	SessionID string          `json:"session_id"`
	Model     string          `json:"model"` // system init lines
	Title     string          `json:"title"` // system session_title_changed lines
	Message   json.RawMessage `json:"message"`
	RequestID string          `json:"request_id"`
	Request   json.RawMessage `json:"request"`
	Response  json.RawMessage `json:"response"`
	Result    string          `json:"result"`
	IsError   bool            `json:"is_error"`
	IsReplay  bool            `json:"isReplay"`
	// stream_event lines: an API streaming event, and the Task call it is
	// part of (subagents; empty for the main conversation).
	Event        json.RawMessage `json:"event"`
	ParentToolID string          `json:"parent_tool_use_id"`
	// Structured failure details on result lines (Claude Code 2.1.292:
	// errors[] for a refused --resume, api_error_status for API errors,
	// terminal_reason=prompt_too_long even when is_error is false).
	Errors         []string `json:"errors"`
	APIErrorStatus int      `json:"api_error_status"`
	TerminalReason string   `json:"terminal_reason"`
	CostUSD        float64  `json:"total_cost_usd"`
	Usage          struct {
		InputTokens  uint64 `json:"input_tokens"`
		CacheCreate  uint64 `json:"cache_creation_input_tokens"`
		CacheRead    uint64 `json:"cache_read_input_tokens"`
		OutputTokens uint64 `json:"output_tokens"`
	} `json:"usage"`
	// rate_limit_event lines: a window's status, and when it resets (Unix
	// seconds).
	RateLimit struct {
		Status   string `json:"status"`
		ResetsAt int64  `json:"resetsAt"`
	} `json:"rate_limit_info"`
}

type content struct {
	Type      string          `json:"type"`
	Text      string          `json:"text"`
	ID        string          `json:"id"`
	Name      string          `json:"name"`
	Input     json.RawMessage `json:"input"`
	ToolUseID string          `json:"tool_use_id"`
	Content   json.RawMessage `json:"content"`
	IsError   bool            `json:"is_error"`
}

// emit queues e for forward. Reading the output never waits for the
// reader of events: an agent that ended while its reader was behind kept
// the end of its output in the pipe, lost when the pipe was closed after
// the drain (工单 #239 P-L03).
func (s *session) emit(e provider.Event) {
	s.qmu.Lock()
	s.queue = append(s.queue, e)
	s.qmu.Unlock()
	s.wakeForward()
}

func (s *session) wakeForward() {
	select {
	case s.qwake <- struct{}{}:
	default:
	}
}

// forward hands the queued events to the reader of events in order, also
// once the process ended: what it wrote last (the turn's result) is still
// to be read. It closes events once read ended and all were handed over.
// After Close an event that does not fit is dropped: nobody reads them.
func (s *session) forward() {
	defer close(s.events)
	for {
		s.qmu.Lock()
		q, ended := s.queue, s.qended
		s.queue = nil
		s.qmu.Unlock()
		for _, e := range q {
			select {
			case s.events <- e:
				continue
			default:
			}
			select {
			case s.events <- e:
			case <-s.closing:
			}
		}
		if len(q) == 0 {
			if ended {
				return
			}
			<-s.qwake
		}
	}
}

func (s *session) read() {
	defer func() {
		if s.mcpConfigPath != "" {
			os.Remove(s.mcpConfigPath)
		}
		s.qmu.Lock()
		s.qended = true
		s.qmu.Unlock()
		s.wakeForward()
	}()
	defer func() {
		// The process exited with a message it never took (a refused
		// --resume exits before taking the prompt): report the result.
		s.mu.Lock()
		e := s.held
		s.held = nil
		s.mu.Unlock()
		if e != nil {
			s.emit(*e)
		}
	}()
	s.proc.Lines(func(b []byte) {
		var l line
		if json.Unmarshal(b, &l) != nil {
			return
		}
		switch l.Type {
		case "stream_event", "assistant":
			// Output between turns: a turn Claude Code began by itself.
			s.wake()
		case "user":
			if !l.IsReplay {
				s.wake()
			}
		}
		switch l.Type {
		case "system":
			if s.background(l.Subtype, b) {
				return
			}
			if l.Subtype == "session_title_changed" {
				s.titleChanged(l.Title)
				return
			}
			// It compacted its context (auto, or /compact): the line after
			// which its conversation is the summary (工单 #292). A
			// subagent's own context is not the session's.
			if l.Subtype == "compact_boundary" {
				if l.ParentToolID == "" {
					s.emit(provider.Event{Kind: provider.EventCompacted})
				}
				return
			}
			if l.Subtype == "init" && l.SessionID != "" {
				s.listInDesktop(l.SessionID)
				s.mu.Lock()
				s.ref = l.SessionID
				s.mu.Unlock()
				s.emit(provider.Event{Kind: provider.EventRef, Ref: l.SessionID, Model: l.Model, Mode: s.reportedMode(b)})
			} else if m := s.reportedMode(b); m != "" {
				// It changed its mode (工单 #200): left plan for the one it
				// was in once the plan was approved, say.
				s.mu.Lock()
				ref := s.ref
				s.mu.Unlock()
				s.emit(provider.Event{Kind: provider.EventRef, Ref: ref, Mode: m})
			}
		case "stream_event":
			var ev struct {
				Type  string `json:"type"`
				Delta struct {
					Type string `json:"type"`
					Text string `json:"text"`
				} `json:"delta"`
			}
			if l.ParentToolID == "" && json.Unmarshal(l.Event, &ev) == nil && ev.Type == "content_block_delta" && ev.Delta.Type == "text_delta" && ev.Delta.Text != "" {
				s.emit(provider.Event{Kind: provider.EventAgentDraft, Text: ev.Delta.Text})
			}
		case "assistant":
			var m struct {
				Content []content `json:"content"`
				Usage   *struct {
					InputTokens uint64 `json:"input_tokens"`
					CacheCreate uint64 `json:"cache_creation_input_tokens"`
					CacheRead   uint64 `json:"cache_read_input_tokens"`
				} `json:"usage"`
			}
			json.Unmarshal(l.Message, &m)
			if u := m.Usage; u != nil && l.ParentToolID == "" { // a subagent's requests have their own context
				if n := u.InputTokens + u.CacheCreate + u.CacheRead; n > 0 {
					s.mu.Lock()
					s.ctxTokens = n
					s.mu.Unlock()
				}
			}
			for _, c := range m.Content {
				if c.Type == "text" && strings.TrimSpace(c.Text) != "" {
					s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: c.Text})
				}
			}
		case "user":
			if l.IsReplay {
				s.mu.Lock()
				s.seen++
				s.mu.Unlock()
				return
			}
			var m struct {
				Content json.RawMessage `json:"content"`
			}
			json.Unmarshal(l.Message, &m)
			var cs []content
			if json.Unmarshal(m.Content, &cs) == nil {
				for _, c := range cs {
					if c.Type == "tool_result" {
						s.mu.Lock()
						ask := s.askCalls[c.ToolUseID]
						delete(s.askCalls, c.ToolUseID)
						s.mu.Unlock()
						if ask {
							continue
						}
						sum, trunc := provider.KeepOutput(toolResultText(c.Content))
						s.emit(provider.Event{Kind: provider.EventToolResult, CallID: c.ToolUseID, Summary: sum, IsError: c.IsError, Truncated: trunc})
					}
				}
			}
		case "rate_limit_event":
			// The window that rejected a request, and when it resets: what
			// claude-agent-acp's -32003 says of a used-up quota (工单 #292).
			if l.RateLimit.Status == "rejected" && l.RateLimit.ResetsAt > 0 {
				s.mu.Lock()
				s.quotaReset = time.Unix(l.RateLimit.ResetsAt, 0)
				s.mu.Unlock()
			}
		case "result":
			e := provider.Event{Kind: provider.EventTurnCompleted, Text: l.Result, IsError: l.IsError,
				Usage: provider.Usage{InputTokens: l.Usage.InputTokens + l.Usage.CacheCreate + l.Usage.CacheRead, OutputTokens: l.Usage.OutputTokens, CostUSD: l.CostUSD}}
			s.mu.Lock()
			reset := s.quotaReset
			s.quotaReset = time.Time{}
			s.mu.Unlock()
			if f := ResultFailure(l, s.proc.StderrTail()); f != nil {
				// A limit the turn's rate_limit_event rejected is a used-up
				// window, not a burst's 429: a quota, until it resets (as
				// claude-agent-acp's -32003, 工单 #292).
				limited := f.Kind == sessionv1.FailureKind_FAILURE_KIND_QUOTA || f.Kind == sessionv1.FailureKind_FAILURE_KIND_RATE_LIMIT
				if in := time.Until(reset); limited && in > 0 {
					f.Kind, f.RetryAfter = sessionv1.FailureKind_FAILURE_KIND_QUOTA, (in + time.Second - 1).Truncate(time.Second) // whole seconds, not before it
				}
				e.IsError, e.Failure = true, f
				if strings.TrimSpace(e.Text) == "" {
					e.Text = f.Message
				}
			}
			s.mu.Lock()
			e.Usage.ContextTokens, s.ctxTokens = s.ctxTokens, 0
			if s.held != nil {
				e.Usage = addUsage(s.held.Usage, e.Usage)
			}
			// Steered messages are next: the turn goes on, also after an
			// error result, which Claude Code goes on from to the next
			// message (工单 #239 P-L01).
			if s.seen < s.sent && !s.interrupted {
				s.held = &e
				s.mu.Unlock()
				return
			}
			s.seen = s.sent
			s.held, s.inTurn, s.interrupted = nil, false, false
			s.mu.Unlock()
			s.emit(e)
		case "control_request":
			s.handleControl(l.RequestID, l.Request)
		case "control_response":
			s.handleControlResponse(l.Response)
		}
	})
}

// addUsage adds b, the later result's usage, to a; the context is the
// later one's (a's when b's says none).
func addUsage(a, b provider.Usage) provider.Usage {
	return provider.Usage{InputTokens: a.InputTokens + b.InputTokens, OutputTokens: a.OutputTokens + b.OutputTokens, CostUSD: a.CostUSD + b.CostUSD,
		ContextTokens: cmp.Or(b.ContextTokens, a.ContextTokens)}
}

// ResultFailure classifies a result line (nil: the turn succeeded). The
// stderr tail is consulted only when the result itself says nothing
// recognizable (exported for tests).
func ResultFailure(l line, stderr string) *provider.Failure {
	msg := strings.TrimSpace(strings.Join(l.Errors, "; "))
	if msg == "" {
		msg = strings.TrimSpace(l.Result)
	}
	switch {
	case l.TerminalReason == "prompt_too_long":
		if msg == "" {
			msg = "the conversation exceeds the model's context window"
		}
		return &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_CONTEXT_OVERFLOW, Message: msg, HTTPStatus: l.APIErrorStatus}
	case !l.IsError:
		return nil
	case l.Subtype == "error_max_turns":
		return &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_LIMIT_REACHED, Message: firstNonEmpty(msg, "maximum number of turns reached")}
	}
	f := &provider.Failure{Message: msg, HTTPStatus: l.APIErrorStatus}
	if provider.IsResumeRejected(msg) {
		f.Kind = sessionv1.FailureKind_FAILURE_KIND_RESUME_REJECTED
	} else if l.APIErrorStatus != 0 {
		f.Kind = provider.FromHTTPStatus(l.APIErrorStatus, msg)
	} else {
		f.Kind = provider.Classify(msg)
	}
	if f.Kind == sessionv1.FailureKind_FAILURE_KIND_UNKNOWN && stderr != "" {
		tail := lastLine(stderr)
		if k := provider.Classify(tail); k != sessionv1.FailureKind_FAILURE_KIND_UNKNOWN {
			f.Kind = k
			f.Message = firstNonEmpty(msg, tail)
		}
	}
	if f.Message == "" {
		f.Message = "claude reported an error (" + firstNonEmpty(l.Subtype, l.TerminalReason, "no details") + ")"
	}
	return f
}

func lastLine(s string) string {
	lines := strings.Split(strings.TrimSpace(s), "\n")
	return strings.TrimSpace(lines[len(lines)-1])
}

func firstNonEmpty(ss ...string) string {
	for _, s := range ss {
		if s != "" {
			return s
		}
	}
	return ""
}

func toolResultText(raw json.RawMessage) string {
	var s string
	if json.Unmarshal(raw, &s) == nil {
		return s
	}
	var parts []content
	if json.Unmarshal(raw, &parts) == nil {
		var b strings.Builder
		for _, p := range parts {
			if p.Type == "text" {
				b.WriteString(p.Text)
			}
		}
		return b.String()
	}
	return string(raw)
}

func (s *session) handleControl(id string, raw json.RawMessage) {
	var req struct {
		Subtype string `json:"subtype"`
		// hook_callback: the hook input; can_use_tool: the tool input
		RawInput json.RawMessage `json:"input"`
		Input    struct {
			ToolName  string          `json:"tool_name"`
			ToolInput json.RawMessage `json:"tool_input"`
			ToolUseID string          `json:"tool_use_id"`
		} `json:"-"`
		ToolName string `json:"tool_name"` // can_use_tool
	}
	json.Unmarshal(raw, &req)
	if req.Subtype == "hook_callback" {
		json.Unmarshal(req.RawInput, &req.Input)
	}
	var resp map[string]any
	switch {
	case req.Subtype == "hook_callback" && req.Input.ToolName == "AskUserQuestion":
		// Asking is no action the preset limits; the question follows as
		// a permission request.
		s.mu.Lock()
		if s.askCalls == nil {
			s.askCalls = map[string]bool{}
		}
		s.askCalls[req.Input.ToolUseID] = true
		s.mu.Unlock()
		resp = map[string]any{"hookSpecificOutput": map[string]any{"hookEventName": "PreToolUse", "permissionDecision": "allow"}}
	case req.Subtype == "can_use_tool" && req.ToolName == "AskUserQuestion":
		if s.ask(id, req.RawInput) {
			return // answered by Answer
		}
		resp = map[string]any{"behavior": "deny", "message": "Aide could not read this question; ask in your reply instead."}
	case req.Subtype == "can_use_tool" && IsNative(s.mode.Load().(string)):
		if req.ToolName != "ExitPlanMode" && s.gate != nil {
			if d := s.gate(s.ctx, Classify(req.ToolName, req.RawInput)); !d.Allow {
				resp = map[string]any{"behavior": "deny", "message": cmp.Or(d.Reason, "not permitted by Aide")}
				break
			}
		}
		// In one of its own modes, what Claude Code would ask the person
		// is asked (工单 #200): a call, or its plan once it has one.
		if s.askPermission(id, raw) {
			return // answered by Answer
		}
		resp = map[string]any{"behavior": "deny", "message": "Aide could not read this permission request."}
	case req.Subtype == "can_use_tool" && req.ToolName == "ExitPlanMode":
		resp = map[string]any{"behavior": "deny", "message": "This session does not use plan mode: go ahead with the plan."}
	case req.Subtype == "hook_callback":
		a := Classify(req.Input.ToolName, req.Input.ToolInput)
		a.CallID = req.Input.ToolUseID
		d := provider.Decision{Allow: true}
		if s.gate != nil {
			d = s.gate(s.ctx, a)
		}
		s.emit(provider.Event{Kind: provider.EventToolCall, CallID: a.CallID, ToolKind: a.Kind, ToolName: a.Name, Summary: a.Summary, Decision: &d})
		decision := "allow"
		if !d.Allow {
			decision = "deny"
		}
		resp = map[string]any{"hookSpecificOutput": map[string]any{"hookEventName": "PreToolUse",
			"permissionDecision": decision, "permissionDecisionReason": d.Reason}}
		if d.Allow && IsNative(s.mode.Load().(string)) {
			// No say: Claude Code's own mode decides; an allow would skip
			// it (工单 #200).
			resp = map[string]any{}
		}
	default:
		// Other permission prompts: deny, as without a permission host.
		// The hook already decided on the tool.
		resp = map[string]any{"behavior": "deny", "message": "not permitted by Aide"}
	}
	s.write(map[string]any{"type": "control_response", "response": map[string]any{"subtype": "success", "request_id": id, "response": resp}})
}

// ask turns an AskUserQuestion permission request into a question.
func (s *session) ask(id string, raw json.RawMessage) bool {
	var input map[string]any
	var in struct {
		Questions []askQuestion `json:"questions"`
	}
	if json.Unmarshal(raw, &input) != nil || json.Unmarshal(raw, &in) != nil || len(in.Questions) == 0 {
		return false
	}
	q := &provider.Question{ID: id}
	for i, x := range in.Questions {
		it := provider.QuestionItem{ID: fmt.Sprint(i + 1), Header: x.Header, Text: x.Question, MultiSelect: x.MultiSelect, AllowOther: true}
		for _, o := range x.Options {
			it.Options = append(it.Options, provider.Option{Label: o.Label, Description: o.Description})
		}
		q.Items = append(q.Items, it)
	}
	s.mu.Lock()
	if s.asks == nil {
		s.asks = map[string]askRequest{}
	}
	s.asks[id] = askRequest{input: input, questions: in.Questions}
	s.mu.Unlock()
	s.emit(provider.Event{Kind: provider.EventQuestion, Question: q})
	return true
}

// Classify maps a Claude tool call to a normalized action.
func Classify(name string, input json.RawMessage) provider.ToolAction {
	var in struct {
		FilePath     string `json:"file_path"`
		NotebookPath string `json:"notebook_path"`
		Path         string `json:"path"`
		Pattern      string `json:"pattern"`
		Command      string `json:"command"`
		URL          string `json:"url"`
		Query        string `json:"query"`
		Description  string `json:"description"`
	}
	json.Unmarshal(input, &in)
	a := provider.ToolAction{Name: name, Raw: input}
	switch name {
	case "Read":
		a.Kind, a.Paths, a.Summary = provider.ToolRead, []string{in.FilePath}, in.FilePath
	case "Glob", "Grep", "LS":
		a.Kind, a.Summary = provider.ToolSearch, strings.TrimSpace(in.Pattern+" "+in.Path)
		if in.Path != "" {
			a.Paths = []string{in.Path}
		}
	case "Edit", "MultiEdit", "Write":
		a.Kind, a.Paths, a.Summary = provider.ToolEdit, []string{in.FilePath}, in.FilePath
	case "NotebookEdit":
		a.Kind, a.Paths, a.Summary = provider.ToolEdit, []string{in.NotebookPath}, in.NotebookPath
	case "Bash", "BashOutput", "KillShell", "PowerShell", "pwsh":
		a.Kind, a.Command, a.Summary = provider.ToolShell, in.Command, in.Command
	case "WebFetch", "WebSearch":
		a.Kind, a.Summary = provider.ToolNetwork, in.URL+in.Query
	default:
		a.Kind = provider.ToolOther
		if strings.HasPrefix(name, "mcp__") {
			a.Kind = provider.ToolMCP
		}
		a.Summary = in.Description
	}
	a.Summary, _ = provider.Truncate(a.Summary, 500)
	return a
}

// LoginCommand is Claude Code's own sign-in, `claude auth login`, as Aide
// starts it on the owner's word (工单 #51): it opens the browser on this
// machine, where the owner signs in. Its output is never kept: Aide does
// not see the account, the password or the token. home is the folder it
// signs in to ("": the account in use, Home); Claude Code writes its
// sign-in there itself (工单 #191). Nil: not installed.
func (p *Provider) LoginCommand(ctx context.Context, home string) *exec.Cmd {
	bin := p.binary()
	if !provider.Exists(bin) {
		return nil
	}
	cmd := provider.Command(ctx, bin, "auth", "login")
	cmd.Env = p.WithHome(provider.ProbeEnv(p.PathEnv), HomeVar)
	if home != "" {
		cmd.Env = append(cmd.Env, HomeVar+"="+home)
	}
	return cmd
}

// Logout is Claude Code's own sign-out, `claude auth logout` (工单 #238),
// of the account whose folder is home ("": the one in use), as Aide runs it
// before signing it in afresh. Only why it failed is kept of what it prints.
func (p *Provider) Logout(ctx context.Context, home string) error {
	bin := p.binary()
	if !provider.Exists(bin) {
		return errors.New("Claude Code's command line is not installed on this machine")
	}
	env := p.WithHome(provider.ProbeEnv(p.PathEnv), HomeVar)
	if home != "" {
		env = append(env, HomeVar+"="+home)
	}
	ctx, cancel := context.WithTimeout(ctx, 30*time.Second)
	defer cancel()
	if _, problem, detail := provider.Probe(ctx, env, bin, "auth", "logout"); problem != provider.ProblemNone {
		return errors.New(cmp.Or(detail, "claude auth logout failed"))
	}
	return nil
}

// LatestRelease is Claude Code's newest release, as npm tags it latest:
// the channel its own updater reads (工单 #178).
func (p *Provider) LatestRelease(ctx context.Context) (string, error) {
	return provider.NPMLatest(ctx, "@anthropic-ai/claude-code")
}

// UpdateCommand is `claude update`, Claude Code's own updater (工单 #178).
func (p *Provider) UpdateCommand() (string, []string) { return p.binary(), []string{"update"} }

var _ provider.Updater = (*Provider)(nil)
