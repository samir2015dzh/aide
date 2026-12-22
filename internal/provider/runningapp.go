package provider

import (
	"path/filepath"
	"slices"
	"strings"
)

// isAppItself: args (a process's, its program first) are the desktop app
// (Electron) named one of names, its file name without .exe, running as
// itself: not one of its helper processes (--type=…), nor its program run as
// Node on a script, as Aide runs the CLI an app carries.
func isAppItself(args, names []string) bool {
	if len(args) == 0 {
		return false
	}
	base := filepath.Base(args[0])
	if e := filepath.Ext(base); strings.EqualFold(e, ".exe") {
		base = strings.TrimSuffix(base, e)
	}
	if !slices.ContainsFunc(names, func(n string) bool { return strings.EqualFold(n, base) }) {
		return false
	}
	return !slices.ContainsFunc(args[1:], func(a string) bool {
		return strings.HasPrefix(a, "--type=") || slices.Contains([]string{".js", ".mjs", ".cjs"}, filepath.Ext(a))
	})
}
