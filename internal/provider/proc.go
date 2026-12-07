package provider

import (
	"bufio"
	"bytes"
	"context"
	"errors"
	"fmt"
	"github.com/samir2015dzh/aide/internal/memguard"
	"github.com/samir2015dzh/aide/internal/spawn"
	"github.com/samir2015dzh/aide/pkg/metrics"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unicode/utf8"
)

// MaxLine is the longest stdout line we accept (Codex can put a whole
// thread on one line).
const MaxLine = 32 << 20

// drainGrace is how long, after the agent exits, its output may take to
// reach the end (a descendant can hold the pipes open forever).
const drainGrace = 2 * time.Second

// Proc is a child process in its own process group.
type Proc struct {
	pid    int
	stdin  io.WriteCloser
	stdout io.ReadCloser
	stderr *ring

	writeMu sync.Mutex
	done    chan struct{}
	errMu   sync.Mutex
	err     error

	// groupMu orders the kills of Stop and Lines against releaseGroup: once
	// released (the agent exited), its group id may be another process's
	// (工单 #239 P-L02).
	groupMu  sync.Mutex
	released bool

	tree      *tracked        // descendants, wherever they moved
	guard     *memguard.Group // its memory limit (工单 #249); nil: none
	linesDone chan struct{}   // Lines reached the end of stdout
	lastOut   atomic.Int64    // unix nanos of the last stdout line
	scanMu    sync.Mutex
	scanErr   error // why Lines stopped early (overrides the exit error)
}

// useSpawn selects posix_spawn where supported (tests force os/exec, the
// path Linux uses).
var useSpawn = spawn.Supported

func StartProc(ctx context.Context, bin string, args []string, dir string, env []string) (*Proc, error) {
	return startProc(bin, args, dir, env)
}

func startProc(bin string, args []string, dir string, env []string) (*Proc, error) {
	bin, args, err := startable(bin, args)
	if err != nil {
		return nil, err
	}
	if useSpawn {
		p, err := startSpawn(bin, args, dir, env)
		if !errors.Is(err, spawn.ErrFDRange) {
			return p, err
		}
		mSpawnFallback.Inc()
	}
	cmd := exec.Command(bin, args...)
	cmd.Dir = dir
	cmd.Env = env
	setGroup(cmd)
	stdin, err := cmd.StdinPipe()
	if err != nil {
		return nil, err
	}
	// Our own stdout pipe: cmd.Wait would close a StdoutPipe as soon as the
	// process exits, losing lines not read yet.
	outR, outW, err := os.Pipe()
	if err != nil {
		return nil, err
	}
	cmd.Stdout = outW
	p := &Proc{stdin: stdin, stdout: outR, stderr: newRing(64 << 10), done: make(chan struct{}), linesDone: make(chan struct{}), guard: memguard.New()}
	cmd.Stderr = p.stderr
	cmd.WaitDelay = drainGrace // bounds the stderr copy
	start := time.Now()
	if err := cmd.Start(); err != nil {
		p.guard.End()
		outR.Close()
		outW.Close()
		return nil, err
	}
	outW.Close()
	// Into its memory group before it starts anything (工单 #249).
	if err := p.guard.Add(cmd.Process.Pid); err != nil {
		p.guard.End()
		p.guard = nil
	}
	if err := joinGroup(cmd); err != nil {
		cmd.Process.Kill()
		cmd.Wait()
		releaseGroup(cmd.Process.Pid)
		p.guard.End()
		outR.Close()
		return nil, err
	}
	mSpawn.Since(start)
	p.pid = cmd.Process.Pid
	p.tree = track(p.pid)
	go p.wait(func() error {
		err := cmd.Wait()
		if errors.Is(err, exec.ErrWaitDelay) {
			err = nil
		}
		p.afterExit(nil, outR)
		return err
	})
	return p, nil
}

