// Package acp drives coding agents that speak the Agent Client Protocol
// (JSON-RPC 2.0 over stdio, one message per line): Gemini CLI, Cursor,
// Copilot, OpenCode, Qwen Code, Goose and others (see Agents).
//
// The gate sees (and audits) every tool call, and answers the agent's
// permission requests. A denial can only stop a call the agent asks
// permission for: one it reports running without asking is flagged as such
// and its turn cancelled (session.unaskedDenied), not shown as blocked.
package acp

import (
	"bytes"
	"cmp"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"net/url"
	"os"
	"path"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"go.yaml.in/yaml/v3"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/shellenv"
)

// Agent describes how to start one ACP agent.
type Agent struct {
	Name    string   // provider name ("gemini")
	Command string   // binary looked up on PATH
	Args    []string // arguments that serve ACP on stdio
	// Paths are extra install locations; relative ones are under $HOME.
	Paths []string
	// Layouts are other forms of its program, looked for before Paths: one
	// found runs with its own Args in place of the agent's.
	Layouts []Layout
	// Names begin the names its Windows installers list it by, for finding
	// Command where Windows says it is installed (provider.WindowsProgram),
	// beside a name that contains Command, which every agent has.
	Names []string
	// Apps are desktop apps whose own copy of the CLI is used when there is
	// no other.
	Apps []App
	// DesktopApps are the vendor's desktop apps that don't bring this CLI:
	// installed without it, the agent says the CLI is what is missing.
	DesktopApps []string
	// Auth lists `authenticate` method ids in order of preference. When
	// set, the first one the agent offers is sent before any session call.
	Auth []string
	// DSHPresets: the agent's modes are DeepSeek Harness's permission
	// presets, chosen as a session's process starts (dshpresets.go).
	DSHPresets bool
	// VersionNotInHandshake: the version its handshake names is not its
	// own (DeepSeek Harness's ACP bridge always says 0.0.1, 工单 #225). Its
	// version is its desktop app's when it runs from one (appversion.go),
	// else what its CLI's --version says, else none: never the handshake's.
	VersionNotInHandshake bool
	// Custom: an agent the owner added on the machine. Its Command may be
	// a path (relative to Dir); it need not take --version, so Discover
	// does the ACP handshake instead.
	Custom bool
	// Env is added to its environment ("NAME=value"); Dir, when set, is
	// the folder its process starts in. The session's folder is the cwd
	// it is given over ACP either way.
	Env []string
	Dir string
}

// Layout is a program file (relative: under $HOME) and the arguments that
// make it serve ACP on stdio.
type Layout struct {
	Path string
	Args []string
}

// App is a desktop app (Electron, macOS or Windows) that keeps the agent's
// CLI as a script its executable runs as Node; paths are inside the app's
// folder, looked for in the user's Applications (a Mac's) or Programs
// (Windows), then the system's, then (Windows) wherever Windows says it
// is installed (Windows: its uninstall entry, App Paths, the program
// running now), with any of Windows.Exes as its executable.
type App struct {
	Bundle, Exec, Script string
	Windows              provider.WindowsApp
}

// windowsAppDirs is provider.WindowsAppDirs; tests stand in for Windows.
var windowsAppDirs = provider.WindowsAppDirs

type Provider struct {
	Agent
	// PathEnv is the PATH used to find binaries ("": the login shell's).
	PathEnv string
	// Binary overrides discovery (tests use a fake agent).
	Binary       string
	modelsMu     sync.Mutex
	catalogs     map[string]cachedCatalog
	lastCaps     *provider.Capabilities
	lastProtoVer uint32
	// probe: what DSH's sessions here offer, found before any (工单 #166).
	probe dshProbe
	// greeted: the last handshake a check had answered (工单 #176), kept
	// for passive checks while its program is the same file.
	greeted greeting
	// Native says how a session of DSH's is to run in DSH Desktop itself
	// (工单 #303); nil, or answering nil: by a process of its own.
	Native func(ctx context.Context, spec provider.StartSpec) (*Native, error)
	// client: the name the owner set for Aide to give it ("" Aide's own;
	// 工单 #187, SetClientName).
	client atomic.Value
	// Home is the account's folder its checks, sign-in, models and usage
	// run with (工单 #191; Antigravity's GEMINI_HOME).
	provider.Home
}

// Native is a session the DSH Host in DSH Desktop runs as its own: Command
// speaks ACP on stdio for it (`aided dsh-bridge acp`), the agent behind it
// the Host. Beyond ACP it takes _aide/steer and _aide/set_title, and tells
// of turns begun in DSH Desktop (_aide/turn; docs/dsh-takeover.md §2.4).
type Native struct {
	Command []string
	// WorkspaceTitle names the workspace DSH makes for the session's folder,
	// when it has none ("": DSH's own name for it).
	WorkspaceTitle string
}

// HomeVar: Antigravity's server keeps its sign-in where GEMINI_HOME says
// (<GEMINI_HOME>/antigravity-acp, 工单 #191); the other ACP agents take
// no account folder from Aide.
func (p *Provider) HomeVar() string {
	if p.Name() == "antigravity" {
		return "GEMINI_HOME"
	}
	return ""
}

// probeEnv is the environment of what it runs on its own (its check, its
// sign-in, its models): a new terminal's, with the account's folder.
func (p *Provider) probeEnv() []string {
	return p.WithHome(provider.ProbeEnv(p.PathEnv), p.HomeVar())
}

// ObservedCapabilities returns the latest negotiated ACP capabilities and protocol
// version observed from initialize/session handshakes (工单 #110).
func (p *Provider) ObservedCapabilities() (*provider.Capabilities, uint32) {
	p.modelsMu.Lock()
	defer p.modelsMu.Unlock()
	if p.lastCaps == nil {
		return nil, p.lastProtoVer
	}
	cp := *p.lastCaps
	return &cp, p.lastProtoVer
}

func (p *Provider) recordHandshake(protoVer uint32, caps provider.Capabilities) {
	p.modelsMu.Lock()
	defer p.modelsMu.Unlock()
	cp := caps
	p.lastCaps = &cp
	p.lastProtoVer = protoVer
}

func (p *Provider) Name() string { return p.Agent.Name }

// CanRollbackConversation: an ACP agent's session rolls back as Claude's and
// Codex's do (审计 F, 工单 #113): Aide resets the worktree to the turn's
// snapshot and the next turn starts a fresh agent conversation that is told
// what was discarded (Sessions.Rollback), so files and conversation never
// diverge. ACP needs no rewind primitive for that.
func (p *Provider) CanRollbackConversation() (bool, string) { return true, "" }

// refineCapabilities records what a session's configuration shows the agent
// offers to choose: reasoning efforts and modes (initialize does not say).
func (p *Provider) refineCapabilities(efforts, modes bool) {
	p.modelsMu.Lock()
	defer p.modelsMu.Unlock()
	if p.lastCaps != nil {
		p.lastCaps.SelectEffort, p.lastCaps.SelectMode = efforts, modes
	}
}

