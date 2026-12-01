// Command world runs, for test/owner.test.ts, a real relay and, when told, real machines (with fake coding agents)
// that log in with the owner's account: the TS owner role is then driven against them as the phone app drives it.
//
// It prints one JSON line {"url","setupCode"} once the relay listens, then reads commands on stdin:
//
//	machine <name> <account> <password>   a machine logs in, gets a project "demo", runs; prints {"machineId","name"}
//	stop <name>                           that machine stops (goes offline)
package main

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/fake"
	"github.com/samir2015dzh/aide/pkg/relay"
)

func must(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, "world:", err)
		os.Exit(1)
	}
}

func gitRepo(dir string) {
	must(os.MkdirAll(dir, 0o755))
	must(os.WriteFile(filepath.Join(dir, "README.md"), []byte("x\n"), 0o644))
	env := append(os.Environ(), "GIT_AUTHOR_NAME=t", "GIT_AUTHOR_EMAIL=t@t", "GIT_COMMITTER_NAME=t", "GIT_COMMITTER_EMAIL=t@t")
	for _, args := range [][]string{{"init", "-q", "-b", "main"}, {"add", "-A"}, {"commit", "-q", "-m", "init"}} {
		cmd := exec.Command("git", args...)
		cmd.Dir, cmd.Env = dir, env
		out, err := cmd.CombinedOutput()
		if err != nil {
			must(fmt.Errorf("git %v: %v %s", args, err, out))
		}
	}
}

func main() {
	tmp, err := os.MkdirTemp("", "owner-ts-world-")
	must(err)
	defer os.RemoveAll(tmp)
	quiet := slog.New(slog.NewTextHandler(io.Discard, nil))
	rs, err := relay.New(relay.Config{DataDir: filepath.Join(tmp, "relay"), Logger: quiet})
	must(err)
	defer rs.Close()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	must(err)
	go http.Serve(ln, rs.Handler())
	code, _ := rs.SetupCode()
	url := "http://" + ln.Addr().String()
	out := json.NewEncoder(os.Stdout)
	must(out.Encode(map[string]string{"url": url, "setupCode": code}))

	running := map[string]context.CancelFunc{}
	in := bufio.NewScanner(os.Stdin)
	for in.Scan() {
		f := strings.Fields(in.Text())
		switch {
		case len(f) == 4 && f[0] == "machine":
			name := f[1]
			ctx, cancel := context.WithCancel(context.Background())
			n, err := machine.Open(machine.Config{DataDir: filepath.Join(tmp, name), Logger: quiet,
				Providers: map[string]provider.Provider{"claude": fake.Provider{}}})
			must(err)
			must(n.LogIn(ctx, url, f[2], f[3], name, io.Discard))
			repo := filepath.Join(tmp, name+"-repo")
			gitRepo(repo)
			_, err = n.ApplyLocal(ctx, &identityv1.AdminCommand{Command: &identityv1.AdminCommand_AddProject{AddProject: &identityv1.AddProject{
				ProjectId: "demo", Path: repo, Workspace: identityv1.Workspace_WORKSPACE_IN_PLACE}}})
			must(err)
			go func() {
				n.Run(ctx)
				n.Close()
			}()
			running[name] = cancel
			must(out.Encode(map[string]string{"machineId": n.MachineID(), "name": name}))
		case len(f) == 2 && f[0] == "stop":
			if cancel := running[f[1]]; cancel != nil {
				cancel()
				delete(running, f[1])
			}
			must(out.Encode(map[string]string{"stopped": f[1]}))
		}
	}
	for _, cancel := range running {
		cancel()
	}
}
