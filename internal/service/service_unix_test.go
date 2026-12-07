//go:build unix

package service

import (
	"os"
	"os/user"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"
)

// The job Install writes and the one the Mac app ships are the same kind, and
// e2e TestDesktopDaemonUnderLoad runs the app's under launchd.
func TestLaunchdJobsAreInteractive(t *testing.T) {
	const want = "<key>ProcessType</key><string>Interactive</string>"
	if text := plistText("/bin/aided", "/data", "/logs", nil); !strings.Contains(text, want) {
		t.Errorf("the job Install writes has no %s:\n%s", want, text)
	}
	app, err := os.ReadFile(filepath.Join("..", "..", "apps", "desktop", "build", "com.aide.app.daemon.plist"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(app), want) {
		t.Errorf("the app's job has no %s:\n%s", want, app)
	}
}

// InstalledFor finds the service by the data directory Install gave it, and
// not by another one that only starts the same.
func TestInstalledFor(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(home, ".config"))
	data := filepath.Join(home, "aide")
	if InstalledFor(data) {
		t.Fatal("found with nothing installed")
	}
	path, text := launchdPlist(), plistText("/bin/aided", data, filepath.Join(data, "logs"), nil)
	if runtime.GOOS == "linux" {
		path, text = systemdUnit(), unitText("/bin/aided", data, nil)
	}
	os.MkdirAll(filepath.Dir(path), 0o755)
	if err := os.WriteFile(path, []byte(text), 0o644); err != nil {
		t.Fatal(err)
	}
	if !InstalledFor(data) {
		t.Fatal("not found for its data directory")
	}
	for _, other := range []string{filepath.Join(data, "machine"), data[:len(data)-1], filepath.Dir(data)} {
		if InstalledFor(other) {
			t.Errorf("found for %s", other)
		}
	}
}

// Install works with systemd 219 (Synology DSM 7): its systemctl has no
// --now, and its user manager no D-Bus, only its own socket.
func TestInstallSystemd219(t *testing.T) {
	if runtime.GOOS != "linux" {
		t.Skip("systemd")
	}
	home, bin, run := t.TempDir(), t.TempDir(), t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(home, ".config"))
	t.Setenv("XDG_RUNTIME_DIR", run)
	t.Setenv("USER", "root")
	t.Setenv("PATH", bin+":"+os.Getenv("PATH"))
	os.MkdirAll(filepath.Join(run, "systemd"), 0o755)
	os.WriteFile(filepath.Join(run, "systemd", "private"), nil, 0o644)
	calls := filepath.Join(home, "calls")
	os.WriteFile(filepath.Join(bin, "loginctl"), []byte("#!/bin/sh\necho Linger=yes\n"), 0o755)
	os.WriteFile(filepath.Join(bin, "systemctl"), []byte(`#!/bin/sh
for a; do [ "$a" = --now ] && { echo "systemctl: unrecognized option '--now'" >&2; exit 1; }; done
echo "$@" >> `+calls+"\n"), 0o755)

	start := time.Now()
	if err := Install("/bin/aided", filepath.Join(home, "aide"), filepath.Join(home, "logs")); err != nil {
		t.Fatal(err)
	}
	if d := time.Since(start); d > 2*time.Second {
		t.Errorf("took %v waiting for a user D-Bus", d)
	}
	b, _ := os.ReadFile(calls)
	if want := "--user daemon-reload\n--user enable aided.service\n--user restart aided.service\n"; string(b) != want {
		t.Errorf("systemctl calls:\n%s\nwant:\n%s", b, want)
	}
}

// A shell without USER (docker exec, cron, cloud-init) still finds that the
// service starts at boot: lingering is asked about by the account's name.
func TestAtBootWithoutUSER(t *testing.T) {
	if runtime.GOOS != "linux" {
		t.Skip("systemd")
	}
	me, err := user.Current()
	if err != nil {
		t.Skip(err)
	}
	bin, run := t.TempDir(), t.TempDir()
	t.Setenv("XDG_RUNTIME_DIR", run)
	t.Setenv("USER", "")
	t.Setenv("PATH", bin+":"+os.Getenv("PATH"))
	os.MkdirAll(filepath.Join(run, "systemd"), 0o755)
	os.WriteFile(filepath.Join(run, "systemd", "private"), nil, 0o644)
	os.WriteFile(filepath.Join(bin, "systemctl"), []byte("#!/bin/sh\nexit 0\n"), 0o755)
	os.WriteFile(filepath.Join(bin, "loginctl"), []byte("#!/bin/sh\n[ \"$2\" = \""+me.Username+"\" ] && echo Linger=yes\n"), 0o755)
	if !AtBoot() {
		t.Fatal("AtBoot is false for a service that is enabled, with lingering on")
	}
}

func TestSystemdUnitQuoting(t *testing.T) {
	if runtime.GOOS != "linux" {
		t.Skip("systemd")
	}
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(home, ".config"))
	data := filepath.Join(home, "my data 100%")
	text := unitText("/opt/my bin/aided", data, nil)
	if !strings.Contains(text, `ExecStart="/opt/my bin/aided" run --data-dir "`+strings.ReplaceAll(data, "%", "%%")+`"`) {
		t.Fatalf("unexpected ExecStart quoting:\n%s", text)
	}
	path := systemdUnit()
	os.MkdirAll(filepath.Dir(path), 0o755)
	if err := os.WriteFile(path, []byte(text), 0o644); err != nil {
		t.Fatal(err)
	}
	if !InstalledFor(data) {
		t.Fatal("InstalledFor did not match quoted dataDir")
	}
	if err := Install("/bin/aided", "/tmp/bad\nExecStartPost=/bin/evil", "/tmp/logs"); err == nil {
		t.Fatal("expected Install to reject newline in dataDir")
	}
}

