//go:build !linux

package memguard

import "log/slog"

// Setup has nothing to set up: cgroups are Linux's.
func Setup(log *slog.Logger) {}

// New is nil: no guard.
func New() *Group { return nil }

func (g *Group) Add(pid int) error { return nil }

func (g *Group) End() error { return nil }