// RunCommand runs bin to completion and returns its stdout and stderr,
// through the spawn helpers when they are in use (a fork of this large
// process costs milliseconds of CPU each). stdin is empty; ctx kills it.
func RunCommand(ctx context.Context, bin string, args []string, dir string, env []string) (stdout, stderr []byte, err error) {
	bin, args, err = startable(bin, args)
	if err != nil {
		return nil, nil, err
	}
	if hs := spawnHelpers.Load(); hs != nil && len(*hs) > 0 {
		return runSpawned(ctx, *hs, bin, args, dir, env)
	}
	var out, errb bytes.Buffer
	err = runTo(ctx, bin, args, dir, env, &out, &errb)
	return out.Bytes(), errb.Bytes(), err
}

// RunCommandTo runs bin to completion as RunCommand does, its output
// written to stdout and stderr as it comes (the spawn helpers write to
// buffers of their own, so they are not used).
func RunCommandTo(ctx context.Context, bin string, args []string, dir string, env []string, stdout, stderr io.Writer) error {
	bin, args, err := startable(bin, args)
	if err != nil {
		return err
	}
	return runTo(ctx, bin, args, dir, env, stdout, stderr)
}

// StartInGroup starts cmd (made with CommandContext) so that, once its
// context is done, it ends with every process it started (a browser opener,
// sh's children), and waiting on it stops soon after: without that a child
// holding the output pipes keeps Wait from ever returning. As runTo does,
// for a command waited on apart; wait is its Wait.
func StartInGroup(cmd *exec.Cmd) (wait func() error, err error) {
	setGroup(cmd)
	cmd.Cancel = func() error { return killGroup(cmd.Process.Pid) }
	cmd.WaitDelay = drainGrace
	if err := cmd.Start(); err != nil {
		return nil, err
	}
	if err := joinGroup(cmd); err != nil {
		cmd.Process.Kill()
		cmd.Wait()
		releaseGroup(cmd.Process.Pid)
		return nil, err
	}
	return func() error {
		err := cmd.Wait()
		releaseGroup(cmd.Process.Pid)
		return err
	}, nil
}

func runTo(ctx context.Context, bin string, args []string, dir string, env []string, stdout, stderr io.Writer) error {
	cmd := exec.CommandContext(ctx, bin, args...)
	cmd.Dir, cmd.Env = dir, env
	// Kill the whole group on ctx: a child of bin (sh -c "sleep 30")
	// would otherwise keep the output pipes, and Run, open.
	setGroup(cmd)
	cmd.Cancel = func() error { return killGroup(cmd.Process.Pid) }
	cmd.WaitDelay = drainGrace
	cmd.Stdout, cmd.Stderr = stdout, stderr
	if err := cmd.Start(); err != nil {
		return err
	}
	if err := joinGroup(cmd); err != nil {
		cmd.Process.Kill()
		cmd.Wait()
		releaseGroup(cmd.Process.Pid)
		return err
	}
	err := cmd.Wait()
	releaseGroup(cmd.Process.Pid)
	return err
}

// spawnHelpers, when set, create agent processes in turn (see spawn.Helper;
// each serves one spawn at a time).
var (
	spawnHelpers atomic.Pointer[[]*spawn.Helper]
	spawnNext    atomic.Uint64
)

// UseSpawnHelpers makes StartProc spawn through hs (none: in-process).
func UseSpawnHelpers(hs ...*spawn.Helper) { spawnHelpers.Store(&hs) }

// afterExit runs once the agent exited: it kills what is left of its
// process group, lets stderr (waitStderr) and the stdout reader reach the
// end within drainGrace, then closes stdout.
func (p *Proc) afterExit(waitStderr func(), stdout io.Closer) {
	killGroup(p.pid)
	p.tree.stop() // descendants in groups of their own (agents' tools)
	p.groupMu.Lock()
	releaseGroup(p.pid)
	p.released = true
	p.groupMu.Unlock()
	if waitStderr != nil {
		waitStderr()
	}
	select {
	case <-p.linesDone:
	case <-time.After(drainGrace):
	}
	stdout.Close()
}

