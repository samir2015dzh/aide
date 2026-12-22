package provider

import (
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"testing"
	"time"
)

func TestIsAppItself(t *testing.T) {
	names := []string{"DSH Desktop", "DeepSeek Harness"}
	for _, c := range []struct {
		args []string
		want bool
	}{
		{nil, false},
		{[]string{"/Applications/DSH Desktop.app/Contents/MacOS/DSH Desktop"}, true},
		{[]string{"deepseek harness.EXE", "--updated"}, true},
		{[]string{"DeepSeek Harness.exe", "--type=renderer", "--lang=zh-CN"}, false},
		{[]string{"DeepSeek Harness.exe", `C:\app\resources\app.asar\dsh\lib\bin.js`, "--profile", "acp"}, false}, // Aide's own dsh
		{[]string{"/Applications/DSH Desktop.app/Contents/Frameworks/DSH Desktop Helper.app/Contents/MacOS/DSH Desktop Helper"}, false},
		{[]string{"/usr/bin/vim", "DSH Desktop"}, false},
	} {
		if got := isAppItself(c.args, names); got != c.want {
			t.Errorf("isAppItself(%q) = %v, want %v", c.args, got, c.want)
		}
	}
}

// RunningApp finds an app by its program's name, with when it started; run as
// Node on a script, or gone, it is not the app.
func TestRunningApp(t *testing.T) {
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	const name = "Aide Test App"
	app := filepath.Join(t.TempDir(), name)
	if runtime.GOOS == "windows" {
		app += ".exe"
	}
	src, err := os.Open(exe)
	if err != nil {
		t.Fatal(err)
	}
	dst, err := os.OpenFile(app, os.O_CREATE|os.O_WRONLY, 0o755)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := io.Copy(dst, src); err != nil {
		t.Fatal(err)
	}
	src.Close()
	dst.Close()
	start := func(args ...string) *exec.Cmd {
		t.Helper()
		c := exec.Command(app, args...)
		c.Env = append(os.Environ(), "AIDE_TEST_APP=1")
		if err := c.Start(); err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { c.Process.Kill(); c.Wait() })
		return c
	}
	sure := runtime.GOOS == "windows" || runtime.GOOS == "darwin"
	none := func(when string) {
		t.Helper()
		if at, known := RunningApp(name); !at.IsZero() || known != sure {
			t.Fatalf("%s: started %v, known %v", when, at, known)
		}
	}
	none("not started")
	start(filepath.Join("lib", "bin.js"), "--profile", "acp")
	time.Sleep(200 * time.Millisecond) // past its exec
	none("run as Node on a script")
	began := time.Now()
	c := start()
	time.Sleep(200 * time.Millisecond)
	at, known := RunningApp(name)
	if !known || at.Before(began.Add(-2*time.Second)) || at.After(began.Add(2*time.Second)) {
		t.Fatalf("started %v, known %v; it was started at %v", at, known, began)
	}
	c.Process.Kill()
	c.Wait()
	none("ended")
}