func (p *Provider) binary() string {
	if p.Binary != "" {
		return p.Binary
	}
	if p.Custom && strings.ContainsAny(p.Command, `/\`) {
		c := p.Command
		if !filepath.IsAbs(c) && p.Dir != "" {
			c = filepath.Join(p.Dir, c)
		}
		return provider.LookPath("", "", c)
	}
	home, _ := os.UserHomeDir()
	extra := []string{"/opt/homebrew/bin/" + p.Command, "/usr/local/bin/" + p.Command, filepath.Join(home, ".local/bin", p.Command)}
	for _, l := range p.Layouts {
		extra = append(extra, filepath.Join(home, filepath.FromSlash(l.Path)))
	}
	for _, x := range p.Paths {
		if !filepath.IsAbs(x) {
			x = filepath.Join(home, x)
		}
		extra = append(extra, x)
	}
	if bin := provider.LookPath(p.Command, provider.SearchPath(p.PathEnv), extra...); bin != "" {
		return bin
	}
	return provider.WindowsProgram(p.Command, p.Names...)
}

// args are what bin runs with after pre: its layout's arguments when bin is
// one of the agent's Layouts (by its file name), else the agent's Args.
func (p *Provider) args(bin string, pre []string) []string {
	for _, l := range p.Layouts {
		if strings.EqualFold(filepath.Base(bin), path.Base(l.Path)) {
			return append(slices.Clip(pre), l.Args...)
		}
	}
	return append(slices.Clip(pre), p.Args...)
}

// command is how to start the CLI: its binary, the arguments ahead of the
// agent's own and extra environment (bin is "" when there is none).
func (p *Provider) command() (bin string, pre, env []string) {
	if bin := p.binary(); bin != "" {
		return bin, nil, nil
	}
	home, _ := os.UserHomeDir()
	dirs := []string{filepath.Join(home, "Applications"), "/Applications"}
	if local := os.Getenv("LOCALAPPDATA"); local != "" {
		dirs = append(dirs, filepath.Join(local, "Programs")) // the user's Windows installs
	}
	if pf := os.Getenv("ProgramFiles"); pf != "" {
		dirs = append(dirs, pf) // the machine's Windows ones
	}
	for _, a := range p.Apps {
		for _, dir := range dirs {
			app := filepath.Join(dir, a.Bundle)
			exe := filepath.Join(app, a.Exec)
			if script := appScript(app, a.Script); script != "" && provider.LookPath("", "", exe) != "" {
				return exe, []string{script}, []string{"ELECTRON_RUN_AS_NODE=1"}
			}
		}
	}
	for _, a := range p.Apps {
		if len(a.Windows.Exes) == 0 || p.Binary != "" {
			continue
		}
		for _, app := range windowsAppDirs(a.Windows) {
			script := appScript(app, a.Script)
			if script == "" {
				continue
			}
			for _, name := range a.Windows.Exes {
				if exe := provider.LookPath("", "", filepath.Join(app, name)); exe != "" {
					return exe, []string{script}, []string{"ELECTRON_RUN_AS_NODE=1"}
				}
			}
		}
	}
	return "", nil, nil
}

// windowsAppWithoutCLI names an app of the agent's that Windows says is
// installed, though its CLI is not found in it ("DeepSeek Harness (D:\DSH)"):
// the guide then says the app is there and what is missing, not that
// nothing was found. "" for none.
func (p *Provider) windowsAppWithoutCLI() string {
	if p.Binary != "" {
		return ""
	}
	for _, a := range p.Apps {
		if len(a.Windows.Exes) == 0 {
			continue
		}
		for _, dir := range windowsAppDirs(a.Windows) {
			for _, name := range a.Windows.Exes {
				if provider.LookPath("", "", filepath.Join(dir, name)) != "" {
					return a.Bundle + " (" + dir + ")"
				}
			}
		}
	}
	return ""
}

// appScript is where the app in folder app keeps its CLI's script, script
// being where one of its builds keeps it: the same path inside the app's
// code however the build packs it (resources/app.asar, its .unpacked
// folder, or resources/app unpacked: seen 2026-11-20, DeepSeek Harness in
// a folder of the owner's choosing); else, for a script in node_modules,
// the same package path in a folder at most four down the app's resources.
// "" when none is there.
func appScript(app, script string) string {
	for _, s := range packings(script) {
		if p := filepath.Join(app, s); scriptThere(p) {
			return p
		}
	}
	slash := filepath.ToSlash(script)
	i := strings.LastIndex(slash, "node_modules/")
	if i < 0 {
		return ""
	}
	tail := filepath.FromSlash(slash[i:])
	resources := filepath.Join(app, filepath.FromSlash(slash[:strings.Index(slash+"/", "/")]))
	level := []string{resources}
	for depth := 0; depth <= 4 && len(level) > 0; depth++ {
		var next []string
		for _, d := range level {
			if p := filepath.Join(d, tail); fileThere(p) {
				return p
			}
			entries, _ := os.ReadDir(d)
			for _, e := range entries {
				if e.IsDir() && e.Name() != "node_modules" {
					next = append(next, filepath.Join(d, e.Name()))
				}
			}
		}
		level = next
	}
	return ""
}

// packings are script as each way of packing an Electron app's code puts
// it: inside app.asar, in app.asar.unpacked, or in app; script itself when
// it names none.
func packings(script string) []string {
	parts := strings.Split(filepath.ToSlash(script), "/")
	for i, part := range parts {
		switch part {
		case "app.asar", "app.asar.unpacked", "app":
			var out []string
			for _, as := range []string{part, "app.asar", "app.asar.unpacked", "app"} {
				q := slices.Clone(parts)
				q[i] = as
				if p := filepath.FromSlash(strings.Join(q, "/")); !slices.Contains(out, p) {
					out = append(out, p)
				}
			}
			return out
		}
	}
	return []string{script}
}

func fileThere(p string) bool {
	st, err := os.Stat(p)
	return err == nil && !st.IsDir()
}

// scriptThere: the script is on disk, or inside an .asar archive, which
// only the app's own Node (ELECTRON_RUN_AS_NODE) reads; running it then
// says when the path inside is wrong.
func scriptThere(script string) bool {
	if _, err := os.Stat(script); err == nil {
		return true
	}
	for dir := filepath.Dir(script); ; dir = filepath.Dir(dir) {
		if strings.HasSuffix(filepath.Base(dir), ".asar") {
			st, err := os.Stat(dir)
			return err == nil && !st.IsDir()
		}
		if dir == filepath.Dir(dir) {
			return false
		}
	}
}

var versionRE = regexp.MustCompile(`\d+\.\d+\.\d+[-\w.]*`)

// checkTimeout bounds a check's start of the agent (its handshake; its
// models' probe, apart). An ACP server's cold start took 15–20 s on a busy
// machine (工单 #201: Antigravity's, every session), so the 20 s this was
// sat right on it, and a check that only got its answer late said the
// agent did not answer: shown unavailable, then available at the next
// check. 45 s leaves more than twice that.
const checkTimeout = 45 * time.Second

// CheckTimeout is checkTimeout, or what $AIDE_ACP_CHECK_TIMEOUT says
// (tests and development: a check that times out without waiting 45 s).
func CheckTimeout() time.Duration {
	if d, err := time.ParseDuration(os.Getenv("AIDE_ACP_CHECK_TIMEOUT")); err == nil && d > 0 {
		return d
	}
	return checkTimeout
}

func (p *Provider) Discover(ctx context.Context) provider.Info {
	info := provider.Info{Name: p.Name()}
	bin, pre, env := p.command()
	if !provider.Exists(bin) {
		info.Problem, info.Detail = provider.ProblemNotFound, p.Command+" not found"
		if app := provider.AppWithoutCLI(p.DesktopApps...); app != "" && p.Binary == "" {
			info.Problem, info.Detail = provider.ProblemAppWithoutCLI, app
		} else if dir := p.windowsAppWithoutCLI(); dir != "" {
			info.Problem, info.Detail = provider.ProblemAppWithoutCLI, dir
		}
		return info
	}
	info.Binary = bin
	outer := ctx // the plan usage ask has a bound of its own (agyusage.go)
	ctx, cancel := context.WithTimeout(ctx, CheckTimeout())
	defer cancel()
	env = append(p.probeEnv(), env...)
	// Here and runs: it answers ACP's initialize, which names its version
	// (工单 #176). An ACP server need not take --version: Antigravity's ends
	// at once on a flag it does not know (工单 #175), one that reads stdin
	// waits until the check gives up. Its --version is read only for a
	// version the handshake did not give, and what it does is no verdict.
	info = p.discoverByHandshake(ctx, info)
	if p.Custom || !info.Available {
		return info
	}
	if p.VersionNotInHandshake {
		info.Version = ""
		if len(pre) > 0 { // run from its desktop app: the app's version
			info.Version = appVersion(pre[0])
		}
	}
	if info.Version == "" {
		if out, problem, _ := provider.Probe(ctx, env, bin, append(pre, "--version")...); problem == provider.ProblemNone {
			info.Version = versionRE.FindString(string(out))
		}
	}
	// ACP has no way to ask for the login state before a session: not
	// confirmed (工单 #112, #108's rule for every agent), never a guess. A
	// session that runs a turn says it is signed in, one that fails "not
	// logged in" that it is not (the machine keeps what they showed).
	info.LoginUnconfirmed = true
	if p.Name() == "antigravity" {
		// Its settings name how it signs in: configured -> signed in, emptied
		// -> signed out (never resurrected by stale agent_signin cache, 工单
		// #111), absent/unreadable/corrupt -> unconfirmed: a session decides
		// (工单 #180 / #108).
		switch antigravityAuthState(env) {
		case antigravityAuthConfigured:
			info.LoggedIn, info.LoginUnconfirmed = true, false
		case antigravityAuthUnconfigured:
			info.LoggedIn, info.LoginUnconfirmed = false, false
		case antigravityAuthUnconfirmed:
			info.LoggedIn, info.LoginUnconfirmed = false, true
		}
		info.Modes, info.Own.Mode = slices.Clone(antigravityModes), antigravityDefaultMode
		// Its models start it a second time: a bound of their own, not
		// what the handshake left of the check's (工单 #201).
		mctx, mcancel := context.WithTimeout(outer, CheckTimeout())
		p.discoverModels(mctx, bin, pre, env)
		mcancel()
		// Its plan usage, when the check asks it on purpose and it is signed
		// in (工单 #185).
		if provider.AsksUsage(outer) && provider.IsOnPurpose(outer) && info.LoggedIn {
			info.PlanUsage = p.antigravityUsage(outer, info.Version, bin, pre, env)
		}
	}
	if p.DSHPresets { // known before any session
		dump, err := dumpDSH(ctx, env, append([]string{bin}, p.args(bin, pre)...))
		if err == nil {
			if ps, _ := parseDSHPresets(dump, env); ps != nil {
				info.Modes, info.Own.Mode = ps.modes, ps.own
			}
		}
		// Its models too, before its first session here (工单 #166).
		o, at, why := p.dshOffers(ctx, bin, pre, env, dump)
		info.ModelsProbe = why
		if o != nil {
			info.Models, info.Own.Model, info.Own.Effort, info.ModelsAt = o.Models, o.Own.Model, o.Own.Effort, at
			info.SomeEfforts = slices.ContainsFunc(o.Models, func(m provider.Model) bool { return len(m.Efforts) > 0 })
		}
	}
	if p.Name() == "kimi" && len(info.Models) == 0 {
		if models, defModel := discoverKimiModels(); len(models) > 0 {
			info.Models = models
			if defModel != "" {
				info.Own.Model = defModel
			}
		}
	}
	return info
}

// withPath sets PATH so node-based CLIs find `node` (version probes run
// outside a session environment).
func withPath(env []string, path string) []string {
	if path == "" {
		return env
	}
	return append(shellenv.Without(env, "PATH"), "PATH="+path)
}

func (p *Provider) Start(ctx context.Context, spec provider.StartSpec) (provider.Session, error) {
	var native *Native
	if p.Native != nil {
		var err error
		if native, err = p.Native(ctx, spec); err != nil {
			return nil, provider.Fail(sessionv1.FailureKind_FAILURE_KIND_START_FAILED, fmt.Sprintf("%s: %v", p.Name(), err))
		}
	}
	// DSH's own process: its preset and providers are set as it starts.
	own := p.DSHPresets && native == nil
	bin, pre, env := p.command()
	if native != nil {
		bin, env = native.Command[0], nil
	}
	if bin == "" {
		return nil, errors.New(p.Command + " not found")
	}
	if env != nil || p.Env != nil {
		if spec.Env == nil {
			spec.Env = os.Environ()
		}
		spec.Env = append(append(slices.Clip(spec.Env), env...), p.Env...)
	}
	args := p.args(bin, pre)
	if native != nil {
		args = native.Command[1:]
	}
	// DSH's configuration, as dsh composes it: read when its presets or the
	// desktop profile's providers need it.
	var dump []byte
	var dumpErr error
	var desktop *yaml.Node
	if own {
		desktop = dshDesktopProviders(spec.Env)
		if spec.ResumeRef == "" || desktop != nil {
			dump, dumpErr = dumpDSH(ctx, spec.Env, append([]string{bin}, args...))
		}
	}
	// The DSH desktop app's providers (工单 #129), for new and resumed
	// sessions alike: a session resumed on one of their models needs them.
	if dump != nil && desktop != nil {
		if more, file, err := dshProviderArgs(dump, desktop, spec.TempDir); err == nil && file != "" {
			defer os.Remove(file) // read as the process starts, before it answers
			args = append(args, more...)
		}
	}
	// DSH's presets: a new session's is chosen as its process starts.
	var presets *dshPresets
	startMode := spec.Mode
	if own && spec.ResumeRef == "" {
		err := dumpErr
		if err == nil {
			presets, err = parseDSHPresets(dump, spec.Env)
		}
		if err != nil && spec.Mode != "" {
			return nil, provider.Fail(sessionv1.FailureKind_FAILURE_KIND_START_FAILED, fmt.Sprintf("%s: mode %q: %v", p.Name(), spec.Mode, err))
		}
		if presets != nil {
			// None chosen: its own default, named all the same (工单 #280: a
			// session started with none exited as it started, where the same
			// preset named ran).
			startMode = cmp.Or(spec.Mode, presets.own)
			more, file, err := dshPresetArgs(presets, startMode, spec.TempDir)
			if err != nil {
				return nil, provider.Fail(sessionv1.FailureKind_FAILURE_KIND_INVALID_REQUEST, fmt.Sprintf("%s: mode %q: %v", p.Name(), startMode, err))
			}
			defer os.Remove(file) // read as the process starts, before it answers
			args = append(args, more...)
			spec.Mode = "" // not set over ACP
		}
	}
	// The mode Aide's own gate enforces, changed while it runs (工单 #170).
	origGate := spec.Gate
	var live *atomic.Value
	if p.Name() == "antigravity" {
		live = &atomic.Value{}
		if !antigravityValidMode(spec.Mode) {
			return nil, provider.Fail(sessionv1.FailureKind_FAILURE_KIND_INVALID_REQUEST,
				fmt.Sprintf("%s: mode %q: not offered by the agent (available: read-only, workspace-write, danger-full-access)", p.Name(), spec.Mode))
		}
		live.Store(cmp.Or(spec.Mode, antigravityDefaultMode))
		spec.Gate = antigravityLiveGate(func() string { return live.Load().(string) }, spec.WorkDir, spec.Gate)
		spec.Mode = "" // enforced through Aide's gate while wire mode stays "default"
	}
	proc, err := provider.StartProc(ctx, bin, args, cmp.Or(p.Dir, spec.WorkDir), spec.Env)
	if err != nil {
		return nil, err
	}
	s := &session{name: p.Name(), proc: proc, events: make(chan provider.Event, 256), pending: map[int64]func(rpcResult){},
		gate: spec.Gate, origGate: origGate, workDir: spec.WorkDir, startMode: startMode, ctx: ctx,
		known: map[string]*toolCall{}, calls: map[string]provider.Decision{}, finished: map[string]bool{},
		sessionAllowed: map[string]bool{}, perms: map[string]pendingPerm{},
		liveMode: live, fixedMode: own, native: native != nil, dsh: p.DSHPresets, ephemeral: spec.Ephemeral, env: spec.Env,
		bgPollDur: bgPoll, wakeQuietDur: wakeQuiet, bgLingerDur: bgLinger}
	s.SetAutoAllow(spec.ACPAutoAllow)
	s.compact.since = time.Now().UnixMilli()
	if p.Name() == "antigravity" {
		key := modelContext(bin, spec.Env)
		scope := spec.ModelScope
		if scope == "" {
			scope = "workspace:" + modelHash(spec.WorkDir)
		}
		s.catalog = func(data json.RawMessage, initial bool) {
			p.observeModels(key, scope, "acp_session", data, initial)
		}
	}
	go s.read()
	fail := func(err error) (provider.Session, error) {
		proc.Stop(time.Second)
		if p.Name() == "antigravity" && provider.FailureOf(err, sessionv1.FailureKind_FAILURE_KIND_UNKNOWN).Kind == sessionv1.FailureKind_FAILURE_KIND_AUTH {
			err = provider.Fail(sessionv1.FailureKind_FAILURE_KIND_AUTH, err.Error()+"; run `aide agent login antigravity` on this machine to sign in")
		}
		return nil, fmt.Errorf("%s: %w", p.Name(), err)
	}
	// No limit of its own: node-based agents can take a while to boot and
	// load their config, longer on a busy machine. ctx ends it (an
	// interrupt, or the session's start limit).
	init, err := p.initializeSession(ctx, s)
	if err != nil {
		return fail(fmt.Errorf("initialize: %w", classified(err, sessionv1.FailureKind_FAILURE_KIND_START_FAILED)))
	}
	s.images = init.AgentCapabilities.PromptCapabilities.Image
	s.audio = init.AgentCapabilities.PromptCapabilities.Audio
	s.closes = hasCap(init.AgentCapabilities.SessionCapabilities.Close)
	if m := authMethod(p.Auth, init.AuthMethods); m != "" {
		if _, err := s.call(ctx, "authenticate", map[string]any{"methodId": m}); err != nil {
			return fail(provider.Fail(sessionv1.FailureKind_FAILURE_KIND_AUTH, fmt.Sprintf("authenticate (%s): %v; run `%s` once as this user to log in", m, err, p.Command)))
		}
	}
	// The session/new, /fork, /resume or /load result (it says the session's
	// configuration).
	var res json.RawMessage
	var forkNative bool
	servers := []any{}
	for _, m := range spec.MCPServers {
		env := []any{}
		for k, v := range m.Env {
			env = append(env, map[string]any{"name": k, "value": v})
		}
		servers = append(servers, map[string]any{"name": m.Name, "command": m.Command, "args": m.Args, "env": env})
	}
	params := map[string]any{"cwd": spec.WorkDir, "mcpServers": servers}
	if native != nil {
		params["_meta"] = map[string]any{"aide": map[string]string{"title": spec.Title, "workspaceTitle": native.WorkspaceTitle}}
	}
	caps := init.AgentCapabilities
	switch {
	case spec.ResumeRef == "":
		if spec.ForkRef != "" && hasCap(caps.SessionCapabilities.Fork) {
			forkParams := map[string]any{"sessionId": spec.ForkRef, "cwd": spec.WorkDir, "mcpServers": servers}
			if forkRes, forkErr := s.call(ctx, "session/fork", forkParams); forkErr == nil {
				var r struct {
					SessionID string `json:"sessionId"`
				}
				json.Unmarshal(forkRes, &r)
				if r.SessionID != "" {
					res = forkRes
					s.sessionID = r.SessionID
					forkNative = true
				}
			}
		}
		if !forkNative {
			res, err = s.call(ctx, "session/new", params)
			if err != nil {
				return fail(fmt.Errorf("session/new: %w", classified(err, sessionv1.FailureKind_FAILURE_KIND_START_FAILED)))
			}
			var r struct {
				SessionID string `json:"sessionId"`
			}
			json.Unmarshal(res, &r)
			if r.SessionID == "" {
				return fail(errors.New("session/new returned no session id"))
			}
			s.sessionID = r.SessionID
		}
	case len(caps.SessionCapabilities.Resume) > 0 && string(caps.SessionCapabilities.Resume) != "null":
		params["sessionId"] = spec.ResumeRef
		if res, err = s.call(ctx, "session/resume", params); err != nil {
			return fail(fmt.Errorf("session/resume: %w", resumeError(err)))
		}
		s.sessionID = spec.ResumeRef
	case caps.LoadSession:
		// session/load replays the conversation as session/update
		// notifications before it answers; they are not new events.
		params["sessionId"] = spec.ResumeRef
		s.replaying.Store(true)
		res, err = s.call(ctx, "session/load", params)
		s.replaying.Store(false)
		if err != nil {
			return fail(fmt.Errorf("session/load: %w", resumeError(err)))
		}
		s.sessionID = spec.ResumeRef
	default:
		return fail(provider.Fail(sessionv1.FailureKind_FAILURE_KIND_RESUME_REJECTED, "the agent cannot resume sessions"))
	}
	if p.Name() == "antigravity" {
		// A saved auto-edit/YOLO mode must not bypass Aide's gate, including
		// when resuming a session whose mode was changed in another client.
		if _, err := s.call(ctx, "session/set_mode", map[string]any{"sessionId": s.sessionID, "modeId": "default"}); err != nil {
			return fail(fmt.Errorf("set permission mode: %w", err))
		}
	}
	var cfg sessionConfig
	json.Unmarshal(res, &cfg)
	var offers *provider.Offers
	if spec.ResumeRef == "" {
		offers = cfg.offers()
		if presets != nil {
			offers.Modes, offers.Own.Mode = presets.modes, presets.own
		} else if p.Name() == "antigravity" {
			offers.Modes, offers.Own.Mode = slices.Clone(antigravityModes), antigravityDefaultMode
		}
	} else if p.DSHPresets && cfg.option("mode") == nil && cfg.Modes == nil {
		spec.Mode = "" // a resumed DSH session keeps its own preset
	}
	if err := s.configure(ctx, &cfg, spec); err != nil {
		return fail(err)
	}
	s.cfgMu.Lock()
	s.cfg = &cfg
	s.cfgMu.Unlock()
	if offers != nil {
		cfg.addEfforts(offers) // those of the model chosen, too
		p.refineCapabilities(cfg.option("thought_level") != nil, len(offers.Modes) > 0)
	}
	s.emit(provider.Event{Kind: provider.EventRef, Ref: s.sessionID, Model: cfg.model(), Effort: cfg.effort(), Offers: offers, ForkNative: forkNative})
	// The prompt's write waits for the agent to read it, which takes no
	// ctx: an ended ctx stops the agent, which ends the write (工单 #239,
	// P-01's kind).
	stop := context.AfterFunc(ctx, func() { proc.Stop(time.Second) })
	if !spec.Standby {
		err = s.Send(ctx, provider.Input{Text: spec.Prompt, Images: spec.Images, Files: spec.Files})
	}
	if !stop() {
		return fail(ctx.Err())
	}
	if err != nil {
		return fail(err)
	}
	return s, nil
}

// protocolVersion is the ACP protocol version Aide speaks: 1, the only one
// whose messages it handles (审计 F: no v2 is claimed).
const protocolVersion = 1

// initializeParamsFor builds ACP initialize request parameters for protocol
// version v, Aide naming itself client (clientName).
func initializeParamsFor(protoVer uint32, client string) map[string]any {
	return map[string]any{
		"protocolVersion": protoVer,
		"clientCapabilities": map[string]any{
			"fs":       map[string]any{"readTextFile": false, "writeTextFile": false},
			"terminal": false,
			// Questions as forms (elicitation/create); agents without it
			// turn their ask-the-user tools off.
			"elicitation": map[string]any{"form": map[string]any{}},
		},
		"clientInfo": map[string]any{"name": client, "version": "0.1.0"},
	}
}

var initializeParams = initializeParamsFor(protocolVersion, aideClientName)

// aideClientName is what Aide calls itself to an ACP agent (initialize's
// clientInfo.name).
const aideClientName = "aide"

// ClientNames are the other names the owner may have Aide give an agent,
// by agent (工单 #187): Antigravity's server offers its models other than
// Gemini only to the clients it lists by name, T3 Code's among them; the
// owner may have Aide connect to it as T3 Code, as T3 Code itself does.
var ClientNames = map[string][]string{"antigravity": {"t3-code"}}

// clientName is what Aide calls itself to the agent: aideClientName, or
// the name the owner set (SetClientName).
func (p *Provider) clientName() string {
	if v, _ := p.client.Load().(string); v != "" {
		return v
	}
	return aideClientName
}

// SetClientName sets what Aide calls itself to the agent from its next
// process on ("" Aide's own name): one of ClientNames[agent]. The models it
// found as the other name are forgotten, so the next check asks again.
func (p *Provider) SetClientName(name string) error {
	if name != "" && !slices.Contains(ClientNames[p.Name()], name) {
		return fmt.Errorf("%s takes no client name %q", p.Name(), name)
	}
	if p.clientName() == cmp.Or(name, aideClientName) {
		return nil
	}
	p.client.Store(name)
	p.modelsMu.Lock()
	p.catalogs = nil
	p.modelsMu.Unlock()
	p.greeted.mu.Lock()
	p.greeted.file, p.greeted.g = "", nil
	p.greeted.mu.Unlock()
	return nil
}

type acpInitResult struct {
	ProtocolVersion uint32 `json:"protocolVersion"`
	AgentInfo       struct {
		Name    string `json:"name"`
		Title   string `json:"title"`
		Version string `json:"version"`
	} `json:"agentInfo"`
	AgentCapabilities struct {
		LoadSession        bool `json:"loadSession"`
		PromptCapabilities struct {
			Image bool `json:"image"`
			Audio bool `json:"audio"`
		} `json:"promptCapabilities"`
		SessionCapabilities struct {
			Resume json.RawMessage `json:"resume"`
			Close  json.RawMessage `json:"close"`
			Fork   json.RawMessage `json:"fork"`
			List   json.RawMessage `json:"list"`
		} `json:"sessionCapabilities"`
		Auth struct {
			Logout json.RawMessage `json:"logout"`
		} `json:"auth"`
	} `json:"agentCapabilities"`
	AuthMethods []struct {
		ID string `json:"id"`
	} `json:"authMethods"`
}

func hasCap(raw json.RawMessage) bool {
	trimmed := strings.TrimSpace(string(raw))
	return trimmed != "" && trimmed != "null" && trimmed != "false"
}

// toCapabilities is what Aide can do with the agent, as initialize says:
// a model is chosen (and changed between turns) through the session's model
// option or session/set_model, one it does not offer failing the start;
// reasoning efforts and modes only once a session's configuration shows
// them (refineCapabilities); native session/fork when advertised (#206).
func (r acpInitResult) toCapabilities() provider.Capabilities {
	caps := r.AgentCapabilities
	return provider.Capabilities{
		SelectModel:          true,
		SwitchModelInSession: true,
		SelectEffort:         false,
		SelectMode:           false,
		LoginInAide:          false, // ACP credentials stay managed by the agent itself (#108/#110).
		Usage:                false,
		Fork:                 hasCap(caps.SessionCapabilities.Fork),
		Rollback:             true,  // Aide's worktree rollback, a fresh conversation after (审计 F).
		Steer:                false, // a prompt per turn (session.Steer)
		Resume:               caps.LoadSession || hasCap(caps.SessionCapabilities.Resume),
		Images:               caps.PromptCapabilities.Image,
		Audio:                caps.PromptCapabilities.Audio,
		Relogin:              hasCap(caps.Auth.Logout), // its sign-out, to sign in afresh (工单 #238)
	}
}

// initializeSession negotiates the ACP protocol version as the spec says:
// Aide asks for the one it speaks (1); an agent that answers another one
// speaks a protocol Aide does not, and the connection is not used.
func (p *Provider) initializeSession(ctx context.Context, s *session) (acpInitResult, error) {
	res, err := s.call(ctx, "initialize", initializeParamsFor(protocolVersion, p.clientName()))
	if err != nil {
		return acpInitResult{}, err
	}
	var init acpInitResult
	if err := json.Unmarshal(res, &init); err != nil {
		return acpInitResult{}, errors.New("its answer is not an ACP initialize result")
	}
	switch init.ProtocolVersion {
	case 0: // not said: taken as the one asked for
		init.ProtocolVersion = protocolVersion
	case protocolVersion:
	default:
		return acpInitResult{}, provider.Fail(sessionv1.FailureKind_FAILURE_KIND_START_FAILED,
			fmt.Sprintf("the agent speaks ACP protocol version %d, and Aide only version %d; update Aide, or use a version of the agent that speaks version %d", init.ProtocolVersion, protocolVersion, protocolVersion))
	}
	p.recordHandshake(init.ProtocolVersion, init.toCapabilities())
	return init, nil
}

// sessionConfig is what an ACP session says of its configuration
// (session/new, /resume, /load and session/set_config_option results): its
// config options and, from agents that predate them, its modes and models.
type sessionConfig struct {
	ConfigOptions []configOption `json:"configOptions"`
	Modes         *struct {
		CurrentModeID  string `json:"currentModeId"`
		AvailableModes []struct {
			ID   string `json:"id"`
			Name string `json:"name"`
		} `json:"availableModes"`
	} `json:"modes"`
	Models *struct {
		CurrentModelID  string `json:"currentModelId"`
		AvailableModels []struct {
			ModelID string `json:"modelId"`
			Name    string `json:"name"`
		} `json:"availableModels"`
	} `json:"models"`
}

// clone is c with what set changes in it copied, to change apart from
// its readers.
func (c *sessionConfig) clone() *sessionConfig {
	n := *c
	n.ConfigOptions = slices.Clone(c.ConfigOptions)
	if c.Modes != nil {
		m := *c.Modes
		n.Modes = &m
	}
	if c.Models != nil {
		m := *c.Models
		n.Models = &m
	}
	return &n
}

type configOption struct {
	ID           string          `json:"id"`
	Category     string          `json:"category"`
	CurrentValue json.RawMessage `json:"currentValue"`
	Options      []choice        `json:"options"`
}

type choice struct {
	Value   string   `json:"value"`
	Name    string   `json:"name"`
	GroupID string   `json:"group"`
	Options []choice `json:"options"` // a group of choices; Name (or GroupID) is the group's
	Group   string   `json:"-"`       // the group it is in (choices)
}

// option is the session's config option of a category ("model",
// "thought_level", "mode"), or with that id; nil when it has none.
func (c *sessionConfig) option(category string) *configOption {
	for i, o := range c.ConfigOptions {
		if o.Category == category || o.ID == category {
			return &c.ConfigOptions[i]
		}
	}
	return nil
}

// modelOptions are the session's config options of the model category: an
// agent may offer its models in more than one (工单 #98 补充: all of them
// are its models, not only the first's).
func (c *sessionConfig) modelOptions() []*configOption {
	var out []*configOption
	for i, o := range c.ConfigOptions {
		if o.Category == "model" || o.ID == "model" || o.ID == "llm" || o.ID == "custom_llm" {
			out = append(out, &c.ConfigOptions[i])
		}
	}
	return out
}

// choices are the option's values, each with the group it is in.
func (o *configOption) choices() []choice {
	var out []choice
	var walk func(cs []choice, group string)
	walk = func(cs []choice, group string) {
		for _, c := range cs {
			if len(c.Options) > 0 {
				walk(c.Options, firstNonEmpty(c.Name, c.GroupID))
				continue
			}
			out = append(out, choice{Value: c.Value, Name: firstNonEmpty(c.Name, c.Value), Group: group})
		}
	}
	walk(o.Options, "")
	return out
}

// label is a choice as a list names it: "name (group)".
func (x choice) label() string {
	if x.Group == "" {
		return x.Name
	}
	return x.Name + " (" + x.Group + ")"
}

func (o *configOption) current() string {
	var v string
	json.Unmarshal(o.CurrentValue, &v)
	return v
}

// model is the model the session runs ("" when it does not say).
func (c *sessionConfig) model() string {
	if ms := c.modelOptions(); len(ms) > 0 {
		for _, o := range ms {
			if v := o.current(); v != "" {
				return v
			}
		}
		return ""
	}
	if c.Models != nil {
		return c.Models.CurrentModelID
	}
	return ""
}

// effort is the session's reasoning effort ("" when it does not say).
func (c *sessionConfig) effort() string {
	if o := c.option("thought_level"); o != nil {
		return o.current()
	}
	return ""
}

// offers is what the session offers to choose from, and what it runs with
// unless told.
func (c *sessionConfig) offers() *provider.Offers {
	o := &provider.Offers{Own: provider.Settings{Model: c.model(), Effort: c.effort()}}
	if ms := c.modelOptions(); len(ms) > 0 {
		var all []choice
		for _, m := range ms {
			all = append(all, m.choices()...)
		}
		o.Models = sameModelsOnce(all, o.Own.Model)
	} else if c.Models != nil {
		for _, x := range c.Models.AvailableModels {
			o.Models = append(o.Models, provider.Model{ID: x.ModelID, Name: x.Name})
		}
	}
	if m := c.option("mode"); m != nil {
		o.Own.Mode = m.current()
		for _, x := range m.choices() {
			o.Modes = append(o.Modes, provider.Mode{ID: x.Value, Name: x.label()})
		}
	} else if c.Modes != nil {
		o.Own.Mode = c.Modes.CurrentModeID
		for _, x := range c.Modes.AvailableModes {
			o.Modes = append(o.Modes, provider.Mode{ID: x.ID, Name: x.Name})
		}
	}
	c.addEfforts(o)
	return o
}

// addEfforts gives the model the session runs its reasoning efforts: an
// agent offers those of the current model only. An empty value (the
// agent's own default) is no effort to name.
func (c *sessionConfig) addEfforts(o *provider.Offers) {
	c.addEffortsFor(o, c.model())
}

func (c *sessionConfig) addEffortsFor(o *provider.Offers, modelID string) {
	if modelID == "" {
		return
	}
	t := c.option("thought_level")
	if t == nil {
		return
	}
	var efforts []string
	for _, x := range t.choices() {
		if x.Value != "" {
			efforts = append(efforts, x.Value)
		}
	}
	for i := range o.Models {
		if o.Models[i].ID == modelID {
			o.Models[i].Efforts = efforts
		}
	}
}

// configure selects the session's model, reasoning effort and mode, each
// through its config option when the session offers one, else (model and
// mode) through session/set_model or session/set_mode. One the agent does
// not offer fails the start: running on another silently is worse.
func (s *session) configure(ctx context.Context, c *sessionConfig, spec provider.StartSpec) error {
	for _, x := range []struct {
		category, name, value, method, param string
		kind                                 sessionv1.FailureKind
	}{
		{"model", "model", spec.Model, "session/set_model", "modelId", sessionv1.FailureKind_FAILURE_KIND_MODEL_UNAVAILABLE},
		{"thought_level", "reasoning effort", spec.Effort, "", "", sessionv1.FailureKind_FAILURE_KIND_INVALID_REQUEST},
		{"mode", "mode", spec.Mode, "session/set_mode", "modeId", sessionv1.FailureKind_FAILURE_KIND_INVALID_REQUEST},
	} {
		if x.value == "" {
			continue
		}
		if err := s.set(ctx, c, x.category, x.value, x.method, x.param); err != nil {
			return provider.Fail(x.kind, fmt.Sprintf("%s %q: %v", x.name, x.value, err))
		}
	}
	return nil
}

// set sets one of the session's settings; c then says what it runs with.
func (s *session) set(ctx context.Context, c *sessionConfig, category, value, method, param string) error {
	o := c.option(category)
	var values []string
	if category == "model" { // the option that offers it, of all its model options
		for _, m := range c.modelOptions() {
			for _, x := range m.choices() {
				if x.Value == value {
					o = m
				}
			}
		}
	}
	if o == nil {
		if method == "" {
			return errors.New("the agent offers no choice of it")
		}
		if _, err := s.call(ctx, method, map[string]any{"sessionId": s.sessionID, param: value}); err != nil {
			return err
		}
		if category == "model" && c.Models != nil {
			c.Models.CurrentModelID = value
		} else if category == "mode" && c.Modes != nil {
			c.Modes.CurrentModeID = value
		}
		return nil
	}
	options := []*configOption{o}
	if category == "model" {
		options = c.modelOptions()
	}
	for _, m := range options {
		for _, x := range m.choices() {
			if x.Value != "" { // the agent's own default
				values = append(values, x.Value)
			}
		}
	}
	if !contains(values, value) {
		return fmt.Errorf("not offered by the agent (available: %s)", strings.Join(values, ", "))
	}
	res, err := s.call(ctx, "session/set_config_option", map[string]any{"sessionId": s.sessionID, "configId": o.ID, "value": value})
	if err != nil {
		return err
	}
	// The result is every option as it now is (one may depend on another).
	var now sessionConfig
	if json.Unmarshal(res, &now) == nil && len(now.ConfigOptions) > 0 {
		c.ConfigOptions = now.ConfigOptions
	} else {
		o.CurrentValue, _ = json.Marshal(value)
	}
	return nil
}

func authMethod(want []string, offered []struct {
	ID string `json:"id"`
}) string {
	for _, w := range want {
		for _, o := range offered {
			if o.ID == w {
				return w
			}
		}
	}
	return ""
}

// rpcError is a JSON-RPC error from the agent.
type rpcError struct {
	Code    int
	Message string
	Data    json.RawMessage
}

func (e *rpcError) Error() string { return fmt.Sprintf("%s (code %d)", e.Message, e.Code) }

// ACP error codes (agentclientprotocol.com/protocol/schema#errorcode).
const (
	codeAuthRequired     = -32000
	codeResourceNotFound = -32002
	codeQuotaExceeded    = -32003
	codeInternal         = -32603 // JSON-RPC's own
)

// classified gives an agent error its failure kind: auth_required and
// quota exceeded by code, otherwise by text, else fallback.
func classified(err error, fallback sessionv1.FailureKind) error {
	var re *rpcError
	if errors.As(err, &re) && re.Code == codeAuthRequired {
		return provider.Fail(sessionv1.FailureKind_FAILURE_KIND_AUTH, err.Error())
	}
	if errors.As(err, &re) && re.Code == codeQuotaExceeded {
		return &provider.FailureError{Failure: provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_QUOTA, Message: err.Error(), RetryAfter: quotaResetIn(re.Data)}}
	}
	f := provider.FailureOf(err, fallback)
	return &provider.FailureError{Failure: *f}
}

// quotaResetIn is how long until a refused quota resets, as the data of
// ACP's -32003 (Quota exceeded) says it: resetsAt, RFC 3339 — what
// claude-agent-acp and codex-acp (the registry's 0.118.1 and 2.16.1) give:
// when the exceeded meter that resets last does (工单 #292). 0 when it
// names none, or one past.
func quotaResetIn(data json.RawMessage) time.Duration {
	var d struct {
		ResetsAt string `json:"resetsAt"`
	}
	if json.Unmarshal(data, &d) != nil || d.ResetsAt == "" {
		return 0
	}
	at, err := time.Parse(time.RFC3339, d.ResetsAt)
	if err != nil {
		return 0
	}
	if in := at.Sub(timeNow()); in > 0 {
		return (in + time.Second - 1).Truncate(time.Second) // whole seconds, not before it
	}
	return 0
}

// resumeError classifies a session/load or session/resume error: only a
// not-found code or wording counts as a refused resume (a timeout, a
// login or an unreachable MCP server does not).
func resumeError(err error) error {
	var re *rpcError
	if errors.As(err, &re) && (re.Code == codeResourceNotFound || provider.IsResumeRejected(re.Message)) {
		return provider.Fail(sessionv1.FailureKind_FAILURE_KIND_RESUME_REJECTED, err.Error())
	}
	return classified(err, sessionv1.FailureKind_FAILURE_KIND_START_FAILED)
}

type rpcResult struct {
	result json.RawMessage
	err    error
}

type permOption struct {
	OptionID string `json:"optionId"`
	Kind     string `json:"kind"`
}

type pendingPerm struct {
	reqID       json.RawMessage
	options     []permOption
	tc          toolCall
	act         provider.ToolAction
	sessionKey  string
	destructive bool
}

type session struct {
	name string
	// ephemeral, env: a one-off turn (工单 #222) Antigravity is made to
	// forget as it closes, in the folder env names.
	ephemeral bool
	env       []string
	proc      *provider.Proc
	events    chan provider.Event
	gate      provider.Gate
	origGate  provider.Gate
	workDir   string
	startMode string
	ctx       context.Context
	sessionID string
	catalog   func(json.RawMessage, bool)
	// images, audio: the agent takes image or audio content blocks
	// (promptCapabilities); closes, session/close (sessionCapabilities.close).
	images    bool
	audio     bool
	closes    bool
	replaying atomic.Bool
	// liveMode: the mode Aide's own gate enforces (Antigravity), changed
	// while it runs; fixedMode: the agent's mode is set as its process
	// starts (DSH's presets). cfg: what the session said of its options,
	// for a mode changed over ACP (工单 #170).
	liveMode  *atomic.Value
	fixedMode bool
	// native: the DSH Host in DSH Desktop runs it (Native); waking: the turn
	// under way is one begun there.
	native    bool
	waking    atomic.Bool
	autoAllow atomic.Value // string: "", "once", "session"
	// dsh: DeepSeek Harness, whose process's first turn is sent again once
	// if it failed for a key DSH had not loaded yet (dshkeys.go); sent:
	// turns sent in this process; firstPrompt: the first one's request.
	// stopMu orders Interrupt against that sending again: interrupted is set
	// by Interrupt until the next Send, and a stopped turn is not sent again.
	dsh         bool
	sent        int
	firstPrompt map[string]any
	stopMu      sync.Mutex
	interrupted bool
	cfgMu       sync.Mutex
	cfg         *sessionConfig
	setMu       sync.Mutex // one SetMode at a time
	// The events emitted and not handed to the reader of events yet
	// (forward), whether read ended, and whether events is closed;
	// closeChMu guards closeCh so Close can unblock a full s.events send.
	qmu       sync.Mutex
	queue     []provider.Event
	qwake     chan struct{}
	qended    bool
	closed    bool
	closeChMu sync.Mutex
	closing   bool
	closeCh   chan struct{}

	mu      sync.Mutex
	nextID  int64
	pending map[int64]func(rpcResult)
	// Per-turn timestamps for TTFT and streaming duration (工单 #208 / #214).
	promptSentAt  time.Time
	firstOutputAt time.Time
	// ctxWindow: how large the agent says its context is, the latest
	// usage_update's size (工单 #287); 0 until one says.
	ctxWindow uint64
	// compact: DSH's compactions, found in its log (dshcompact.go).
	compact dshCompact
	// The current turn: streamed message text not yet emitted, and the
	// last complete message (the turn's result).
	msg  strings.Builder
	last string
	// turnCalls, turnTool: the tool calls the current turn made, and the
	// last one's title: where a turn its backend broke off had got to
	// (工单 #201, backendFailure).
	turnCalls int
	turnTool  string
	// onUpdate, when set, sees every session/update as it came (the plan
	// usage ask's, agyusage.go).
	onUpdate func(params json.RawMessage)
	// held: the message so far may be a failure banner still coming
	// (banner.go): its drafts are held back until it is not, or the turn ends.
	held bool
	// Tool calls seen this session: what is known so far (agents announce
	// a call before filling in its input), the gate's decision, and
	// whether the result was reported.
	known    map[string]*toolCall
	calls    map[string]provider.Decision
	callSigs map[string]string
	finished map[string]bool
	// asked: calls the agent asked permission for; overran: denied calls
	// it ran anyway (reported once).
	asked   map[string]bool
	overran map[string]bool
	// Scoped auto-allow session memory and pending owner permission questions
	// in workspace-write mode (工单 #210).
	sessionAllowed map[string]bool
	perms          map[string]pendingPerm
	permSeq        int64
	// forms are elicitation requests waiting for an answer.
	forms map[string]form
	// prompting: a turn (session/prompt) is in progress. Outside one the
	// agent may go on by itself (Antigravity, when a background task ends):
	// what it says is shown once it pauses (wake); woke is when it last did
	// (unix nanoseconds).
	prompting atomic.Bool
	wake      *time.Timer
	woke      atomic.Int64

	// Calls running in the background (background.go), by call id; where
	// Antigravity leaves its messages of them, those read, and whether
	// they are being followed.
	bgMu         sync.Mutex
	bg           map[string]*bgTask
	bgMessages   string
	bgSeen       map[string]bool
	bgPolling    bool
	bgRunning    atomic.Bool
	bgPollDur    time.Duration
	wakeQuietDur time.Duration
	bgLingerDur  time.Duration
}

// SetAutoAllow updates the session's ACPAutoAllow scope mid-session (工单 #210).
func (s *session) SetAutoAllow(scope string) {
	norm := strings.ToLower(strings.TrimSpace(scope))
	if norm == "off" {
		norm = ""
	}
	s.autoAllow.Store(norm)
	if norm != "session" {
		s.mu.Lock()
		clear(s.sessionAllowed)
		s.mu.Unlock()
	}
}

func (s *session) autoAllowScope() string {
	v, _ := s.autoAllow.Load().(string)
	return v
}

func (s *session) currentMode() string {
	if s.liveMode != nil {
		v, _ := s.liveMode.Load().(string)
		return v
	}
	s.cfgMu.Lock()
	var m string
	if s.cfg != nil {
		if opt := s.cfg.option("mode"); opt != nil {
			m = opt.current()
		} else if s.cfg.Modes != nil {
			m = s.cfg.Modes.CurrentModeID
		}
	}
	s.cfgMu.Unlock()
	if m != "" {
		return m
	}
	return s.startMode
}

func (s *session) isAutoAllowWorkspaceWrite() bool {
	scope := s.autoAllowScope()
	if scope != "once" && scope != "session" {
		return false
	}
	mode := s.currentMode()
	if mode == provider.PresetReadOnly || mode == provider.PresetFullAccess {
		return false
	}
	return mode == provider.PresetWorkspaceWrite || (mode == "" && s.liveMode == nil)
}

func (s *session) isSessionAllowed(key string) bool {
	if key == "" || s.autoAllowScope() != "session" {
		return false
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.sessionAllowed[key]
}

// form is a pending elicitation: its request id and fields in order.
type form struct {
	reqID  json.RawMessage
	fields []formField
}

type formField struct {
	name, typ string
	multi     bool
	values    map[string]any // option label -> value
}

// elicit turns a form elicitation into a question (URL mode is not
// offered, so not taken).
func (s *session) elicit(id json.RawMessage, params json.RawMessage) error {
	var p struct {
		Mode            string `json:"mode"`
		Message         string `json:"message"`
		RequestedSchema struct {
			Properties json.RawMessage `json:"properties"`
			Required   []string        `json:"required"`
		} `json:"requestedSchema"`
	}
	if err := json.Unmarshal(params, &p); err != nil {
		return err
	}
	if p.Mode != "" && p.Mode != "form" {
		return fmt.Errorf("elicitation mode %q is not supported", p.Mode)
	}
	names, props, err := orderedObject(p.RequestedSchema.Properties)
	if err != nil || len(names) == 0 {
		return errors.New("the form has no fields")
	}
	q := &provider.Question{ID: "form:" + string(id)}
	f := form{reqID: id}
	for i, name := range names {
		var sc struct {
			Type        string `json:"type"`
			Title       string `json:"title"`
			Description string `json:"description"`
			Enum        []any  `json:"enum"`
			OneOf       []struct {
				Const any    `json:"const"`
				Title string `json:"title"`
			} `json:"oneOf"`
			Items struct {
				Enum  []any `json:"enum"`
				AnyOf []struct {
					Const any    `json:"const"`
					Title string `json:"title"`
				} `json:"anyOf"`
			} `json:"items"`
		}
		json.Unmarshal(props[name], &sc)
		it := provider.QuestionItem{ID: name, Header: firstNonEmpty(sc.Title, name), Text: firstNonEmpty(sc.Description, sc.Title, name)}
		if i == 0 && p.Message != "" {
			it.Text = strings.TrimSpace(p.Message + "\n" + sc.Description)
		}
		ff := formField{name: name, typ: sc.Type, values: map[string]any{}}
		add := func(label string, v any) {
			if label == "" {
				label = fmt.Sprint(v)
			}
			it.Options = append(it.Options, provider.Option{Label: label})
			ff.values[label] = v
		}
		switch {
		case sc.Type == "array":
			ff.multi, it.MultiSelect = true, true
			for _, e := range sc.Items.Enum {
				add("", e)
			}
			for _, o := range sc.Items.AnyOf {
				add(o.Title, o.Const)
			}
		case sc.Type == "boolean":
			add("Yes", true)
			add("No", false)
		default:
			for _, e := range sc.Enum {
				add("", e)
			}
			for _, o := range sc.OneOf {
				add(o.Title, o.Const)
			}
		}
		it.AllowOther = len(it.Options) == 0
		it.Optional = !slices.Contains(p.RequestedSchema.Required, name)
		q.Items = append(q.Items, it)
		f.fields = append(f.fields, ff)
	}
	s.mu.Lock()
	if s.forms == nil {
		s.forms = map[string]form{}
	}
	s.forms[q.ID] = f
	s.mu.Unlock()
	s.emit(provider.Event{Kind: provider.EventQuestion, Question: q})
	return nil
}

// Answer resolves a pending owner permission question or fills in an
// elicitation form (accept/decline).
func (s *session) Answer(ctx context.Context, id string, r provider.Reply) error {
	s.mu.Lock()
	perm, isPerm := s.perms[id]
	if isPerm {
		delete(s.perms, id)
		s.mu.Unlock()
		return s.answerPermission(perm, r)
	}
	f, ok := s.forms[id]
	delete(s.forms, id)
	s.mu.Unlock()
	if !ok {
		return errors.New("no such question")
	}
	result := map[string]any{"action": "decline"}
	if !r.Declined {
		content := map[string]any{}
		for _, a := range r.Answers {
			for _, ff := range f.fields {
				if ff.name == a.ItemID {
					content[ff.name] = ff.value(a)
				}
			}
		}
		result = map[string]any{"action": "accept", "content": content}
	}
	return s.write(map[string]any{"jsonrpc": "2.0", "id": f.reqID, "result": result})
}

func (s *session) answerPermission(perm pendingPerm, r provider.Reply) error {
	allow := false
	remember := false
	reason := "denied by owner"
	allowSession := s.autoAllowScope() == "session"
	if !r.Declined {
		for _, a := range r.Answers {
			txt := strings.TrimSpace(a.Text)
			switch {
			case (slices.Contains(a.Selected, PermAllowSession) || txt == PermAllowSession) && allowSession && !perm.destructive && perm.sessionKey != "":
				allow = true
				remember = true
				reason = "owner-allow-session:" + perm.sessionKey
			case slices.Contains(a.Selected, PermAllowOnce) || txt == PermAllowOnce:
				allow = true
				reason = "owner-allow"
			case slices.Contains(a.Selected, PermDeny) || txt == PermDeny:
				allow = false
				remember = false
				reason = "denied by owner"
			}
		}
	}
	if allow && !hasPermOption(perm.options, true) {
		d := provider.Decision{Allow: false, Reason: "no allow_once option offered"}
		s.recordDecision(perm.tc, perm.act, d)
		_, err := s.replyPermission(perm.reqID, perm.options, true)
		return err
	}
	if allow && remember {
		s.mu.Lock()
		if s.sessionAllowed == nil {
			s.sessionAllowed = map[string]bool{}
		}
		s.sessionAllowed[perm.sessionKey] = true
		s.mu.Unlock()
	}
	s.recordDecision(perm.tc, perm.act, provider.Decision{Allow: allow, Reason: reason})
	_, err := s.replyPermission(perm.reqID, perm.options, allow)
	return err
}

func (s *session) cancelPendingPerms(reason string, sendWire bool) {
	s.mu.Lock()
	if len(s.perms) == 0 {
		s.mu.Unlock()
		return
	}
	pending := make([]pendingPerm, 0, len(s.perms))
	for k, v := range s.perms {
		pending = append(pending, v)
		delete(s.perms, k)
	}
	s.mu.Unlock()
	for _, perm := range pending {
		s.recordDecision(perm.tc, perm.act, provider.Decision{Allow: false, Reason: reason})
		if sendWire {
			if hasPermOption(perm.options, false) {
				s.replyPermission(perm.reqID, perm.options, false)
			} else {
				s.write(map[string]any{"jsonrpc": "2.0", "id": perm.reqID, "result": map[string]any{"outcome": map[string]any{"outcome": "cancelled"}}})
			}
		}
	}
}

// value is an answer in the field's schema type.
func (ff formField) value(a provider.Answer) any {
	if ff.multi {
		out := []any{}
		for _, l := range a.Selected {
			out = append(out, ff.values[l])
		}
		return out
	}
	if len(a.Selected) > 0 {
		return ff.values[a.Selected[0]]
	}
	t := strings.TrimSpace(a.Text)
	switch ff.typ {
	case "integer":
		if n, err := strconv.ParseInt(t, 10, 64); err == nil {
			return n
		}
	case "number":
		if n, err := strconv.ParseFloat(t, 64); err == nil {
			return n
		}
	}
	return t
}

// orderedObject decodes a JSON object keeping its keys' order.
func orderedObject(raw json.RawMessage) ([]string, map[string]json.RawMessage, error) {
	dec := json.NewDecoder(bytes.NewReader(raw))
	if t, err := dec.Token(); err != nil || t != json.Delim('{') {
		return nil, nil, errors.New("not an object")
	}
	var names []string
	vals := map[string]json.RawMessage{}
	for dec.More() {
		t, err := dec.Token()
		if err != nil {
			return nil, nil, err
		}
		k, _ := t.(string)
		var v json.RawMessage
		if err := dec.Decode(&v); err != nil {
			return nil, nil, err
		}
		names = append(names, k)
		vals[k] = v
	}
	return names, vals, nil
}

func (s *session) Events() <-chan provider.Event { return s.events }
func (s *session) Done() <-chan struct{}         { return s.proc.Done() }
func (s *session) Err() error                    { return s.proc.Err() }
func (s *session) Pgid() int                     { return s.proc.Pgid() }
func (s *session) LastActivity() time.Time       { return s.proc.LastOutput() }
func (s *session) Diagnose() provider.Diagnosis  { return s.proc.Diagnose() }

func (s *session) stopEventsCh() <-chan struct{} {
	s.closeChMu.Lock()
	if s.closeCh == nil {
		s.closeCh = make(chan struct{})
	}
	ch := s.closeCh
	s.closeChMu.Unlock()
	return ch
}

func (s *session) signalClose() {
	s.closeChMu.Lock()
	if s.closeCh == nil {
		s.closeCh = make(chan struct{})
	}
	if !s.closing {
		s.closing = true
		close(s.closeCh)
	}
	s.closeChMu.Unlock()
}

func (s *session) Close() error {
	s.signalClose()
	s.cancelPendingPerms("session closed", true)
	s.endBackground(s.emit)
	if s.closes && s.sessionID != "" {
		// session/close cancels the turn in progress and has the agent keep
		// what it keeps of the session (DSH flushes it to disk) before its
		// process goes; an agent that does not answer in time is stopped.
		ctx, cancel := context.WithTimeout(context.Background(), closeWait)
		s.call(ctx, "session/close", map[string]any{"sessionId": s.sessionID})
		cancel()
	}
	s.proc.Stop(3 * time.Second)
	if s.ephemeral && s.name == "antigravity" && s.sessionID != "" {
		forgetACPSession(s.env, s.sessionID)
	}
	return nil
}

// closeWait bounds how long Close waits for session/close.
const closeWait = 10 * time.Second

// emit queues e for forward. Reading the agent's output never waits for
// the reader of events: an agent that ended while its reader was behind
// lost the end of its output, dropped once the process ended or left in
// the pipe closed after the drain (工单 #239, P-L03's kind).
func (s *session) emit(e provider.Event) {
	s.qmu.Lock()
	if s.closed {
		s.qmu.Unlock()
		return
	}
	s.queue = append(s.queue, e)
	wake := s.wakeLocked()
	s.qmu.Unlock()
	select {
	case wake <- struct{}{}:
	default:
	}
}

func (s *session) wakeLocked() chan struct{} {
	if s.qwake == nil {
		s.qwake = make(chan struct{}, 1)
	}
	return s.qwake
}

// endQueue says read ended: forward closes events once it handed over
// what is queued.
func (s *session) endQueue() {
	s.qmu.Lock()
	s.qended = true
	wake := s.wakeLocked()
	s.qmu.Unlock()
	select {
	case wake <- struct{}{}:
	default:
	}
}

// forward hands the queued events to the reader of events in order, also
// once the process ended, and closes events once read ended and all were
// handed over. After Close an event that does not fit is dropped: nobody
// reads them.
func (s *session) forward() {
	stopCh := s.stopEventsCh()
	for {
		s.qmu.Lock()
		q, ended, wake := s.queue, s.qended, s.wakeLocked()
		s.queue = nil
		if len(q) == 0 && ended {
			s.closed = true
			close(s.events)
			s.qmu.Unlock()
			return
		}
		s.qmu.Unlock()
		for _, e := range q {
			select {
			case s.events <- e:
				continue
			default:
			}
			select {
			case s.events <- e:
			case <-stopCh:
			}
		}
		if len(q) == 0 {
			<-wake
		}
	}
}

func (s *session) write(v any) error {
	b, err := json.Marshal(v)
	if err != nil {
		return err
	}
	return s.proc.WriteLine(b)
}

// request sends a request; done runs on the reader goroutine with the
// response.
func (s *session) request(method string, params any, done func(rpcResult)) error {
	_, err := s.requestID(method, params, done)
	return err
}

func (s *session) requestID(method string, params any, done func(rpcResult)) (int64, error) {
	s.mu.Lock()
	s.nextID++
	id := s.nextID
	s.pending[id] = done
	s.mu.Unlock()
	if err := s.write(map[string]any{"jsonrpc": "2.0", "id": id, "method": method, "params": params}); err != nil {
		s.mu.Lock()
		delete(s.pending, id)
		s.mu.Unlock()
		return 0, err
	}
	return id, nil
}

func (s *session) call(ctx context.Context, method string, params any) (json.RawMessage, error) {
	ch := make(chan rpcResult, 1)
	id, err := s.requestID(method, params, func(r rpcResult) {
		// Observe responses on the reader, before the next notification. The
		// caller goroutine must not overwrite a newer config_option_update.
		if r.err == nil && s.catalog != nil {
			switch method {
			case "session/new", "session/fork", "session/load", "session/resume", "session/set_config_option":
				s.catalog(r.result, method == "session/new")
			}
		}
		ch <- r
	})
	if err != nil {
		return nil, err
	}
	select {
	case r := <-ch:
		return r.result, r.err
	case <-ctx.Done():
		s.mu.Lock()
		delete(s.pending, id)
		s.mu.Unlock()
		return nil, ctx.Err()
	case <-s.proc.Done():
		s.mu.Lock()
		delete(s.pending, id)
		s.mu.Unlock()
		return nil, fmt.Errorf("exited: %v", s.proc.Err())
	}
}

func (s *session) Send(ctx context.Context, in provider.Input) error {
	s.flush() // what the agent said by itself since its last turn
	s.stopMu.Lock()
	s.interrupted = false
	s.stopMu.Unlock()
	s.mu.Lock()
	s.waking.Store(false)
	s.beginTurnLocked()
	s.prompting.Store(true)
	params := map[string]any{"sessionId": s.sessionID, "prompt": s.prompt(in)}
	if s.sent++; s.sent == 1 {
		s.firstPrompt = params
	}
	s.mu.Unlock()
	err := s.request("session/prompt", params, s.turnDone)
	if err != nil {
		s.prompting.Store(false)
	}
	return err
}

// beginTurnLocked forgets what the last turn left (s.mu held).
func (s *session) beginTurnLocked() {
	if s.wake != nil {
		s.wake.Stop()
	}
	s.msg.Reset()
	s.last = ""
	s.turnCalls, s.turnTool = 0, ""
	// Calls that finished in earlier turns take no more updates: forget
	// them, or a long session keeps every input and output (工单 #239 P-05).
	for id, tc := range s.known {
		if tc.Status == "completed" || tc.Status == "failed" {
			delete(s.known, id)
			delete(s.calls, id)
			delete(s.callSigs, id)
			delete(s.finished, id)
			delete(s.asked, id)
			delete(s.overran, id)
		}
	}
	s.held = false
	s.promptSentAt = time.Now()
	s.firstOutputAt = time.Time{}
}

// hostTurn is _aide/turn: a turn begun in DSH Desktop (the owner went on
// with the session there, or DSH did by itself) started, or ended as a
// session/prompt would.
func (s *session) hostTurn(params json.RawMessage) {
	var p struct {
		State string `json:"state"`
		By    string `json:"by"`
		Error string `json:"error"`
	}
	json.Unmarshal(params, &p)
	switch p.State {
	case "started":
		if !s.prompting.CompareAndSwap(false, true) {
			return // a prompt of Aide's is on its way: its answer ends both
		}
		s.flush()
		s.mu.Lock()
		s.beginTurnLocked()
		s.mu.Unlock()
		s.waking.Store(true)
		s.emit(provider.Event{Kind: provider.EventWake, Text: strings.TrimSuffix("DSH Desktop: "+p.By, ": ")})
	case "ended":
		if !s.waking.CompareAndSwap(true, false) {
			return
		}
		r := rpcResult{result: params}
		if p.Error != "" {
			r.err = &rpcError{Code: codeInternal, Message: p.Error}
		}
		s.turnDone(r)
	}
}

// maxInlineAudio bounds an audio file sent inline (base64, as an image is).
const maxInlineAudio = 3584 << 10

// prompt is a message as ACP content blocks: its text, then each attached
// file. Images go as image blocks and audio as audio blocks to an agent
// that takes them; every other file goes as a resource_link to the saved
// file (every ACP agent takes those), which the text lists by path too.
func (s *session) prompt(in provider.Input) []any {
	text := in.Text
	if !s.images && len(in.Images) > 0 {
		text = strings.ReplaceAll(text, provider.ShownAsImage, "") // it is not shown them
	}
	prompt := []any{map[string]any{"type": "text", "text": text}}
	files := in.Files
	for _, img := range in.Images {
		if !s.images {
			files = append(files, provider.File{Path: img.Path, Name: filepath.Base(img.Path), MediaType: img.MediaType})
			continue
		}
		if b, err := os.ReadFile(img.Path); err == nil {
			prompt = append(prompt, map[string]any{"type": "image", "mimeType": img.MediaType, "data": base64.StdEncoding.EncodeToString(b)})
		}
	}
	for _, f := range files {
		if s.audio && strings.HasPrefix(f.MediaType, "audio/") && f.Size <= maxInlineAudio {
			if b, err := os.ReadFile(f.Path); err == nil {
				prompt = append(prompt, map[string]any{"type": "audio", "mimeType": f.MediaType, "data": base64.StdEncoding.EncodeToString(b)})
				continue
			}
		}
		link := map[string]any{"type": "resource_link", "uri": fileURI(f.Path), "name": f.Name}
		if f.MediaType != "" {
			link["mimeType"] = f.MediaType
		}
		if f.Size > 0 {
			link["size"] = f.Size
		}
		prompt = append(prompt, link)
	}
	return prompt
}

// fileURI is a file:// URI for an absolute path (C:\x is file:///C:/x).
func fileURI(path string) string {
	p := filepath.ToSlash(path)
	if !strings.HasPrefix(p, "/") {
		p = "/" + p
	}
	return (&url.URL{Scheme: "file", Path: p}).String()
}

// Steer is not part of ACP: a session takes one prompt per turn. The DSH
// Host takes it into the turn under way.
func (s *session) Steer(ctx context.Context, in provider.Input) error {
	if !s.native {
		return errors.New(s.name + " (ACP) takes input only between turns")
	}
	_, err := s.call(ctx, "_aide/steer", map[string]any{"sessionId": s.sessionID, "prompt": s.prompt(in)})
	return err
}

// CanSteer: only a session the DSH Host runs (provider.Steerer).
func (s *session) CanSteer() bool { return s.native }

// SetTitle renames the session in DSH Desktop (provider.Titler); another
// ACP agent has no name for it to change.
func (s *session) SetTitle(ctx context.Context, title string) error {
	if !s.native {
		return nil
	}
	_, err := s.call(ctx, "_aide/set_title", map[string]any{"sessionId": s.sessionID, "title": title})
	return err
}

func (s *session) Interrupt(ctx context.Context) error {
	s.stopMu.Lock()
	s.interrupted = true
	s.stopMu.Unlock()
	s.cancelPendingPerms("interrupted", true)
	return s.write(map[string]any{"jsonrpc": "2.0", "method": "session/cancel", "params": map[string]any{"sessionId": s.sessionID}})
}

// turnDone handles the session/prompt response, which ends the turn.
func (s *session) turnDone(r rpcResult) {
	endAt := time.Now()
	s.prompting.Store(false)
	if s.dsh {
		s.dshTurnEnded()
	}
	// A turn that ends on a failure banner fails with it (工单 #182): the
	// banner is not the agent's reply.
	var banner *provider.Failure
	if r.err == nil {
		var stop struct {
			StopReason string `json:"stopReason"`
		}
		json.Unmarshal(r.result, &stop)
		if stop.StopReason == "end_turn" || stop.StopReason == "" {
			s.mu.Lock()
			banner = streamedFailure(s.msg.String())
			if banner == nil && s.name == "antigravity" {
				banner = backendFailure(s.msg.String(), s.last, s.turnCalls, s.turnTool)
			}
			if banner != nil {
				s.msg.Reset()
			}
			s.held = false
			s.mu.Unlock()
		}
	}
	s.flush()
	if banner != nil {
		s.emit(provider.Event{Kind: provider.EventTurnCompleted, IsError: true, Text: banner.Message, Failure: banner})
		return
	}
	s.mu.Lock()
	last := s.last
	promptSentAt := s.promptSentAt
	firstOutputAt := s.firstOutputAt
	ctxWindow := s.ctxWindow
	s.mu.Unlock()
	e := provider.Event{Kind: provider.EventTurnCompleted, Text: last}
	if r.err != nil {
		e.IsError, e.Text = true, r.err.Error()
		e.Failure = provider.FailureOf(classified(r.err, sessionv1.FailureKind_FAILURE_KIND_UNKNOWN), sessionv1.FailureKind_FAILURE_KIND_UNKNOWN)
		if again := s.keyNotLoaded(e.Failure); again != nil {
			s.prompting.Store(true)
			go s.retryForKey(again, e) // asks DSH: not on the reader
			return
		}
		s.emit(e)
		return
	}
	var p struct {
		StopReason string `json:"stopReason"`
		Usage      struct {
			InputTokens       uint64 `json:"inputTokens"`
			OutputTokens      uint64 `json:"outputTokens"`
			CachedReadTokens  uint64 `json:"cachedReadTokens"`
			CachedWriteTokens uint64 `json:"cachedWriteTokens"`
			ThinkingTokens    uint64 `json:"thinkingTokens"`
			ThoughtTokens     uint64 `json:"thoughtTokens"`
		} `json:"usage"`
	}
	json.Unmarshal(r.result, &p)
	totalInput := p.Usage.InputTokens + p.Usage.CachedReadTokens + p.Usage.CachedWriteTokens
	var ttftMs, streamingMs uint64
	if !promptSentAt.IsZero() && !firstOutputAt.IsZero() {
		if d := firstOutputAt.Sub(promptSentAt).Milliseconds(); d > 0 {
			ttftMs = uint64(d)
		}
		if d := endAt.Sub(firstOutputAt).Milliseconds(); d > 0 {
			streamingMs = uint64(d)
		}
	}
	e.Usage = provider.Usage{
		InputTokens:      totalInput,
		OutputTokens:     p.Usage.OutputTokens,
		CacheReadTokens:  p.Usage.CachedReadTokens,
		CacheWriteTokens: p.Usage.CachedWriteTokens,
		ThinkingTokens:   cmp.Or(p.Usage.ThinkingTokens, p.Usage.ThoughtTokens),
		ContextTokens:    totalInput,
		ContextWindow:    ctxWindow,
		TtftMs:           ttftMs,
		StreamingMs:      streamingMs,
	}
	switch p.StopReason {
	case "end_turn", "":
	case "cancelled":
		e.IsError, e.Text = true, "interrupted"
	default: // max_tokens, max_turn_requests, refusal
		e.IsError = true
		e.Text = strings.TrimSpace("stopped (" + p.StopReason + ") " + last)
		kind := sessionv1.FailureKind_FAILURE_KIND_LIMIT_REACHED
		if p.StopReason == "refusal" {
			kind = sessionv1.FailureKind_FAILURE_KIND_REFUSED
		}
		e.Failure = &provider.Failure{Kind: kind, Message: e.Text}
	}
	s.emit(e)
}

// flush emits the streamed message text as one agent message.
func (s *session) flush() {
	s.mu.Lock()
	text := s.msg.String()
	s.msg.Reset()
	s.held = false
	if strings.TrimSpace(text) != "" {
		s.last = text
	}
	s.mu.Unlock()
	if strings.TrimSpace(text) != "" {
		s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: text})
	}
}

type message struct {
	ID     *json.RawMessage `json:"id"`
	Method string           `json:"method"`
	Params json.RawMessage  `json:"params"`
	Result json.RawMessage  `json:"result"`
	Error  *struct {
		Code    int             `json:"code"`
		Message string          `json:"message"`
		Data    json.RawMessage `json:"data"`
	} `json:"error"`
}

func (s *session) read() {
	defer func() {
		s.mu.Lock()
		clear(s.perms)
		s.mu.Unlock()
		// Nothing follows its background tasks now: said before events close
		// (the reader keeps reading them).
		s.endBackground(s.emit)
		s.endQueue()
	}()
	go s.forward()
	s.proc.Lines(func(b []byte) {
		var m message
		if json.Unmarshal(b, &m) != nil {
			return
		}
		switch {
		case m.ID != nil && m.Method == "": // response
			var id int64
			json.Unmarshal(*m.ID, &id)
			s.mu.Lock()
			done := s.pending[id]
			delete(s.pending, id)
			s.mu.Unlock()
			if done != nil {
				r := rpcResult{result: m.Result}
				if m.Error != nil {
					r.err = &rpcError{Code: m.Error.Code, Message: m.Error.Message, Data: m.Error.Data}
				}
				done(r)
			}
		case m.ID != nil:
			s.handleRequest(*m.ID, m.Method, m.Params)
		case m.Method == "session/update":
			if s.onUpdate != nil {
				s.onUpdate(m.Params)
			}
			if !s.replaying.Load() {
				s.handleUpdate(m.Params)
			}
		case m.Method == "_aide/turn" && s.native:
			s.hostTurn(m.Params)
		}
	})
}

// toolCall is an ACP ToolCall (or the fields of a ToolCallUpdate).
type toolCall struct {
	ToolCallID string `json:"toolCallId"`
	Name       string `json:"name"`
	Title      string `json:"title"`
	Kind       string `json:"kind"`
	Status     string `json:"status"`
	Locations  []struct {
		Path string `json:"path"`
	} `json:"locations"`
	RawInput  json.RawMessage `json:"rawInput"`
	RawOutput json.RawMessage `json:"rawOutput"`
	Content   []struct {
		Type    string `json:"type"`
		Path    string `json:"path"`
		Content struct {
			Type string `json:"type"`
			Text string `json:"text"`
		} `json:"content"`
	} `json:"content"`
}

func (s *session) markFirstOutput() {
	if !s.prompting.Load() {
		return
	}
	s.mu.Lock()
	if s.firstOutputAt.IsZero() {
		s.firstOutputAt = time.Now()
	}
	s.mu.Unlock()
}

func (s *session) handleUpdate(params json.RawMessage) {
	var p struct {
		Update struct {
			SessionUpdate string          `json:"sessionUpdate"`
			Content       json.RawMessage `json:"content"`
			ConfigOptions json.RawMessage `json:"configOptions"`
			// usage_update: how large the context is (size) and how full (used).
			Size uint64 `json:"size"`
			Used uint64 `json:"used"`
			toolCall
		} `json:"update"`
	}
	if json.Unmarshal(params, &p) != nil {
		return
	}
	u := p.Update
	if !s.prompting.Load() {
		s.woke.Store(time.Now().UnixNano())
	}
	switch u.SessionUpdate {
	case "usage_update":
		// The window the agent's model really has (DSH: what the owner set for a model of their own), which no
		// catalog may know (工单 #287): kept for the turn's usage.
		if u.Size > 0 {
			s.mu.Lock()
			s.ctxWindow = u.Size
			s.mu.Unlock()
		}
		if s.dsh {
			s.dshUsed(u.Used)
		}
	case "config_option_update":
		if s.catalog != nil {
			s.catalog(paramsForOptions(u.ConfigOptions), false)
		}
	case "agent_thought_chunk":
		s.markFirstOutput()
	case "agent_message_chunk":
		s.markFirstOutput()
		var c struct {
			Type string `json:"type"`
			Text string `json:"text"`
		}
		if json.Unmarshal(u.Content, &c) == nil && c.Type == "text" {
			s.mu.Lock()
			s.msg.WriteString(c.Text)
			if !s.prompting.Load() { // shown once it pauses
				if s.wake != nil {
					s.wake.Stop()
				}
				quiet := s.wakeQuietDur
				if quiet == 0 {
					quiet = wakeQuiet
				}
				s.wake = time.AfterFunc(quiet, s.flush)
			}
			draft := c.Text
			switch {
			case s.prompting.Load() && maybeBanner(s.msg.String()): // a failure banner, maybe: not shown yet
				s.held, draft = true, ""
			case s.held: // it was not: what was held goes out with this
				s.held, draft = false, s.msg.String()
			}
			s.mu.Unlock()
			if draft != "" {
				s.emit(provider.Event{Kind: provider.EventAgentDraft, Text: draft})
			}
		}
	case "tool_call", "tool_call_update":
		s.markFirstOutput()
		// ToolCall.content is an array; agent_message_chunk's is a block.
		json.Unmarshal(u.Content, &u.toolCall.Content)
		s.flush()
		tc := s.merge(u.toolCall)
		// Decide once the call has its input, or at the latest when it runs.
		done := u.Status == "completed" || u.Status == "failed"
		if s.isAutoAllowWorkspaceWrite() {
			// When scoped auto-allow is active in workspace-write mode, wait for
			// session/request_permission before deciding pending calls; decide
			// unasked calls once they actually start or finish.
			if u.Status == "in_progress" || done {
				d, seen := s.getDecision(tc)
				if !seen {
					d = s.decideUnaskedAutoAllow(tc)
				}
				if !d.Allow && (u.Status == "in_progress" || u.Status == "completed") {
					s.unaskedDenied(tc, d)
				}
			}
		} else if hasInput(tc.RawInput) || len(tc.Locations) > 0 || u.Status == "in_progress" || done {
			if d := s.decide(tc); !d.Allow && (u.Status == "in_progress" || u.Status == "completed") {
				s.unaskedDenied(tc, d)
			}
		}
		if done {
			s.result(u.toolCall)
		}
		if u.Status == "completed" {
			s.stopped(tc)
		}
	}
}

// merge folds an update into what is known about its tool call.
func (s *session) merge(u toolCall) toolCall {
	s.mu.Lock()
	defer s.mu.Unlock()
	if u.ToolCallID == "" {
		s.turnCalls++
		if u.Title != "" {
			s.turnTool = u.Title
		}
		return u
	}
	tc := s.known[u.ToolCallID]
	if tc == nil {
		tc = &toolCall{ToolCallID: u.ToolCallID}
		s.known[u.ToolCallID] = tc
		s.turnCalls++
	}
	if u.Name != "" {
		tc.Name = u.Name
	}
	if u.Title != "" {
		tc.Title = u.Title
		s.turnTool = u.Title
	}
	if u.Kind != "" {
		tc.Kind = u.Kind
	}
	if u.Status != "" {
		tc.Status = u.Status
	}
	if len(u.Locations) > 0 {
		tc.Locations = u.Locations
	}
	if hasInput(u.RawInput) {
		tc.RawInput = u.RawInput
	}
	if len(u.Content) > 0 {
		tc.Content = u.Content
	}
	return *tc
}

// hasInput reports whether raw carries a tool input (agents announce calls
// with an empty one).
func hasInput(raw json.RawMessage) bool {
	var m map[string]any
	if json.Unmarshal(raw, &m) == nil {
		return len(m) > 0
	}
	return len(raw) > 0 && string(raw) != "null"
}

// decisionSig fingerprints the security-relevant fields of tc so a cached
// decision from an earlier update is never reused if the classified action,
// command, raw input, or target paths change, while benign post-approval
// title updates or diff entries for already-approved paths preserve the
// recorded decision.
func decisionSig(tc toolCall) string {
	act := Classify(tc)
	rawPaths := actionPaths(act)
	paths := make([]string, 0, len(rawPaths))
	for _, p := range rawPaths {
		if runtime.GOOS == "windows" && !strings.HasPrefix(strings.ToLower(p), "file:") {
			p = strings.ToLower(filepath.Clean(filepath.FromSlash(p)))
		}
		if !slices.Contains(paths, p) {
			paths = append(paths, p)
		}
	}
	slices.Sort(paths)
	var b strings.Builder
	b.WriteString(tc.Kind)
	b.WriteByte(0)
	b.WriteString(tc.Name)
	b.WriteByte(0)
	b.WriteString(string(act.Kind))
	b.WriteByte(0)
	b.WriteString(act.Name)
	b.WriteByte(0)
	b.WriteString(act.Command)
	b.WriteByte(0)
	b.Write(bytes.TrimSpace(tc.RawInput))
	b.WriteByte(1)
	for _, p := range paths {
		b.WriteString(p)
		b.WriteByte(0)
	}
	return b.String()
}

func (s *session) getDecision(tc toolCall) (provider.Decision, bool) {
	if tc.ToolCallID == "" {
		return provider.Decision{}, false
	}
	sig := decisionSig(tc)
	s.mu.Lock()
	defer s.mu.Unlock()
	d, ok := s.calls[tc.ToolCallID]
	if !ok || s.callSigs[tc.ToolCallID] != sig {
		return provider.Decision{}, false
	}
	return d, true
}

func (s *session) recordDecision(tc toolCall, a provider.ToolAction, d provider.Decision) provider.Decision {
	if a.CallID != "" {
		sig := decisionSig(tc)
		s.mu.Lock()
		if prev, seen := s.calls[a.CallID]; seen && s.callSigs[a.CallID] == sig {
			s.mu.Unlock()
			return prev
		}
		if s.calls == nil {
			s.calls = map[string]provider.Decision{}
		}
		if s.callSigs == nil {
			s.callSigs = map[string]string{}
		}
		s.calls[a.CallID] = d
		s.callSigs[a.CallID] = sig
		s.mu.Unlock()
	}
	s.emit(provider.Event{Kind: provider.EventToolCall, CallID: a.CallID, ToolKind: a.Kind, ToolName: a.Name, Summary: a.Summary, Decision: &d})
	return d
}

// decide runs the gate once per tool call (re-evaluating if its action
// signature changes) and reports the call.
func (s *session) decide(tc toolCall) provider.Decision {
	if d, seen := s.getDecision(tc); seen {
		return d
	}
	a := Classify(tc)
	d := provider.Decision{Allow: true}
	if s.gate != nil {
		d = s.gate(s.ctx, a)
	}
	return s.recordDecision(tc, a, d)
}

func (s *session) decideUnaskedAutoAllow(tc toolCall) provider.Decision {
	act := Classify(tc)
	if s.origGate != nil {
		if gd := s.origGate(s.ctx, act); !gd.Allow {
			return s.recordDecision(tc, act, gd)
		}
	}
	destructive := isDestructive(act, tc.Kind, s.workDir)
	cat, readOnlySafe, key := ClassifyAutoAllow(act, tc.Kind, s.workDir)
	if readOnlySafe {
		return s.recordDecision(tc, act, provider.Decision{Allow: true, Reason: "auto-allow:" + cat})
	}
	if !destructive && key != "" && s.isSessionAllowed(key) {
		return s.recordDecision(tc, act, provider.Decision{Allow: true, Reason: "session-allow:" + key})
	}
	return s.recordDecision(tc, act, provider.Decision{
		Allow:  false,
		Reason: "auto-allow: unasked non-whitelisted tool call denied",
	})
}

// unaskedDenied handles a call the gate denied that the agent reports
// running: unless it asked permission (and so was refused, which it then
// ignored too), the denial could not stop it. Say so, rather than leave the
// call shown as blocked, and cancel the turn so it goes no further.
func (s *session) unaskedDenied(tc toolCall, d provider.Decision) {
	s.mu.Lock()
	if s.overran[tc.ToolCallID] {
		s.mu.Unlock()
		return
	}
	if s.overran == nil {
		s.overran = map[string]bool{}
	}
	s.overran[tc.ToolCallID] = true
	asked := s.asked[tc.ToolCallID]
	s.mu.Unlock()
	what := cmp.Or(tc.Title, tc.Kind, tc.ToolCallID)
	text := fmt.Sprintf("Aide denied %q (%s), but the agent ran it without asking permission, so the denial could not stop it; Aide cancelled the turn", what, d.Reason)
	if asked {
		text = fmt.Sprintf("Aide denied %q (%s), but the agent ran it anyway; Aide cancelled the turn", what, d.Reason)
	}
	s.emit(provider.Event{Kind: provider.EventError, Text: text, Failure: &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_UNKNOWN, Message: text}})
	s.Interrupt(s.ctx)
}

func (s *session) result(tc toolCall) {
	s.mu.Lock()
	if s.finished[tc.ToolCallID] {
		s.mu.Unlock()
		return
	}
	s.finished[tc.ToolCallID] = true
	s.mu.Unlock()
	var b strings.Builder
	for _, c := range tc.Content {
		if c.Type == "content" && c.Content.Type == "text" {
			b.WriteString(c.Content.Text)
		} else if c.Type == "diff" {
			b.WriteString("edited " + c.Path + "\n")
		}
	}
	out := b.String()
	if out == "" && len(tc.RawOutput) > 0 && string(tc.RawOutput) != "null" {
		out = rawText(tc.RawOutput)
	}
	if tc.Status == "completed" && s.launched(tc.ToolCallID, out) {
		return
	}
	if out == "" {
		out = tc.Status
	}
	sum, trunc := provider.KeepOutput(out)
	s.emit(provider.Event{Kind: provider.EventToolResult, CallID: tc.ToolCallID, Summary: sum, IsError: tc.Status == "failed", Truncated: trunc})
}

func rawText(raw json.RawMessage) string {
	var str string
	if json.Unmarshal(raw, &str) == nil {
		return str
	}
	var o struct {
		Output         string `json:"output"`
		Stdout         string `json:"stdout"`
		CombinedOutput string `json:"combinedOutput"` // Antigravity terminal result
	}
	if json.Unmarshal(raw, &o) == nil {
		if o.Output+o.Stdout != "" {
			return o.Output + o.Stdout
		}
		if o.CombinedOutput != "" {
			return o.CombinedOutput
		}
	}
	return string(raw)
}

func hasPermOption(options []permOption, allow bool) bool {
	want := "reject_once"
	if allow {
		want = "allow_once"
	}
	for _, o := range options {
		if o.Kind == want {
			return true
		}
	}
	return false
}

func (s *session) replyPermission(id json.RawMessage, options []permOption, allow bool) (bool, error) {
	// Never pick allow_always/reject_always: the agent would remember
	// the choice beyond this session.
	want := "reject_once"
	if allow {
		want = "allow_once"
	}
	reply := map[string]any{"jsonrpc": "2.0", "id": id}
	for _, o := range options {
		if o.Kind == want {
			reply["result"] = map[string]any{"outcome": map[string]any{"outcome": "selected", "optionId": o.OptionID}}
			return true, s.write(reply)
		}
	}
	reply["error"] = map[string]any{"code": -32603, "message": "Aide: no " + want + " option offered"}
	return false, s.write(reply)
}

func (s *session) permission(id json.RawMessage, params json.RawMessage) {
	var p struct {
		ToolCall toolCall     `json:"toolCall"`
		Options  []permOption `json:"options"`
	}
	json.Unmarshal(params, &p)
	if p.ToolCall.ToolCallID != "" {
		s.mu.Lock()
		if s.asked == nil {
			s.asked = map[string]bool{}
		}
		s.asked[p.ToolCall.ToolCallID] = true
		s.mu.Unlock()
	}
	tc := s.merge(p.ToolCall)
	if !s.isAutoAllowWorkspaceWrite() {
		d := s.decide(tc)
		s.replyPermission(id, p.Options, d.Allow)
		return
	}
	if d, seen := s.getDecision(tc); seen {
		s.replyPermission(id, p.Options, d.Allow)
		return
	}
	act := Classify(tc)
	if s.origGate != nil {
		if gd := s.origGate(s.ctx, act); !gd.Allow {
			s.recordDecision(tc, act, gd)
			s.replyPermission(id, p.Options, false)
			return
		}
	}
	destructive := isDestructive(act, tc.Kind, s.workDir)
	cat, readOnlySafe, sessionKey := ClassifyAutoAllow(act, tc.Kind, s.workDir)
	if readOnlySafe {
		if hasPermOption(p.Options, true) {
			s.recordDecision(tc, act, provider.Decision{Allow: true, Reason: "auto-allow:" + cat})
		} else {
			s.recordDecision(tc, act, provider.Decision{Allow: false, Reason: "no allow_once option offered"})
		}
		s.replyPermission(id, p.Options, true)
		return
	}
	if !destructive && sessionKey != "" && s.isSessionAllowed(sessionKey) {
		if hasPermOption(p.Options, true) {
			s.recordDecision(tc, act, provider.Decision{Allow: true, Reason: "session-allow:" + sessionKey})
		} else {
			s.recordDecision(tc, act, provider.Decision{Allow: false, Reason: "no allow_once option offered"})
		}
		s.replyPermission(id, p.Options, true)
		return
	}
	// Non-whitelisted call in workspace-write mode: ask the owner asynchronously
	// without blocking the stdout reader goroutine.
	opts := []provider.Option{
		{Label: PermAllowOnce, Description: "Allow this tool call once"},
	}
	if s.autoAllowScope() == "session" && !destructive && sessionKey != "" {
		opts = append(opts, provider.Option{Label: PermAllowSession, Description: "Allow similar calls in this session"})
	}
	opts = append(opts, provider.Option{Label: PermDeny, Description: "Deny this tool call"})

	what := cmp.Or(act.Summary, tc.Title, string(act.Kind))
	text := fmt.Sprintf("Allow %s?", what)
	if act.Command != "" && !strings.Contains(text, act.Command) {
		text += "\n" + act.Command
	}
	for _, pth := range actionPaths(act) {
		if !strings.Contains(text, pth) {
			text += "\n" + pth
		}
	}
	s.mu.Lock()
	s.permSeq++
	qID := fmt.Sprintf("perm:%d", s.permSeq)
	if s.perms == nil {
		s.perms = map[string]pendingPerm{}
	}
	s.perms[qID] = pendingPerm{
		reqID:       id,
		options:     p.Options,
		tc:          tc,
		act:         act,
		sessionKey:  sessionKey,
		destructive: destructive,
	}
	s.mu.Unlock()
	q := &provider.Question{
		ID: qID,
		Items: []provider.QuestionItem{{
			ID:      "1",
			Header:  "Permission",
			Text:    text,
			Options: opts,
		}},
	}
	s.emit(provider.Event{Kind: provider.EventQuestion, CallID: act.CallID, Question: q})
}

func (s *session) handleRequest(id json.RawMessage, method string, params json.RawMessage) {
	switch method {
	case "session/request_permission":
		s.permission(id, params)
		return
	case "elicitation/create", "session/create_elicitation":
		if err := s.elicit(id, params); err != nil {
			s.write(map[string]any{"jsonrpc": "2.0", "id": id, "error": map[string]any{"code": -32602, "message": "Aide: " + err.Error()}})
		}
		return // answered by Answer
	default:
		// fs/*, terminal/* (not advertised) and vendor extensions.
		s.write(map[string]any{"jsonrpc": "2.0", "id": id, "error": map[string]any{"code": -32601, "message": "method not supported by Aide: " + method}})
	}
}

// Classify maps an ACP tool call to a normalized action.
func Classify(tc toolCall) provider.ToolAction {
	a := provider.ToolAction{CallID: tc.ToolCallID, Name: tc.Kind, Summary: tc.Title, Raw: tc.RawInput}
	if a.Name == "" {
		a.Name = "other"
	}
	for _, l := range tc.Locations {
		a.Paths = append(a.Paths, l.Path)
	}
	for _, c := range tc.Content {
		if c.Type == "diff" && c.Path != "" && !contains(a.Paths, c.Path) {
			a.Paths = append(a.Paths, c.Path)
		}
	}
	// Only match Aide MCP batch tools by explicit tc.Name (never trust
	// human-readable tc.Title, which could spoof a tool into ToolRead/ToolSearch).
	bt := provider.BatchToolName(tc.Name)
	if bt != "" && tc.Kind != "execute" && tc.Kind != "delete" && tc.Kind != "move" && tc.Kind != "fetch" &&
		(tc.Kind != "edit" || bt == "apply_edits") {
		a.Name = bt
		for _, p := range batchToolPaths(bt, tc.RawInput) {
			if !contains(a.Paths, p) {
				a.Paths = append(a.Paths, p)
			}
		}
		if a.Summary == "" || provider.BatchToolName(a.Summary) == bt {
			if t := provider.ToolTitle(bt, tc.RawInput); t != "" {
				a.Summary = t
			}
		}
		switch bt {
		case "batch_search":
			a.Kind = provider.ToolSearch
		case "quick_outline":
			a.Kind = provider.ToolRead
		case "apply_edits":
			if verify := applyEditsVerify(tc.RawInput); verify != "" {
				a.Kind = provider.ToolShell
				a.Command = verify
			} else {
				a.Kind = provider.ToolEdit
			}
		}
		if a.Summary == "" {
			a.Summary = strings.Join(a.Paths, ", ")
		}
		a.Summary, _ = provider.Truncate(a.Summary, 500)
		return a
	}
	switch tc.Kind {
	case "read":
		a.Kind = provider.ToolRead
	case "edit", "delete", "move":
		a.Kind = provider.ToolEdit
	case "search":
		a.Kind = provider.ToolSearch
	case "execute":
		a.Kind = provider.ToolShell
		a.Command = command(tc.RawInput)
		if a.Command == "" {
			a.Command = tc.Title
		}
	case "fetch":
		a.Kind = provider.ToolNetwork
	default:
		a.Kind = provider.ToolOther
	}
	if a.Summary == "" {
		a.Summary = strings.Join(a.Paths, ", ")
	}
	a.Summary, _ = provider.Truncate(a.Summary, 500)
	return a
}

func batchToolPaths(bt string, raw json.RawMessage) []string {
	var in map[string]any
	if len(raw) == 0 || json.Unmarshal(raw, &in) != nil {
		return nil
	}
	rawCwd, _ := in["cwd"].(string)
	rawCwd = strings.TrimSpace(rawCwd)
	var out []string
	add := func(p string) {
		p = strings.TrimSpace(p)
		if p == "" {
			return
		}
		if rawCwd != "" && !filepath.IsAbs(p) && !strings.HasPrefix(p, "/") && !strings.HasPrefix(p, `\`) && !strings.HasPrefix(p, "~") && !hasWindowsDrivePrefix(p) {
			p = rawCwd + string(filepath.Separator) + p
		}
		if !contains(out, p) {
			out = append(out, p)
		}
	}
	switch bt {
	case "apply_edits":
		for _, item := range rawList(in["edits"]) {
			m, ok := item.(map[string]any)
			if !ok {
				continue
			}
			for _, k := range []string{"path", "file_path", "filePath", "file", "TargetFile", "target_file", "source", "destination", "new_path"} {
				if s, ok := m[k].(string); ok && strings.TrimSpace(s) != "" {
					add(s)
				}
			}
		}
	case "quick_outline":
		for _, k := range []string{"paths", "files"} {
			for _, item := range rawList(in[k]) {
				if s, ok := item.(string); ok {
					add(s)
				}
			}
		}
		for _, k := range []string{"path", "file", "file_path", "filePath"} {
			if s, ok := in[k].(string); ok {
				add(s)
			}
		}
	case "batch_search":
		for _, item := range rawList(in["paths"]) {
			if s, ok := item.(string); ok {
				add(s)
			}
		}
		for _, k := range []string{"path", "dir", "directory"} {
			if s, ok := in[k].(string); ok {
				add(s)
			}
		}
		for _, item := range rawList(in["queries"]) {
			if m, ok := item.(map[string]any); ok {
				for _, k := range []string{"path", "dir", "directory"} {
					if s, ok := m[k].(string); ok && strings.TrimSpace(s) != "" {
						add(s)
					}
				}
				for _, pItem := range rawList(m["paths"]) {
					if s, ok := pItem.(string); ok {
						add(s)
					}
				}
			}
		}
		if len(out) == 0 && rawCwd != "" {
			out = append(out, rawCwd)
		}
	}
	return out
}

func applyEditsVerify(raw json.RawMessage) string {
	return provider.ApplyEditsVerify(raw)
}

func command(raw json.RawMessage) string {
	var in struct {
		Command     json.RawMessage `json:"command"`
		CommandLine string          `json:"CommandLine"`  // Antigravity permission request
		ShellLine   string          `json:"command_line"` // Antigravity tool update
	}
	if json.Unmarshal(raw, &in) != nil {
		return ""
	}
	trimmed := bytes.TrimSpace(in.Command)
	if len(trimmed) > 0 && !bytes.Equal(trimmed, []byte("null")) {
		var str string
		if json.Unmarshal(trimmed, &str) == nil && str != "" {
			return str
		}
		var parts []string
		if json.Unmarshal(trimmed, &parts) == nil && len(parts) > 0 {
			return strings.Join(parts, " ")
		}
	}
	return firstNonEmpty(in.CommandLine, in.ShellLine)
}

func contains(xs []string, x string) bool {
	for _, y := range xs {
		if y == x {
			return true
		}
	}
	return false
}

func firstNonEmpty(ss ...string) string {
	for _, s := range ss {
		if s != "" {
			return s
		}
	}
	return ""
}

// SetMode changes the running session's mode (工单 #170): Aide's own gate's
// (Antigravity) at once, its next tool call decided by it; another agent's
// through ACP, as it set it at the start.
func (s *session) SetMode(ctx context.Context, mode string) error {
	if s.liveMode != nil {
		if !antigravityValidMode(mode) {
			return fmt.Errorf("mode %q: not offered by the agent (available: read-only, workspace-write, danger-full-access)", mode)
		}
		s.liveMode.Store(cmp.Or(mode, antigravityDefaultMode))
		return nil
	}
	if s.fixedMode {
		return provider.ErrModeFixed
	}
	return s.setLive(ctx, "mode", mode, "session/set_mode", "modeId")
}

// SetModel changes the running session's model (工单 #296), through its
// model option or session/set_model as configure does at its start: its
// next turn runs on it, in the same conversation; the reasoning efforts
// the session then offers are the model's.
func (s *session) SetModel(ctx context.Context, model string) ([]string, error) {
	if err := s.setLive(ctx, "model", model, "session/set_model", "modelId"); err != nil {
		return nil, err
	}
	s.cfgMu.Lock()
	defer s.cfgMu.Unlock()
	o := &provider.Offers{Models: []provider.Model{{ID: model}}}
	s.cfg.addEffortsFor(o, model)
	return o.Models[0].Efforts, nil
}

// SetEffort changes the running session's reasoning effort (工单 #296),
// through its thought_level option.
func (s *session) SetEffort(ctx context.Context, effort string) error {
	return s.setLive(ctx, "thought_level", effort, "", "")
}

// setLive sets one of a running session's settings: on a copy of its
// configuration, changed apart, not under cfgMu: the reader takes it for a
// tool call or a permission request the agent sends before its answer, and
// only the reader delivers that answer (工单 #239 P-02).
func (s *session) setLive(ctx context.Context, category, value, method, param string) error {
	s.setMu.Lock()
	defer s.setMu.Unlock()
	s.cfgMu.Lock()
	if s.cfg == nil {
		s.cfgMu.Unlock()
		return errors.New("the session is not started yet")
	}
	c := s.cfg.clone()
	s.cfgMu.Unlock()
	if err := s.set(ctx, c, category, value, method, param); err != nil {
		return err
	}
	s.cfgMu.Lock()
	s.cfg = c
	s.cfgMu.Unlock()
	return nil
}

// ModesFixed: DSH's preset is chosen as its process starts and stays, a
// resumed session's too (工单 #170); one DSH Desktop runs takes another.
func (p *Provider) ModesFixed() bool {
	if !p.DSHPresets || p.Native == nil {
		return p.DSHPresets
	}
	native, err := p.Native(context.Background(), provider.StartSpec{})
	return native == nil && err == nil
}
