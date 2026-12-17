package paths

import "testing"

// 工单 #297: one folder written several ways is one folder; two folders
// stay two.
func TestFolderKey(t *testing.T) {
	same := [][]string{
		{`D:\Acme`, `d:/Acme/`, `D:\acme`, `D:\\Acme\\`, `D:/Acme/./`},
		{`D:\`, `d:/`, `D:`, `d:\\`},
		{`\\server\share\app`, `\\server/share/app/`, `\\SERVER\share\App`},
		{"/home/me/app", "/home/me/app/", "/home//me/./app"},
	}
	for _, g := range same {
		for _, p := range g[1:] {
			if !SameFolder(g[0], p) {
				t.Errorf("%q and %q: %q vs %q", g[0], p, FolderKey(g[0]), FolderKey(p))
			}
		}
	}
	differ := [][2]string{
		{`D:\Acme`, `E:\Acme`},
		{`D:\Acme`, `D:\Acme2`},
		{`D:\a\b`, `D:\a`},
		{`\\server\share`, `\server\share`},
		{"/home/me/App", "/home/me/app"}, // not a Windows path: case kept
		{"/home/me/app", "/home/me"},
	}
	for _, d := range differ {
		if SameFolder(d[0], d[1]) {
			t.Errorf("%q and %q are one: %q", d[0], d[1], FolderKey(d[0]))
		}
	}
	if FolderKey(`D:\`) != `d:\` || FolderKey(`d:/Acme/`) != `d:\acme` || FolderKey("") != "" {
		t.Errorf("keys: %q %q", FolderKey(`D:\`), FolderKey(`d:/Acme/`))
	}
}
