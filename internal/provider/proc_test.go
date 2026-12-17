//go:build unix

package provider

import (
	"context"
	"errors"
	"os"
	"os/exec"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/spawn"
)

func TestRunCommand(t *testing.T) {
	modes := []string{"in-process"}
	if spawn.Supported {
		modes = append(modes, "helper")
	}
	for _, mode := range modes {
		t.Run(mode, func(t *testing.T) {
			if mode == "helper" {
				exe, _ := os.Executable()
				os.Setenv("AIDE_TEST_SPAWN_HELPER", "1")
				h, err := spawn.StartHelper(exe)
				os.Unsetenv("AIDE_TEST_SPAWN_HELPER")
				if err != nil {
					t.Fatal(err)
				}
				UseSpawnHelpers(h)
				defer func() { UseSpawnHelpers(); h.Close() }()
			}
			ctx := context.Background()
			dir := t.TempDir()
			out, errOut, err := RunCommand(ctx, "sh", []string{"-c", "pwd -P; echo $X; echo warn >&2"}, dir, []string{"X=7", "PATH=/usr/bin:/bin"})
			if err != nil || !strings.HasSuffix(strings.Fields(string(out))[0], strings.TrimPrefix(dir, "/private")) || strings.Fields(string(out))[1] != "7" || strings.TrimSpace(string(errOut)) != "warn" {
				t.Fatalf("out=%q err=%q %v", out, errOut, err)
			}
			var exit interface{ ExitCode() int }
			if _, _, err := RunCommand(ctx, "sh", []string{"-c", "exit 4"}, "", nil); !errors.As(err, &exit) || exit.ExitCode() != 4 || !strings.Contains(err.Error(), "exit status 4") {
				t.Fatalf("exit: %v", err)
			}
			tctx, cancel := context.WithTimeout(ctx, 200*time.Millisecond)
			defer cancel()
			start := time.Now()
			if _, _, err := RunCommand(tctx, "sh", []string{"-c", "sleep 30; true"}, "", nil); err == nil || time.Since(start) > 5*time.Second {
				t.Fatalf("timeout: %v after %v", err, time.Since(start))
			}
		})
	}
}

// procModes runs f with each way StartProc can create a process.
func procModes(t *testing.T, f func(t *testing.T)) {
	modes := []string{"exec"}
	if spawn.Supported {
		modes = append(modes, "spawn", "helper")
	}
	for _, mode := range modes {
		t.Run(mode, func(t *testing.T) {
			defer func(v bool) { useSpawn = v }(useSpawn)
			useSpawn = mode != "exec"
			if mode == "helper" {
				exe, _ := os.Executable()
				os.Setenv("AIDE_TEST_SPAWN_HELPER", "1")
				h, err := spawn.StartHelper(exe)
				os.Unsetenv("AIDE_TEST_SPAWN_HELPER")
				if err != nil {
					t.Fatal(err)
				}
				UseSpawnHelpers(h)
				defer func() { UseSpawnHelpers(); h.Close() }()
			}
			f(t)
		})
	}
}

func startSh(t *testing.T, script string) *Proc {
	t.Helper()
	p, err := StartProc(context.Background(), "/bin/sh", []string{"-c", script}, t.TempDir(), []string{"PATH=/usr/bin:/bin"})
	if err != nil {
		t.Fatal(err)
	}
	return p
}

func waitDone(t *testing.T, p *Proc, within time.Duration) {
	t.Helper()
	select {
	case <-p.Done():
	case <-time.After(within):
		t.Fatalf("process not done after %v", within)
	}
}

// Every line written before exit is read, even when the agent exits right
// after writing (closing stdout at exit used to drop the tail).
func TestProcReadsAllOutputBeforeExit(t *testing.T) {
	procModes(t, func(t *testing.T) {
		p := startSh(t, "i=0; while [ $i -lt 3000 ]; do echo line$i; i=$((i+1)); done")
		n := 0
		p.Lines(func([]byte) { n++ })
		waitDone(t, p, 10*time.Second)
		if n != 3000 || p.LastOutput().IsZero() {
			t.Fatalf("read %d lines, last output %v", n, p.LastOutput())
		}
	})
}

// A descendant that escaped the process group and keeps the pipes open
// must not keep the session open past the drain grace.
func TestProcDescendantHoldingPipes(t *testing.T) {
	if _, err := os.Stat("/usr/bin/python3"); err != nil {
		t.Skip("needs python3 for setsid")
	}
	procModes(t, func(t *testing.T) {
		p := startSh(t, `/usr/bin/python3 -c 'import os,time; os.setsid(); time.sleep(30)' & echo started`)
		var got []string
		start := time.Now()
		p.Lines(func(b []byte) { got = append(got, string(b)) })
		waitDone(t, p, 10*time.Second)
		if len(got) != 1 || got[0] != "started" || time.Since(start) > 6*time.Second {
			t.Fatalf("lines %q after %v", got, time.Since(start))
		}
	})
}

