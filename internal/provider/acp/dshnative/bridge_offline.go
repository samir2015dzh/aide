package dshnative

import (
	"os"
	"path/filepath"
	"time"

	"github.com/samir2015dzh/aide/internal/provider"
)

// Why the plugin does not answer (工单 #307). Installed and silent is not one
// state: DSH Desktop may be closed, or run since before the plugin was put
// in, or run with a plugin that does not come up (one too old for that DSH).
// Restarting DSH Desktop mends only the second, so it is said only on
// evidence of it: a plugin on disk newer than DSH Desktop's process.

// Offline is why a plugin recorded as installed does not answer.
type Offline int

const (
	// OfflineUnknown: whether DSH Desktop runs can't be told here.
	OfflineUnknown Offline = iota
	// OfflineClosed: DSH Desktop does not run. Nothing is wrong with the plugin.
	OfflineClosed
	// OfflineRestart: installed since DSH Desktop started, which loads it
	// when it starts again.
	OfflineRestart
	// OfflineStarting: DSH Desktop started, or the plugin last answered, only
	// a moment ago.
	OfflineStarting
	// OfflineSilent: DSH Desktop runs, started with this plugin installed, and
	// the plugin has not answered for long: it does not come up.
	OfflineSilent
)

const (
	// silentAfter is how long DSH Desktop may run without its plugin
	// answering before the plugin is taken not to come up (AIDE_DSH_SILENT_AFTER,
	// a Go duration, for tests).
	silentAfter = 2 * time.Minute
	// freshInstall: where DSH Desktop's process can't be seen, how long after
	// an install the plugin is taken to wait for a restart.
	freshInstall = 10 * time.Minute
)

// desktopNames are DSH Desktop's program's names (provider/acp's agents.go
// finds the installed app by the same).
var desktopNames = []string{"DSH Desktop", "DeepSeek Harness"}

// DesktopStarted is when the DSH Desktop running now started (the zero time:
// it does not run), and whether that can be told. A test puts its own; one
// that runs aided names a stand-in's program in AIDE_DSH_DESKTOP_APP, so it
// sees neither the computer's own DSH Desktop nor another test's.
var DesktopStarted = func() (started time.Time, known bool) {
	if app := os.Getenv("AIDE_DSH_DESKTOP_APP"); app != "" {
		return provider.RunningApp(app)
	}
	return provider.RunningApp(desktopNames...)
}

// Plugin is the plugin as DSH Desktop's profile has it on disk.
type Plugin struct {
	// Installed: the profile names it, or, where the profile can't be read,
	// it ran there or DSH reported it installed.
	Installed bool
	// Version on disk, "" when it can't be read.
	Version string
	// At is when it was put there; zero when nothing says.
	At time.Time
}

// InstalledPlugin reads the plugin DSH Desktop's profile has.
func InstalledPlugin(home string) Plugin {
	profile := filepath.Join(home, "profiles", "desktop")
	p := Plugin{Installed: BridgeInstalled(home)}
	_, rep := LastInstall(home)
	if !p.Installed && !fileExists(filepath.Join(profile, "package.json")) {
		p.Installed = rep != nil && rep.OK
	}
	if !p.Installed {
		return p
	}
	scope := filepath.Join(profile, "node_modules", "@aide")
	dir := filepath.Join(scope, "dsh-bridge")
	var pkg struct {
		Version string `json:"version"`
	}
	if readJSON(filepath.Join(dir, "package.json"), &pkg) == nil {
		p.Version = pkg.Version
		// When the package manager put it there: its folder (or the link to
		// it) and the one that lists it, not the files in it, which keep the
		// times of the store they come from.
		for _, f := range []string{scope, dir} {
			if st, err := os.Lstat(f); err == nil && st.ModTime().After(p.At) {
				p.At = st.ModTime()
			}
		}
	} else if rep != nil && rep.OK {
		p.At = rep.At
	}
	return p
}

// WhyOffline is why the plugin p, installed, does not answer now. heard is
// when it last did (zero: not since aided started).
func WhyOffline(p Plugin, heard, now time.Time) Offline {
	started, known := DesktopStarted()
	since := started
	if heard.After(since) {
		since = heard
	}
	switch {
	case known && started.IsZero():
		return OfflineClosed
	case known && p.At.After(started):
		return OfflineRestart
	case known && now.Sub(since) < silent():
		return OfflineStarting
	case known:
		return OfflineSilent
	case p.At.After(heard) && now.Sub(p.At) < freshInstall:
		return OfflineRestart
	}
	return OfflineUnknown
}

func silent() time.Duration {
	if d, err := time.ParseDuration(os.Getenv("AIDE_DSH_SILENT_AFTER")); err == nil && d >= 0 {
		return d
	}
	return silentAfter
}

// OfflineError is ErrBridgeNotRunning with why, and what to do about it.
type OfflineError struct{ Why Offline }

func (e *OfflineError) Unwrap() error { return ErrBridgeNotRunning }

func (e *OfflineError) Error() string {
	switch e.Why {
	case OfflineClosed:
		return "DSH Desktop is not running: open it"
	case OfflineRestart:
		return "the Aide plugin was installed after DSH Desktop started: restart DSH Desktop to load it"
	case OfflineStarting:
		return "the Aide plugin in DSH Desktop does not answer yet: DSH Desktop just started, or just let it go; try again in a minute or two"
	case OfflineSilent:
		return "DSH Desktop runs, but its Aide plugin does not come up; it may be too old for this DSH, and restarting does not help: reinstall it (Connect page, or `aided dsh-bridge prepare`), and check it is on in DSH Desktop's Plugins page"
	}
	return ErrBridgeNotRunning.Error() + "; if DSH Desktop is open, reinstall the plugin (Connect page, or `aided dsh-bridge prepare`)"
}
