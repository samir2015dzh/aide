package acp

import (
	"bytes"
	"context"
	"encoding/binary"
	"encoding/json"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"testing"
	"time"
)

// writeAsar writes an asar archive (Electron's format) holding files at
// its root, and a lib folder, as an app's does; unpacked names files kept
// in the folder beside it.
func writeAsar(t *testing.T, path string, files map[string]string, unpacked ...string) {
	t.Helper()
	entries := map[string]any{"lib": map[string]any{"files": map[string]any{"cli.js": map[string]any{"size": 0, "offset": "0"}}}}
	var data bytes.Buffer
	for name, body := range files {
		e := map[string]any{"size": len(body)}
		if slices.Contains(unpacked, name) {
			e["unpacked"] = true
			os.MkdirAll(path+".unpacked", 0o755)
			os.WriteFile(filepath.Join(path+".unpacked", name), []byte(body), 0o644)
		} else {
			e["offset"] = strconv.Itoa(data.Len())
			data.WriteString(body)
		}
		entries[name] = e
	}
	js, _ := json.Marshal(map[string]any{"files": entries})
	le := binary.LittleEndian
	var header bytes.Buffer // a pickle: its payload's size, the string's length, the string, padded to 4
	padded := (len(js) + 3) &^ 3
	binary.Write(&header, le, uint32(4+padded))
	binary.Write(&header, le, uint32(len(js)))
	header.Write(js)
	header.Write(make([]byte, padded-len(js)))
	var out bytes.Buffer
	binary.Write(&out, le, uint32(4))
	binary.Write(&out, le, uint32(header.Len()))
	out.Write(header.Bytes())
	out.Write(data.Bytes())
	os.MkdirAll(filepath.Dir(path), 0o755)
	if err := os.WriteFile(path, out.Bytes(), 0o644); err != nil {
		t.Fatal(err)
	}
}

func writeFile(t *testing.T, path, body string) {
	t.Helper()
	os.MkdirAll(filepath.Dir(path), 0o755)
	if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
}

// 工单 #225: an app's version is its own package.json's, however its code
// is packed (DeepSeek Harness unpacked in resources\app on Windows, in
// app.asar elsewhere, a Mac's under Contents/Resources); the CLI script's
// own package (its node_modules) is not the app.
func TestAppVersion(t *testing.T) {
	const script = "resources/app.asar/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js"
	const pkg = `{"name": "deepseek-harness", "version": "0.2.2-rc.5"}`
	t.Run("unpacked", func(t *testing.T) {
		app := t.TempDir()
		writeFile(t, filepath.Join(app, "resources/app/package.json"), pkg)
		writeFile(t, filepath.Join(app, "resources/app/dsh/node_modules/@deepseek-ai/dsh/package.json"), `{"version": "0.0.1"}`)
		at := filepath.Join(app, "resources/app/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js")
		if v := appVersion(at); v != "0.2.2-rc.5" {
			t.Fatalf("got %q", v)
		}
	})
	t.Run("asar", func(t *testing.T) {
		app := t.TempDir()
		writeAsar(t, filepath.Join(app, "resources/app.asar"), map[string]string{"main.js": "x", "package.json": pkg})
		if v := appVersion(filepath.Join(app, script)); v != "0.2.2-rc.5" {
			t.Fatalf("got %q", v)
		}
		// Its script in app.asar.unpacked: the same app.
		if v := appVersion(filepath.Join(app, "resources/app.asar.unpacked/lib/cli.js")); v != "0.2.2-rc.5" {
			t.Fatalf("from app.asar.unpacked: %q", v)
		}
	})
	t.Run("asar, package.json unpacked", func(t *testing.T) {
		app := t.TempDir()
		writeAsar(t, filepath.Join(app, "resources/app.asar"), map[string]string{"package.json": pkg}, "package.json")
		if v := appVersion(filepath.Join(app, script)); v != "0.2.2-rc.5" {
			t.Fatalf("got %q", v)
		}
	})
	t.Run("a Mac's", func(t *testing.T) {
		app := filepath.Join(t.TempDir(), "DSH Desktop.app")
		writeAsar(t, filepath.Join(app, "Contents/Resources/app.asar"), map[string]string{"package.json": `{"version":"0.2.3"}`})
		if v := appVersion(filepath.Join(app, "Contents/Resources/app.asar.unpacked/lib/desktop-cli.js")); v != "0.2.3" {
			t.Fatalf("got %q", v)
		}
	})
	t.Run("as Electron looks: app before app.asar", func(t *testing.T) {
		app := t.TempDir()
		writeFile(t, filepath.Join(app, "resources/app/package.json"), `{"version":"1.0.0"}`)
		writeAsar(t, filepath.Join(app, "resources/app.asar"), map[string]string{"package.json": `{"version":"2.0.0"}`})
		if v := appVersion(filepath.Join(app, script)); v != "1.0.0" {
			t.Fatalf("got %q", v)
		}
	})
	// None that is a version: none, never a stand-in.
	for name, c := range map[string]struct{ at, pkg string }{
		"not in an app":         {"lib/bin.js", pkg},
		"no version":            {script, `{"name": "deepseek-harness"}`},
		"not a version":         {script, `{"version": "latest"}`},
		"not JSON":              {script, `version: 0.2.2`},
		"a folder of that name": {script, ""},
	} {
		t.Run(name, func(t *testing.T) {
			app := t.TempDir()
			if c.pkg != "" {
				writeAsar(t, filepath.Join(app, "resources/app.asar"), map[string]string{"package.json": c.pkg})
			} else {
				os.MkdirAll(filepath.Join(app, "resources/app.asar/package.json"), 0o755)
			}
			if v := appVersion(filepath.Join(app, c.at)); v != "" {
				t.Fatalf("got %q", v)
			}
		})
	}
	t.Run("not an archive", func(t *testing.T) {
		app := t.TempDir()
		writeFile(t, filepath.Join(app, "resources/app.asar"), "PK\x03\x04 not asar at all")
		if v := appVersion(filepath.Join(app, script)); v != "" {
			t.Fatalf("got %q", v)
		}
	})
}