func (p *Proc) wait(wait func() error) {
	err := wait()
	p.scanMu.Lock()
	if p.scanErr != nil {
		err = p.scanErr
	}
	p.scanMu.Unlock()
	if gerr := p.guard.End(); gerr != nil { // the memory guard stopped it (工单 #249)
		err = gerr
	}
	if err != nil {
		if tail := strings.TrimSpace(p.stderr.String()); tail != "" {
			err = fmt.Errorf("%w: %s", err, lastLines(tail, 5))
		}
	}
	p.errMu.Lock()
	p.err = err
	p.errMu.Unlock()
	close(p.done)
}

func (p *Proc) Pgid() int { return p.pid }

// WriteLine writes one line to stdin.
func (p *Proc) WriteLine(b []byte) error {
	p.writeMu.Lock()
	defer p.writeMu.Unlock()
	_, err := p.stdin.Write(append(b, '\n'))
	return err
}

// Lines calls fn for every stdout line until EOF. A line longer than
// MaxLine stops the agent: nothing would read its output any more.
func (p *Proc) Lines(fn func([]byte)) error {
	defer close(p.linesDone)
	sc := bufio.NewScanner(p.stdout)
	sc.Buffer(make([]byte, 64<<10), MaxLine)
	for sc.Scan() {
		p.lastOut.Store(time.Now().UnixNano())
		fn(sc.Bytes())
	}
	err := sc.Err()
	if errors.Is(err, bufio.ErrTooLong) {
		p.scanMu.Lock()
		p.scanErr = fmt.Errorf("the agent wrote an output line longer than %d MiB", MaxLine>>20)
		p.scanMu.Unlock()
		p.groupMu.Lock() // as in Stop (工单 #239 P-L02)
		if !p.released {
			killGroup(p.pid)
		}
		p.groupMu.Unlock()
	}
	return err
}

// LastOutput is when the agent last wrote a line (zero: never).
func (p *Proc) LastOutput() time.Time {
	if n := p.lastOut.Load(); n != 0 {
		return time.Unix(0, n)
	}
	return time.Time{}
}

func (p *Proc) Done() <-chan struct{} { return p.done }
func (p *Proc) Err() error {
	p.errMu.Lock()
	defer p.errMu.Unlock()
	return p.err
}
func (p *Proc) StderrTail() string { return p.stderr.String() }

// Diagnosis is what an agent's process is doing, for the report of a
// stall: the programs still running under it, newest first (what it may
// be waiting for: an MCP server starting, a credential prompt, a
// download), and the last lines of its stderr. Windows lists no programs.
type Diagnosis struct {
	Running []string
	Stderr  string
}

// Diagnose looks at the process now.
func (p *Proc) Diagnose() Diagnosis {
	var d Diagnosis
	for _, args := range p.tree.running() {
		cmd := strings.Join(append([]string{filepath.Base(args[0])}, args[1:]...), " ")
		d.Running = append(d.Running, clip(Redact(cmd), 200))
	}
	d.Stderr = Redact(lastLines(strings.TrimSpace(p.stderr.String()), 10))
	return d
}

// String is d on one line for a failure message: the newest programs and
// the end of stderr.
func (d Diagnosis) String() string {
	var parts []string
	if n := len(d.Running); n > 0 {
		s := "running: " + strings.Join(d.Running[:min(n, 5)], ", ")
		if n > 5 {
			s += fmt.Sprintf(" and %d more", n-5)
		}
		parts = append(parts, s)
	}
	if d.Stderr != "" {
		s := d.Stderr
		if i := len(s) - 300; i > 0 {
			for i < len(s) && !utf8.RuneStart(s[i]) {
				i++
			}
			s = "…" + s[i:]
		}
		parts = append(parts, "stderr: "+s)
	}
	return strings.Join(parts, "; ")
}

// clip cuts s to n bytes, marking the cut.
func clip(s string, n int) string {
	if t, cut := Truncate(s, n); cut {
		return t + "…"
	}
	return s
}

