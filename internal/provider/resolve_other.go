//go:build !windows

package provider

import (
	"os"
	"path/filepath"
)

func readLinkOrReparse(path string, fi os.FileInfo) (target string, isLink bool, ok bool) {
	if fi.Mode()&os.ModeSymlink == 0 {
		return "", false, true
	}
	t, err := os.Readlink(path)
	if err != nil {
		return "", true, false
	}
	return t, true, true
}

func canonicalExistingDir(p string) string {
	return filepath.Clean(p)
}
