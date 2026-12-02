//go:build unix

package localipc

import (
	"context"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"syscall"

	"github.com/samir2015dzh/aide/internal/peercred"
)

// Listen serves the Unix socket at path: 0600, in a folder owned by this user
// (made 0700 when missing, never a symlink or world-writable), replacing a
// stale socket, and dropping connections from other users.
func Listen(path string) (net.Listener, error) {
	dir := filepath.Dir(path)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return nil, err
	}
	fi, err := os.Lstat(dir)
	if err != nil {
		return nil, err
	}
	if fi.Mode()&os.ModeSymlink != 0 || !fi.IsDir() {
		return nil, fmt.Errorf("socket directory %s is not a real directory", dir)
	}
	st, ok := fi.Sys().(*syscall.Stat_t)
	if !ok || st.Uid != uint32(os.Getuid()) {
		return nil, fmt.Errorf("socket directory %s is not owned by uid %d", dir, os.Getuid())
	}
	if fi.Mode().Perm()&0o002 != 0 {
		return nil, fmt.Errorf("socket directory %s is world-writable", dir)
	}
	if fi.Mode().Perm()&0o077 != 0 && (filepath.Dir(dir) == filepath.Clean(os.TempDir()) || filepath.Dir(dir) == "/tmp") {
		if err := os.Chmod(dir, 0o700); err != nil {
			return nil, err
		}
	}
	if existing, err := os.Lstat(path); err == nil {
		if existing.Mode()&os.ModeSocket == 0 {
			return nil, fmt.Errorf("refusing to remove non-socket %s", path)
		}
		if err := os.Remove(path); err != nil {
			return nil, err
		}
	}
	ln, err := net.Listen("unix", path)
	if err != nil {
		return nil, err
	}
	os.Chmod(path, 0o600)
	return &peercred.SameUserListener{UnixListener: ln.(*net.UnixListener)}, nil
}

// Dial connects to the socket at path: one of ours, or another program's
// (Claude Code's inbox).
func Dial(ctx context.Context, path string) (net.Conn, error) {
	return (&net.Dialer{}).DialContext(ctx, "unix", path)
}

// Peer reports the process at the other end of c; ok is false when c is
// not a Unix socket's connection.
func Peer(c net.Conn) (p Process, ok bool) {
	uc, ok := c.(*net.UnixConn)
	if !ok {
		return Process{}, false
	}
	pp := peercred.PeerProcess(uc)
	return Process{PID: pp.PID, Executable: pp.Executable}, true
}
