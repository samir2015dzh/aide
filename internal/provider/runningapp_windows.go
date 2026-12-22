package provider

import (
	"strings"
	"time"
	"unsafe"

	"golang.org/x/sys/windows"
)

// RunningApp is when the desktop app named one of names (its program's file
// name, without .exe) that runs now for this user started; the zero time when
// it doesn't run. known is false where that can't be told.
func RunningApp(names ...string) (started time.Time, known bool) {
	snap, err := windows.CreateToolhelp32Snapshot(windows.TH32CS_SNAPPROCESS, 0)
	if err != nil {
		return time.Time{}, false
	}
	defer windows.CloseHandle(snap)
	unread := false
	e := windows.ProcessEntry32{Size: uint32(unsafe.Sizeof(windows.ProcessEntry32{}))}
	for err := windows.Process32First(snap, &e); err == nil; err = windows.Process32Next(snap, &e) {
		exe := windows.UTF16ToString(e.ExeFile[:])
		if !isAppItself([]string{exe}, names) {
			continue // not one of its processes at all
		}
		args, at := procDetails(e.ProcessID)
		if args == nil || at.IsZero() {
			unread = true // another user's, or gone since
			continue
		}
		args[0] = exe
		if isAppItself(args, names) && (started.IsZero() || at.Before(started)) {
			started = at
		}
	}
	return started, !started.IsZero() || !unread
}

// procDetails are pid's command line and when it started; nil and the zero
// time when this user may not ask.
func procDetails(pid uint32) ([]string, time.Time) {
	h, err := windows.OpenProcess(windows.PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
	if err != nil {
		return nil, time.Time{}
	}
	defer windows.CloseHandle(h)
	var created, exited, kernel, user windows.Filetime
	if windows.GetProcessTimes(h, &created, &exited, &kernel, &user) != nil {
		return nil, time.Time{}
	}
	// A UNICODE_STRING, its text after it in the same buffer (at most 64 KiB).
	buf := make([]uint64, (64<<10+64)/8)
	var n uint32
	if windows.NtQueryInformationProcess(h, windows.ProcessCommandLineInformation, unsafe.Pointer(&buf[0]), uint32(len(buf)*8), &n) != nil {
		return nil, time.Time{}
	}
	line := strings.TrimSpace((*windows.NTUnicodeString)(unsafe.Pointer(&buf[0])).String())
	args, err := windows.DecomposeCommandLine(line)
	if err != nil || len(args) == 0 {
		return nil, time.Time{}
	}
	return args, time.Unix(0, created.Nanoseconds())
}
