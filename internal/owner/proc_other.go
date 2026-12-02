//go:build !windows

package owner

import "os/exec"

func hideWindow(*exec.Cmd) {}