// Stop closes stdin, then terminates the process group: SIGTERM, wait,
// SIGKILL, and a few extra sweeps for stragglers.
func (p *Proc) Stop(grace time.Duration) {
	// Not under writeMu, and apart: a WriteLine to an agent that does not
	// read stdin holds writeMu for good, and where Close waits for that
	// write (Windows) only the kill below ends it (工单 #239 P-01).
	go p.stdin.Close()
	select {
	case <-p.done:
		return
	case <-time.After(grace):
	}
	p.groupMu.Lock()
	if !p.released {
		KillGroup(p.Pgid())
	}
	p.groupMu.Unlock()
	<-p.done
}

type ring struct {
	mu  sync.Mutex
	buf []byte
	max int
}

func newRing(max int) *ring { return &ring{max: max} }

func (r *ring) Write(b []byte) (int, error) {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.buf = append(r.buf, b...)
	if len(r.buf) > r.max {
		r.buf = r.buf[len(r.buf)-r.max:]
	}
	return len(b), nil
}

func (r *ring) String() string {
	r.mu.Lock()
	defer r.mu.Unlock()
	return string(bytes.ToValidUTF8(r.buf, nil))
}

func lastLines(s string, n int) string {
	lines := strings.Split(s, "\n")
	if len(lines) > n {
		lines = lines[len(lines)-n:]
	}
	return strings.Join(lines, " | ")
}

// Truncate cuts s to at most n bytes on a rune boundary and strips NULs.
func Truncate(s string, n int) (string, bool) {
	s = strings.ReplaceAll(s, "\x00", "")
	if len(s) <= n {
		return s, false
	}
	for n > 0 && !utf8.RuneStart(s[n]) {
		n--
	}
	return s[:n], true
}

// KeptOutput bytes of a tool's output are kept at most.
const KeptOutput = 1 << 20

// KeepOutput is a tool's output as it is recorded: whole up to KeptOutput
// bytes; past that its first and last half, with a line between saying how
// much was left out (cut: true).
func KeepOutput(s string) (kept string, cut bool) {
	s = strings.ReplaceAll(s, "\x00", "")
	if len(s) <= KeptOutput {
		return s, false
	}
	head, tail := KeptOutput/2, len(s)-KeptOutput/2
	for head > 0 && !utf8.RuneStart(s[head]) {
		head--
	}
	for tail < len(s) && !utf8.RuneStart(s[tail]) {
		tail++
	}
	return s[:head] + fmt.Sprintf("\n… %d bytes left out …\n", tail-head) + s[tail:], true
}

// Command is exec.CommandContext for an agent's CLI, by this system's
// rules for what may run (on Windows npm's shims give way to the program
// they start, and no console window opens).
func Command(ctx context.Context, bin string, args ...string) *exec.Cmd {
	b, a, err := startable(bin, args)
	if err != nil {
		cmd := exec.CommandContext(ctx, bin, args...)
		cmd.Err = err
		return cmd
	}
	cmd := exec.CommandContext(ctx, b, a...)
	hideWindow(cmd)
	return cmd
}

// LookPath finds bin on PATH, then in extra locations.
func LookPath(bin string, path string, extra ...string) string {
	for _, dir := range filepath.SplitList(path) {
		if p := executable(filepath.Join(dir, bin)); p != "" {
			return p
		}
	}
	for _, p := range extra {
		if p := executable(p); p != "" {
			return p
		}
	}
	return ""
}

var errNotRunning = errors.New("provider process is not running")

// mSpawn is the time to create an agent process (with os/exec this grows
// under concurrency: Go serializes forks process-wide).
var (
	mSpawn         = metrics.Default.Histogram("aide_provider_spawn_seconds")
	mSpawnFallback = metrics.Default.Counter("aide_provider_spawn_fallback_total")
)

// dedupEnv is env with one entry for each key, its last, as os/exec
// passes an environment on: callers add a value to override one already
// there. posix_spawn passes env as it is, and a child takes the first
// entry of a key, so the override would be lost (macOS).
func dedupEnv(env []string) []string {
	last := make(map[string]int, len(env))
	for i, kv := range env {
		k, _, _ := strings.Cut(kv, "=")
		last[k] = i
	}
	out := make([]string, 0, len(last))
	for i, kv := range env {
		if k, _, _ := strings.Cut(kv, "="); last[k] == i {
			out = append(out, kv)
		}
	}
	return out
}
