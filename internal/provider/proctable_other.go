//go:build unix && !darwin && !linux

package provider

import "time"

func listProcs() []procInfo { return nil }

func procArgs(pid int) []string { return nil }

func (p procInfo) startTime() time.Time { return time.Time{} }
