// Command goservice makes the Go end of aide-sys's tests/goservice.rs: a
// program built from internal/service's own functions that write the
// service's texts (the launchd job, the systemd unit, the Task Scheduler
// task, what Task Scheduler says of the task), which answers the test's
// cases with them.
//
// Those functions are the package's own, and the Windows ones build only
// for Windows, so they are taken from its source as they are, with the
// standard library's syscall.EscapeArg (exec_windows.go) and
// internal/legacy, into a module of their own in the directory given:
//
//	go run ./rust/crates/aide-sys/tests/testdata/goservice <repo> <dir>
//	cd <dir> && go build -o <bin> .
package main

import (
	"bytes"
	"fmt"
	"go/ast"
	"go/build"
	"go/format"
	"go/parser"
	"go/token"
	"os"
	"path/filepath"
	"regexp"
	"strings"
)

// wanted are the declarations taken from each file, by name (a method by
// its own).
var wanted = []struct {
	file  string
	names []string
}{
	{"internal/service/service.go", []string{"newLabel", "xmlEscape"}},
	{"internal/service/service_unix.go", []string{"label", "plistFor", "exists", "plistText", "unitText", "delegateLine", "plistArgs", "unitArgs", "systemdQuote"}},
	{"internal/service/service_windows.go", []string{"taskXML", "utf16File", "fromUTF16", "taskState", "parseTaskState", "willStart", "lastRunText"}},
	{"$GOROOT/src/syscall/exec_windows.go", []string{"EscapeArg", "appendEscapeArg"}},
}

const driver = `
// What follows is the test's driver: a case a line, an answer a line.
func main() {
	home := os.Args[1]
	os.Setenv("HOME", home)
	// os.UserHomeDir reads USERPROFILE on Windows, where these Unix
	// texts are still compared.
	os.Setenv("USERPROFILE", home)
	in := bufio.NewScanner(os.Stdin)
	in.Buffer(nil, 1<<20)
	out := json.NewEncoder(os.Stdout)
	for in.Scan() {
		var c struct {
			Fn     string   ` + "`json:\"fn\"`" + `
			In     string   ` + "`json:\"in\"`" + `
			Bin    string   ` + "`json:\"bin\"`" + `
			Data   string   ` + "`json:\"data\"`" + `
			Log    string   ` + "`json:\"log\"`" + `
			Args   []string ` + "`json:\"args\"`" + `
			Legacy bool     ` + "`json:\"legacy\"`" + `
		}
		if err := json.Unmarshal(in.Bytes(), &c); err != nil {
			panic(err)
		}
		old := filepath.Join(home, "Library", "LaunchAgents", legacy.LaunchAgent+".plist")
		os.Remove(old)
		if c.Legacy {
			os.MkdirAll(filepath.Dir(old), 0o755)
			os.WriteFile(old, nil, 0o644)
		}
		var a any
		switch c.Fn {
		case "plist":
			a = plistText(c.Bin, c.Data, c.Log, c.Args)
		case "unit":
			a = unitText(c.Bin, c.Data, c.Args)
		case "quote":
			a = map[string]string{"systemd": systemdQuote(c.In), "escapeArg": EscapeArg(c.In), "xml": xmlEscape(c.In)}
		case "task":
			x := taskXML(c.Bin, c.Args, c.Data)
			a = map[string]string{"xml": x, "file": hex.EncodeToString(utf16File(x)), "back": fromUTF16(utf16File(x))}
		case "utf16":
			b, err := hex.DecodeString(c.In)
			if err != nil {
				panic(err)
			}
			a = fromUTF16(b)
		case "state":
			s := parseTaskState(c.In)
			a = map[string]any{"state": s.state, "program": s.program, "lastResult": s.lastResult, "lastRun": s.lastRun,
				"willStart": s.willStart(), "lastRunText": s.lastRunText()}
		default:
			panic("no case " + c.Fn)
		}
		if err := out.Encode(a); err != nil {
			panic(err)
		}
	}
	if err := in.Err(); err != nil {
		panic(err)
	}
}
`

