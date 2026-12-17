package paths

import (
	"path"
	"strings"
)

// FolderKey is a folder's path written one way, so that two ways of
// writing one folder compare equal (工单 #297: one folder is one project).
// It does not touch the disk and reads the path the same on every system:
// a Windows path (a drive letter, or a backslash in it) takes backslashes,
// no repeated or trailing ones ("D:\" keeps its own) and no case ("D:\Acme",
// "d:/Acme/" and "D:\acme" are one); any other is path.Clean'd.
func FolderKey(p string) string {
	if p == "" {
		return ""
	}
	if !windowsPath(p) {
		return path.Clean(p)
	}
	s := strings.ReplaceAll(p, `\`, "/")
	unc := strings.HasPrefix(s, "//")
	s = path.Clean(s)
	if unc {
		s = "/" + s
	}
	if len(s) == 2 && s[1] == ':' {
		s += "/"
	}
	return strings.ToLower(strings.ReplaceAll(s, "/", `\`))
}

// SameFolder: a and b are one folder (FolderKey).
func SameFolder(a, b string) bool { return FolderKey(a) == FolderKey(b) }

func windowsPath(p string) bool {
	if strings.Contains(p, `\`) {
		return true
	}
	c := p[0] | 0x20
	return len(p) >= 2 && p[1] == ':' && c >= 'a' && c <= 'z'
}
