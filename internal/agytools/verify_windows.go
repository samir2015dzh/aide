//go:build windows

package agytools

import (
	"context"
	"errors"
	"io"
	"os"
	"os/exec"
	"strings"
	"syscall"

	"github.com/samir2015dzh/aide/internal/provider"
)

func runVerifyShell(ctx context.Context, workRoot, command string, env []string, out io.Writer) error {
	if strings.ContainsRune(command, 0) {
		return errors.New("verify command contains NUL byte")
	}
	cmdExe := os.Getenv("COMSPEC")
	if strings.TrimSpace(cmdExe) == "" {
		cmdExe = "cmd.exe"
	}
	// Pass the verify command verbatim via SysProcAttr.CmdLine so Go's MSVCRT
	// argv escaping never corrupts double quotes for cmd.exe /s /c.
	cmd := exec.CommandContext(ctx, cmdExe)
	cmd.SysProcAttr = &syscall.SysProcAttr{
		CmdLine: `cmd.exe /d /s /c "` + command + `"`,
	}
	cmd.Dir = workRoot
	cmd.Env = env
	cmd.Stdout = out
	cmd.Stderr = out
	wait, err := provider.StartInGroup(cmd)
	if err != nil {
		return err
	}
	err = wait()
	if errors.Is(err, exec.ErrWaitDelay) && ctx.Err() == nil {
		return nil
	}
	return err
}
