package shellenv

import (
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"

	"golang.org/x/sys/unix"
)

// A daemon started as a background job of a terminal (nohup aided run &,
// as ErrNoSystemd suggests) is not stopped by the interactive login shell
// it reads PATH from: bash and dash, finding the terminal's foreground
// group not theirs, send SIGTTIN to their whole group (工单 #239 I-01).
func TestI01BackgroundJobNotStopped(t *testing.T) {
	for _, sh := range []string{"/bin/bash", "/bin/dash"} {
		t.Run(filepath.Base(sh), func(t *testing.T) {
			if _, err := os.Stat(sh); err != nil {
				t.Skip(sh, err)
			}
			ptmx, tty := openPty(t)
			home := t.TempDir()
			// The launcher leads a session whose terminal is tty and
			// starts the daemon (this test as i01Daemon) in a group
			// of its own: a background job of that terminal.
			cmd := exec.Command(os.Args[0], "-test.run=^TestI01BackgroundJobNotStopped$")
			cmd.Env = append(os.Environ(), "AIDE_T_I01=launch", "HOME="+home, "SHELL="+sh, "ENV=")
			cmd.Stdin, cmd.Stdout, cmd.Stderr = tty, tty, tty
			cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true, Setctty: true}
			if err := cmd.Start(); err != nil {
				t.Fatal(err)
			}
			tty.Close()
			out := make(chan string)
			go func() { b, _ := io.ReadAll(ptmx); out <- string(b) }()
			done := make(chan error)
			go func() { done <- cmd.Wait() }()
			select {
			case err := <-done:
				ptmx.Close()
				got := <-out
				if err != nil || !strings.Contains(got, "i01: exited") {
					t.Fatalf("%v: %s", err, got)
				}
			case <-time.After(time.Minute):
				cmd.Process.Kill()
				t.Fatal("launcher did not finish")
			}
		})
	}
}

func init() {
	switch os.Getenv("AIDE_T_I01") {
	case "launch":
		cmd := exec.Command(os.Args[0], "-test.run=^TestI01BackgroundJobNotStopped$")
		cmd.Env = append(os.Environ(), "AIDE_T_I01=daemon")
		cmd.Stdin, cmd.Stdout, cmd.Stderr = os.Stdin, os.Stdout, os.Stderr
		cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
		if err := cmd.Start(); err != nil {
			fmt.Println("i01:", err)
			os.Exit(1)
		}
		pid := cmd.Process.Pid
		var ws unix.WaitStatus
		if _, err := unix.Wait4(pid, &ws, unix.WUNTRACED, nil); err != nil {
			fmt.Println("i01:", err)
			os.Exit(1)
		}
		if ws.Stopped() {
			fmt.Println("i01: stopped by", ws.StopSignal())
			unix.Kill(-pid, unix.SIGKILL)
			os.Exit(1)
		}
		fmt.Println("i01: exited", ws.ExitStatus())
		os.Exit(ws.ExitStatus())
	case "daemon":
		Path()
		if why := LastProblem(); why != "" {
			fmt.Println("i01:", why)
		}
		os.Exit(0)
	}
}

// openPty opens a pseudo-terminal pair: its master and slave.
func openPty(t *testing.T) (*os.File, *os.File) {
	ptmx, err := os.OpenFile("/dev/ptmx", os.O_RDWR|syscall.O_NOCTTY, 0)
	if err != nil {
		t.Skip("no pty:", err)
	}
	t.Cleanup(func() { ptmx.Close() })
	if err := unix.IoctlSetPointerInt(int(ptmx.Fd()), unix.TIOCSPTLCK, 0); err != nil {
		t.Fatal(err)
	}
	n, err := unix.IoctlGetInt(int(ptmx.Fd()), unix.TIOCGPTN)
	if err != nil {
		t.Fatal(err)
	}
	tty, err := os.OpenFile(fmt.Sprintf("/dev/pts/%d", n), os.O_RDWR|syscall.O_NOCTTY, 0)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { tty.Close() })
	return ptmx, tty
}
