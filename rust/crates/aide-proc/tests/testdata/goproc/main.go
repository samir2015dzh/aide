// Command goproc answers aide-proc's tests (tests/goproc.rs) as the Go
// packages it ports do: internal/spawn's ExitErr and syscall's wait
// statuses, errnos and signals; internal/shellenv, each case in a process
// of its own with the environment the case gives; pkg/rlimit. A case is a
// JSON line on stdin, its answer a JSON line on stdout.
package main

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"syscall"

	"github.com/samir2015dzh/aide/internal/shellenv"
	"github.com/samir2015dzh/aide/internal/spawn"
	"github.com/samir2015dzh/aide/pkg/rlimit"
)

type testCase struct {
	Fn    string   `json:"fn"`
	WS    uint32   `json:"ws"`
	N     int      `json:"n"`
	Env   []string `json:"env"`
	Names []string `json:"names"`
	Tmp   string   `json:"tmp"`
}

// child is what a case run in a process of its own answers.
const child = "GOPROC_CHILD"

func main() {
	if c := os.Getenv(child); c != "" {
		os.Unsetenv(child)
		var tc testCase
		if err := json.Unmarshal([]byte(c), &tc); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		json.NewEncoder(os.Stdout).Encode(inChild(tc))
		return
	}
	sc := bufio.NewScanner(os.Stdin)
	sc.Buffer(make([]byte, 1<<20), 1<<26)
	enc := json.NewEncoder(os.Stdout)
	for sc.Scan() {
		var tc testCase
		if err := json.Unmarshal(sc.Bytes(), &tc); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		if err := enc.Encode(answer(tc)); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
	}
}

func answer(tc testCase) any {
	switch tc.Fn {
	case "exiterr":
		ws := syscall.WaitStatus(tc.WS)
		out := map[string]any{"exited": ws.Exited(), "signaled": ws.Signaled(), "exitStatus": ws.ExitStatus(),
			"signal": int(ws.Signal()), "err": "", "code": nil}
		if err := spawn.ExitErr(ws); err != nil {
			out["err"] = err.Error()
			var ec interface{ ExitCode() int }
			if errors.As(err, &ec) {
				out["code"] = ec.ExitCode()
			}
		}
		return out
	case "errno":
		return syscall.Errno(tc.N).Error()
	case "signal":
		return syscall.Signal(tc.N).String()
	case "without":
		return shellenv.Without(tc.Env, tc.Names...)
	case "shellenv", "rlimit":
		b, _ := json.Marshal(tc)
		cmd := exec.Command(os.Args[0])
		cmd.Env = append(append([]string{}, tc.Env...), child+"="+string(b))
		cmd.Stderr = os.Stderr
		out, err := cmd.Output()
		if err != nil {
			return map[string]any{"err": err.Error()}
		}
		// Kept as the child wrote it: decoded, a number past 2^53 (macOS's
		// RLIM_INFINITY) would come back as a float.
		if !json.Valid(out) {
			return map[string]any{"err": "not JSON: " + string(out)}
		}
		return json.RawMessage(bytes.TrimSpace(out))
	}
	return map[string]any{"err": "unknown fn " + tc.Fn}
}

func inChild(tc testCase) any {
	if tc.Fn == "rlimit" {
		return rlimit.RaiseNoFile()
	}
	path := shellenv.Path()
	return map[string]any{"path": path, "problem": shellenv.LastProblem(), "environ": shellenv.Environ(),
		"env": shellenv.Env(tc.Tmp), "source": shellenv.Source()}
}
