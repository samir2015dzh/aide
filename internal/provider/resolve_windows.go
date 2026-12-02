//go:build windows

package provider

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"syscall"

	"golang.org/x/sys/windows"
)

const (
	winFileNameNormalized = 0x0
	winVolumeNameDOS      = 0x0
)

func stripWindowsDevicePrefix(p string) string {
	if rest, ok := strings.CutPrefix(p, `\??\UNC\`); ok {
		return `\\` + rest
	}
	if rest, ok := strings.CutPrefix(p, `\\?\UNC\`); ok {
		return `\\` + rest
	}
	p = strings.TrimPrefix(p, `\??\`)
	p = strings.TrimPrefix(p, `\\?\`)
	return p
}

func realPathWindows(path string) (string, error) {
	p, err := windows.UTF16PtrFromString(path)
	if err != nil {
		return "", err
	}
	h, err := windows.CreateFile(p, 0, windows.FILE_SHARE_READ|windows.FILE_SHARE_WRITE|windows.FILE_SHARE_DELETE, nil,
		windows.OPEN_EXISTING, windows.FILE_FLAG_BACKUP_SEMANTICS, 0)
	if err != nil {
		return "", err
	}
	defer windows.CloseHandle(h)
	buf := make([]uint16, windows.MAX_LONG_PATH)
	n, err := windows.GetFinalPathNameByHandle(h, &buf[0], uint32(len(buf)), winFileNameNormalized|winVolumeNameDOS)
	if err != nil {
		return "", err
	}
	return stripWindowsDevicePrefix(windows.UTF16ToString(buf[:n])), nil
}

// readLinkOrReparse resolves both symlinks (ModeSymlink) and NTFS directory
// junctions / mount points (which Go 1.23+ reports as ModeIrregular on Windows).
func readLinkOrReparse(path string, fi os.FileInfo) (target string, isLink bool, ok bool) {
	mode := fi.Mode()
	if mode&os.ModeSymlink != 0 {
		t, err := os.Readlink(path)
		if err != nil {
			return "", true, false
		}
		return stripWindowsDevicePrefix(t), true, true
	}
	if mode&os.ModeIrregular != 0 {
		if t, err := os.Readlink(path); err == nil {
			return stripWindowsDevicePrefix(t), true, true
		} else if !errors.Is(err, syscall.EINVAL) && !errors.Is(err, windows.ERROR_NOT_A_REPARSE_POINT) {
			// Unknown/unreadable reparse point: fall back to kernel handle resolution,
			// failing closed if even that fails.
			real, rerr := realPathWindows(path)
			if rerr != nil {
				return "", true, false
			}
			if !strings.EqualFold(filepath.Clean(real), filepath.Clean(path)) {
				return real, true, true
			}
			return "", false, true
		}
		if real, rerr := realPathWindows(path); rerr == nil && !strings.EqualFold(filepath.Clean(real), filepath.Clean(path)) {
			return real, true, true
		}
		return "", false, true
	}
	// Resolve 8.3 short names (e.g. PROGRA~1, GIT~1) to their canonical disk name.
	if strings.ContainsRune(filepath.Base(path), '~') {
		if real, err := realPathWindows(path); err == nil && !strings.EqualFold(filepath.Clean(real), filepath.Clean(path)) {
			return real, true, true
		}
	}
	return "", false, true
}

func canonicalExistingDir(p string) string {
	if real, err := realPathWindows(p); err == nil && real != "" {
		return filepath.Clean(real)
	}
	return filepath.Clean(p)
}