// DSH's handshake names 0.0.1 whatever DSH's version (工单 #225): the
// version shown is its app's, read again when the app changes; else its
// CLI's --version; else none, never the handshake's.
func TestVersionNotInHandshake(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("the desktop app stands in with a shell script")
	}
	if a := find("deepseek"); !a.VersionNotInHandshake {
		t.Fatal("DSH's handshake version is taken for its own")
	}
	t.Setenv("FAKE_ACP_AGENT_VERSION", "0.0.1")
	// Set here, empty or not: a login shell's environment read while another
	// test set it would bring it back (shellenv.Environ).
	t.Setenv("FAKE_ACP_CLI_VERSION", "")
	t.Setenv("FAKE_ACP_NO_VERSION_FLAG", "")
	a := App{Bundle: "Fake Harness.app", Exec: "Contents/MacOS/Fake Harness", Script: "Contents/Resources/app.asar.unpacked/lib/cli.js"}
	fakeApp(t, a)
	home, _ := os.UserHomeDir()
	asar := filepath.Join(home, "Applications", a.Bundle, "Contents/Resources/app.asar")
	writeAsar(t, asar, map[string]string{"package.json": `{"version":"0.2.2-rc.5"}`})
	p := &Provider{Agent: Agent{Name: "fake", Command: "aide-no-such-agent", Args: []string{"acp"}, Apps: []App{a}, VersionNotInHandshake: true}, PathEnv: t.TempDir()}
	if info := p.Discover(context.Background()); !info.Available || info.Version != "0.2.2-rc.5" {
		t.Fatalf("the app's version: %+v", info)
	}
	// The app updated: the next check says so.
	writeAsar(t, asar, map[string]string{"package.json": `{"version":"0.2.2-rc.10"}`})
	later := time.Now().Add(time.Minute)
	os.Chtimes(asar, later, later)
	if info := p.Discover(context.Background()); info.Version != "0.2.2-rc.10" {
		t.Fatalf("after its update: %+v", info)
	}
	// The app's own unreadable: what its CLI's --version says.
	os.Remove(asar)
	t.Setenv("FAKE_ACP_CLI_VERSION", "0.2.2-rc.9")
	if info := p.Discover(context.Background()); !info.Available || info.Version != "0.2.2-rc.9" {
		t.Fatalf("its CLI's version: %+v", info)
	}
	t.Setenv("FAKE_ACP_NO_VERSION_FLAG", "1")
	if info := p.Discover(context.Background()); !info.Available || info.Version != "" {
		t.Fatalf("none to read: %+v", info)
	}

	// Its CLI on its own, not an app's: its --version, or none.
	t.Setenv("FAKE_ACP_NO_VERSION_FLAG", "")
	cli := &Provider{Agent: Agent{Name: "fake", Command: "fakeacp", VersionNotInHandshake: true}, Binary: fakeBin}
	if info := cli.Discover(context.Background()); !info.Available || info.Version != "0.2.2-rc.9" {
		t.Fatalf("its CLI's version: %+v", info)
	}
	t.Setenv("FAKE_ACP_NO_VERSION_FLAG", "1")
	if info := cli.Discover(context.Background()); !info.Available || info.Version != "" {
		t.Fatalf("none to read: %+v", info)
	}
	// Any other agent's handshake names its own.
	other := &Provider{Agent: Agent{Name: "fake", Command: "fakeacp"}, Binary: fakeBin}
	if info := other.Discover(context.Background()); info.Version != "0.0.1" {
		t.Fatalf("another agent: %+v", info)
	}
}

func find(name string) Agent {
	for _, a := range Agents {
		if a.Name == name {
			return a
		}
	}
	return Agent{}
}