func main() {
	if len(os.Args) != 3 {
		fmt.Fprintln(os.Stderr, "usage: goservice <repo> <dir>")
		os.Exit(2)
	}
	repo, dir := os.Args[1], os.Args[2]
	var src bytes.Buffer
	src.WriteString("// Made by rust/crates/aide-sys/tests/testdata/goservice from the Go sources it names.\n\npackage main\n\n")
	src.WriteString("import (\n\t\"bufio\"\n\t\"encoding/hex\"\n\t\"encoding/json\"\n\t\"fmt\"\n\t\"os\"\n\t\"path\"\n\t\"path/filepath\"\n\t\"strings\"\n\t\"unicode/utf16\"\n\n\t\"goservicegen/legacy\"\n)\n")
	for _, w := range wanted {
		path := strings.Replace(w.file, "$GOROOT", build.Default.GOROOT, 1)
		if !strings.HasPrefix(w.file, "$GOROOT") {
			path = filepath.Join(repo, w.file)
		}
		decls, err := take(path, w.names)
		if err != nil {
			fail(err)
		}
		if strings.HasSuffix(w.file, "_unix.go") {
			// The Unix texts join paths as a Unix build does, also when
			// this runs on Windows.
			decls = strings.ReplaceAll(decls, "filepath.Join(", "path.Join(")
		}
		fmt.Fprintf(&src, "\n// From %s.\n%s", w.file, decls)
	}
	src.WriteString(driver)
	text := strings.ReplaceAll(src.String(), "syscall.EscapeArg(", "EscapeArg(")
	formatted, err := format.Source([]byte(text))
	if err != nil {
		fail(fmt.Errorf("the program made: %v\n%s", err, text))
	}

	if err := os.MkdirAll(filepath.Join(dir, "legacy"), 0o755); err != nil {
		fail(err)
	}
	mod, err := os.ReadFile(filepath.Join(repo, "go.mod"))
	if err != nil {
		fail(err)
	}
	// A checkout on Windows may end its lines with \r\n.
	goLine := bytes.TrimSpace(regexp.MustCompile(`(?m)^go [0-9.]+\r?$`).Find(mod))
	if len(goLine) == 0 {
		fail(fmt.Errorf("no go line in %s", filepath.Join(repo, "go.mod")))
	}
	write(filepath.Join(dir, "go.mod"), []byte("module goservicegen\n\n"+string(goLine)+"\n"))
	write(filepath.Join(dir, "main.go"), formatted)
	legacyDir := filepath.Join(repo, "internal", "legacy")
	ents, err := os.ReadDir(legacyDir)
	if err != nil {
		fail(err)
	}
	for _, e := range ents {
		if strings.HasSuffix(e.Name(), ".go") && !strings.HasSuffix(e.Name(), "_test.go") {
			b, err := os.ReadFile(filepath.Join(legacyDir, e.Name()))
			if err != nil {
				fail(err)
			}
			write(filepath.Join(dir, "legacy", e.Name()), b)
		}
	}
}

// take prints the top-level declarations of the file at path that declare
// one of names, as they are written there.
func take(path string, names []string) (string, error) {
	fset := token.NewFileSet()
	f, err := parser.ParseFile(fset, path, nil, 0)
	if err != nil {
		return "", err
	}
	want := map[string]bool{}
	for _, n := range names {
		want[n] = true
	}
	found := map[string]bool{}
	var out bytes.Buffer
	for _, d := range f.Decls {
		keep := false
		switch d := d.(type) {
		case *ast.FuncDecl:
			keep = want[d.Name.Name]
			found[d.Name.Name] = found[d.Name.Name] || keep
		case *ast.GenDecl:
			for _, s := range d.Specs {
				switch s := s.(type) {
				case *ast.ValueSpec:
					for _, n := range s.Names {
						if want[n.Name] {
							keep, found[n.Name] = true, true
						}
					}
				case *ast.TypeSpec:
					if want[s.Name.Name] {
						keep, found[s.Name.Name] = true, true
					}
				}
			}
		}
		if keep {
			if err := format.Node(&out, fset, d); err != nil {
				return "", err
			}
			out.WriteString("\n\n")
		}
	}
	for _, n := range names {
		if !found[n] {
			return "", fmt.Errorf("%s declares no %s", path, n)
		}
	}
	return out.String(), nil
}

func write(path string, b []byte) {
	if err := os.WriteFile(path, b, 0o644); err != nil {
		fail(err)
	}
}

func fail(err error) {
	fmt.Fprintln(os.Stderr, "goservice:", err)
	os.Exit(1)
}