// alive: pid runs. A zombie counts as dead: where nothing reaps orphans
// (a sandbox with no init) a killed one stays one (Linux: its /proc stat
// says Z; 工单 #297 条目 46).
func alive(pid int) bool {
	if syscall.Kill(pid, 0) != nil {
		return false
	}
	b, err := os.ReadFile("/proc/" + strconv.Itoa(pid) + "/stat")
	if err != nil {
		return true
	}
	// "pid (comm) state ...": comm may hold ") ", so the last one ends it.
	i := strings.LastIndex(string(b), ") ")
	return i < 0 || !strings.HasPrefix(string(b)[i+2:], "Z")
}

// pidOf reads the first line the process prints (a pid).
func pidOf(t *testing.T, p *Proc) int {
	t.Helper()
	ch := make(chan int, 1)
	go p.Lines(func(b []byte) {
		if n, err := strconv.Atoi(strings.TrimSpace(string(b))); err == nil {
			select {
			case ch <- n:
			default:
			}
		}
	})
	select {
	case n := <-ch:
		return n
	case <-time.After(10 * time.Second):
		t.Fatal("no pid printed")
		return 0
	}
}

// A tool that left the agent's process group (setsid, as agents run their
// tools) dies with the agent, even when the agent is killed first.
func TestEscapedDescendantsDieWithAgent(t *testing.T) {
	if _, err := os.Stat("/usr/bin/python3"); err != nil {
		t.Skip("needs python3 for setsid")
	}
	procModes(t, func(t *testing.T) {
		p := startSh(t, `/usr/bin/python3 -c 'import os,time; os.setsid(); time.sleep(60)' & echo $!; sleep 60`)
		tool := pidOf(t, p)
		bystander := exec.Command("/bin/sleep", "60")
		bystander.Start()
		defer bystander.Process.Kill()
		time.Sleep(trackEvery + 500*time.Millisecond) // the agent ran for a while
		syscall.Kill(p.Pgid(), syscall.SIGKILL)       // the agent crashes (not its group)
		waitDone(t, p, 10*time.Second)
		if alive(tool) {
			syscall.Kill(tool, syscall.SIGKILL)
			t.Fatal("the agent's tool outlived it")
		}
		if !alive(bystander.Process.Pid) {
			t.Fatal("an unrelated process was killed")
		}
	})
}

// A silent agent says what it is doing: the programs under it, newest
// first with their arguments, and the end of its stderr, credentials
// redacted.
func TestDiagnose(t *testing.T) {
	procModes(t, func(t *testing.T) {
		p := startSh(t, `echo "starting" >&2; /bin/sleep 61 & sleep 0.3; /bin/sh -c '/bin/sleep 62; :' & sleep 0.3
echo "waiting for the keychain, api_key=abcd1234efgh5678" >&2; echo ready; wait`)
		defer p.Stop(time.Second)
		ready := make(chan struct{})
		go p.Lines(func(b []byte) {
			if string(b) == "ready" {
				close(ready)
			}
		})
		select {
		case <-ready:
		case <-time.After(10 * time.Second):
			t.Fatal("not ready")
		}
		// Stderr comes on a pipe of its own: "ready" says nothing of it.
		d := p.Diagnose()
		for deadline := time.Now().Add(10 * time.Second); !strings.Contains(d.Stderr, "keychain") && time.Now().Before(deadline); d = p.Diagnose() {
			time.Sleep(10 * time.Millisecond)
		}
		want := []string{"sleep 62", "sh -c /bin/sleep 62; :", "sleep 61"}
		if strings.Join(d.Running, "\n") != strings.Join(want, "\n") {
			t.Fatalf("running %q", d.Running)
		}
		if d.Stderr != "starting | waiting for the keychain, api_key=[redacted]" {
			t.Fatalf("stderr %q", d.Stderr)
		}
		if s := d.String(); s != "running: sleep 62, sh -c /bin/sleep 62; :, sleep 61; stderr: "+d.Stderr {
			t.Fatalf("summary %q", s)
		}
	})
	many := Diagnosis{Running: []string{"a", "b", "c", "d", "e", "f", "g"}, Stderr: strings.Repeat("x", 1000)}
	if s := many.String(); !strings.HasPrefix(s, "running: a, b, c, d, e and 2 more; stderr: …x") || len(s) > 400 {
		t.Fatalf("long summary %q", s)
	}
}

