//go:build !windows

package agytools

import (
	"context"
	"errors"
	"io"
	"os/exec"

	"github.com/samir2015dzh/aide/internal/provider"
)

func runVerifyShell(ctx context.Context, workRoot, command string, env []string, out io.Writer) error {
	cmd := exec.CommandContext(ctx, "sh", "-c", command)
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