// Installed again over the running service, with another program or data
// directory, the service runs the new command line: systemctl start leaves
// a running unit as it is (工单 #239 I-L08).
func TestIL08InstallOverRunningService(t *testing.T) {
	if runtime.GOOS != "linux" {
		t.Skip("systemd")
	}
	home, bin, run := t.TempDir(), t.TempDir(), t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(home, ".config"))
	t.Setenv("XDG_RUNTIME_DIR", run)
	t.Setenv("USER", "root")
	t.Setenv("PATH", bin+":"+os.Getenv("PATH"))
	os.MkdirAll(filepath.Join(run, "systemd"), 0o755)
	os.WriteFile(filepath.Join(run, "systemd", "private"), nil, 0o644)
	os.WriteFile(filepath.Join(bin, "loginctl"), []byte("#!/bin/sh\necho Linger=yes\n"), 0o755)
	// A user manager that runs the unit's ExecStart (into running) as
	// systemd does: start leaves a running unit as it is.
	running := filepath.Join(home, "running")
	unit := filepath.Join(home, ".config", "systemd", "user", "aided.service")
	os.WriteFile(filepath.Join(bin, "systemctl"), []byte(`#!/bin/sh
case "$2" in
start) [ -f `+running+` ] || grep ExecStart= `+unit+` > `+running+` ;;
restart) grep ExecStart= `+unit+` > `+running+` ;;
esac
`), 0o755)

	for _, data := range []string{"one", "two"} {
		if err := Install("/bin/aided", filepath.Join(home, data), filepath.Join(home, "logs")); err != nil {
			t.Fatal(err)
		}
		if b, _ := os.ReadFile(running); !strings.Contains(string(b), filepath.Join(home, data)) {
			t.Errorf("installed for %s, runs %s", data, b)
		}
	}
}

// The unit is on disk, whole, before it takes the place of the one before:
// written in place, a power loss soon after could leave it empty, and the
// service would not start at boot (工单 #239, found with I-05).
func TestUnitSyncedBeforeRename(t *testing.T) {
	if runtime.GOOS != "linux" {
		t.Skip("systemd")
	}
	home, bin, run := t.TempDir(), t.TempDir(), t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(home, ".config"))
	t.Setenv("XDG_RUNTIME_DIR", run)
	t.Setenv("USER", "root")
	t.Setenv("PATH", bin+":"+os.Getenv("PATH"))
	os.MkdirAll(filepath.Join(run, "systemd"), 0o755)
	os.WriteFile(filepath.Join(run, "systemd", "private"), nil, 0o644)
	os.WriteFile(filepath.Join(bin, "loginctl"), []byte("#!/bin/sh\necho Linger=yes\n"), 0o755)
	os.WriteFile(filepath.Join(bin, "systemctl"), []byte("#!/bin/sh\n"), 0o755)
	synced := map[string]int64{}
	old := syncFile
	syncFile = func(f *os.File) error {
		if st, err := f.Stat(); err == nil {
			synced[f.Name()] = st.Size()
		}
		return old(f)
	}
	t.Cleanup(func() { syncFile = old })
	if err := Install("/bin/aided", filepath.Join(home, "aide"), filepath.Join(home, "logs")); err != nil {
		t.Fatal(err)
	}
	unit := systemdUnit()
	b, _ := os.ReadFile(unit)
	if n, ok := synced[unit+".tmp"]; !ok || n != int64(len(b)) || len(b) == 0 {
		t.Errorf("the unit synced %v with %d bytes, %d in place", ok, n, len(b))
	}
}

// The unit hands aided its cgroup for the agents' memory guard (工单 #249);
// one an older version installed gets it as that service starts, once, and
// systemd reloads it (it applies from the service's next start). Run by
// hand, aided leaves the unit alone.
func TestUnitDelegatesMemory(t *testing.T) {
	if runtime.GOOS != "linux" {
		t.Skip("systemd")
	}
	home, bin, run := t.TempDir(), t.TempDir(), t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(home, ".config"))
	t.Setenv("XDG_RUNTIME_DIR", run)
	t.Setenv("PATH", bin+":"+os.Getenv("PATH"))
	os.WriteFile(filepath.Join(run, "bus"), nil, 0o644)
	calls := filepath.Join(home, "calls")
	os.WriteFile(filepath.Join(bin, "systemctl"), []byte("#!/bin/sh\necho \"$@\" >> "+calls+"\n"), 0o755)
	data := filepath.Join(home, "aide")
	if text := unitText("/bin/aided", data, nil); !strings.Contains(text, "[Service]\nDelegate=memory\nExecStart=") {
		t.Fatalf("unit:\n%s", text)
	}
	old := strings.Replace(unitText("/bin/aided", data, nil), "Delegate=memory\n", "", 1)
	path := systemdUnit()
	os.MkdirAll(filepath.Dir(path), 0o755)
	os.WriteFile(path, []byte(old), 0o644)

	t.Setenv("INVOCATION_ID", "")
	if added, err := DelegateMemory(data); added || err != nil {
		t.Fatalf("run by hand: %v %v", added, err)
	}
	t.Setenv("INVOCATION_ID", "0123")
	if added, err := DelegateMemory(data); !added || err != nil {
		t.Fatalf("the service: %v %v", added, err)
	}
	if b, _ := os.ReadFile(path); string(b) != unitText("/bin/aided", data, nil) {
		t.Fatalf("unit now:\n%s", b)
	}
	if added, err := DelegateMemory(data); added || err != nil {
		t.Fatalf("again: %v %v", added, err)
	}
	if b, _ := os.ReadFile(calls); string(b) != "--user daemon-reload\n" {
		t.Fatalf("systemctl calls:\n%s", b)
	}
}