// KillTree (recovery after a daemon crash) reaches descendants that left
// the group of an agent it never tracked.
func TestKillTree(t *testing.T) {
	if _, err := os.Stat("/usr/bin/python3"); err != nil {
		t.Skip("needs python3 for setsid")
	}
	c := exec.Command("/bin/sh", "-c", `/usr/bin/python3 -c 'import os,time; os.setsid(); time.sleep(60)' & echo $!; sleep 60`)
	c.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	out, _ := c.StdoutPipe()
	c.Start()
	go c.Wait()
	var line [32]byte
	n, _ := out.Read(line[:])
	tool, _ := strconv.Atoi(strings.TrimSpace(string(line[:n])))
	KillTree(c.Process.Pid, ProcStart(c.Process.Pid))
	time.Sleep(200 * time.Millisecond)
	if alive(tool) || alive(c.Process.Pid) {
		syscall.Kill(tool, syscall.SIGKILL)
		t.Fatalf("left alive: tool %v, agent %v", alive(tool), alive(c.Process.Pid))
	}
}

// An output up to 1 MiB is kept whole; a longer one keeps its first and
// last half (where a build log's error is), saying how much went.
func TestKeepOutput(t *testing.T) {
	if s, cut := KeepOutput("ok\x00\n"); s != "ok\n" || cut {
		t.Errorf("short: %q %v", s, cut)
	}
	big := strings.Repeat("a", 2<<20) + "ERROR at the end\n"
	s, cut := KeepOutput(big)
	if !cut || !strings.HasSuffix(s, "ERROR at the end\n") || !strings.HasPrefix(s, "aaa") || !strings.Contains(s, "bytes left out") || len(s) > KeptOutput+64 {
		t.Errorf("long: %d bytes, cut=%v, ends %q", len(s), cut, s[len(s)-20:])
	}
}

// Stop ends an agent that does not read stdin while a line too long for
// the pipe is being written to it: the stuck write held the lock Stop took
// first, so neither returned and the agent ran on (工单 #239 P-01).
func TestP01StopEndsAgentWithWriteStuck(t *testing.T) {
	procModes(t, func(t *testing.T) {
		p := startSh(t, "exec /bin/sleep 1000")
		wrote := make(chan error, 1)
		go func() { wrote <- p.WriteLine(make([]byte, 4<<20)) }()
		// The write holds writeMu until the pipe takes all of it, which it
		// never does here.
		for deadline := time.Now().Add(10 * time.Second); p.writeMu.TryLock(); {
			p.writeMu.Unlock()
			if time.Now().After(deadline) {
				t.Fatal("the write did not start")
			}
			time.Sleep(time.Millisecond)
		}
		stopped := make(chan struct{})
		go func() { p.Stop(200 * time.Millisecond); close(stopped) }()
		select {
		case <-stopped:
		case <-time.After(10 * time.Second):
			syscall.Kill(-p.Pgid(), syscall.SIGKILL)
			t.Fatal("Stop did not return with a write stuck")
		}
		select {
		case err := <-wrote:
			if err == nil {
				t.Fatal("the stuck write reported success")
			}
		case <-time.After(10 * time.Second):
			t.Fatal("the stuck write did not return")
		}
		waitDone(t, p, time.Second)
	})
}

// RunCommand through the spawn helpers (macOS) ends at most drainGrace
// after the command exited, when something it started holds its output
// open, as runTo's WaitDelay has it end (工单 #239 P-03).
func TestP03DrainSpawnedEndsWhileOutputHeldOpen(t *testing.T) {
	outR, outW, err := spawn.Pipe(true)
	if err != nil {
		t.Fatal(err)
	}
	errR, errW, err := spawn.Pipe(true)
	if err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command("/bin/sh", "-c", "echo out; echo err >&2; /bin/sleep 30 &")
	cmd.Stdout, cmd.Stderr = outW, errW
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	defer syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL) // the sleep
	outW.Close()
	errW.Close()
	type result struct {
		out, errb []byte
		ws        syscall.WaitStatus
		reaped    bool
	}
	done := make(chan result, 1)
	start := time.Now()
	go func() {
		var r result
		r.out, r.errb, r.ws = drainSpawned(outR, errR, waitPid(cmd.Process.Pid), func() { r.reaped = true })
		done <- r
	}()
	select {
	case r := <-done:
		if string(r.out) != "out\n" || string(r.errb) != "err\n" || !r.reaped || r.ws.ExitStatus() != 0 {
			t.Fatalf("out %q, err %q, reaped %v, status %v", r.out, r.errb, r.reaped, r.ws)
		}
		if took := time.Since(start); took > drainGrace+3*time.Second {
			t.Fatalf("took %v", took)
		}
	case <-time.After(drainGrace + 10*time.Second):
		t.Fatal("still reading the output of a command that exited")
	}
}
