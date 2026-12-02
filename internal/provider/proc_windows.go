package provider

import (
	"context"
	"errors"
	"fmt"
	"os/exec"
	"sync"
	"syscall"
	"unsafe"

	"golang.org/x/sys/windows"

	"github.com/samir2015dzh/aide/internal/spawn"
)

// Each agent runs in a job object of its own (docs/windows.md §4.3). It
// starts suspended and joins its job before it runs, so none of its
// descendants ever runs outside the job. Ending the job ends them all, and
// so does aided's exit: its jobs' last handles close.

// jobs holds the job of each process tree this daemon runs, by the pid of
// its first process (the "pgid" the shared code passes around). jobsMu keeps
// killGroup/GroupPids from using a handle after releaseGroup closes it.
var (
	jobsMu     sync.RWMutex
	jobs       = map[int]windows.Handle{}
	killedJobs = map[int]bool{}
)

var ntResumeProcess = windows.NewLazySystemDLL("ntdll.dll").NewProc("NtResumeProcess")

// setGroup starts the child suspended, with a console no window shows, at
// normal priority: without it a child of aided's power saving would take
// its below normal (internal/resident), and agents never run slowed.
func setGroup(cmd *exec.Cmd) {
	if cmd.SysProcAttr == nil {
		cmd.SysProcAttr = &syscall.SysProcAttr{}
	}
	cmd.SysProcAttr.CreationFlags |= windows.CREATE_SUSPENDED | windows.CREATE_NO_WINDOW | windows.CREATE_NEW_PROCESS_GROUP | windows.NORMAL_PRIORITY_CLASS
}

// joinGroup puts the suspended child into a new job, then lets it run.
func joinGroup(cmd *exec.Cmd) error {
	pid := cmd.Process.Pid
	job, err := windows.CreateJobObject(nil, nil)
	if err != nil {
		return fmt.Errorf("job object: %w", err)
	}
	info := windows.JOBOBJECT_EXTENDED_LIMIT_INFORMATION{BasicLimitInformation: windows.JOBOBJECT_BASIC_LIMIT_INFORMATION{LimitFlags: windows.JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE}}
	if _, err := windows.SetInformationJobObject(job, windows.JobObjectExtendedLimitInformation, uintptr(unsafe.Pointer(&info)), uint32(unsafe.Sizeof(info))); err != nil {
		windows.CloseHandle(job)
		return fmt.Errorf("job object: %w", err)
	}
	h, err := windows.OpenProcess(windows.PROCESS_SET_QUOTA|windows.PROCESS_TERMINATE|windows.PROCESS_SUSPEND_RESUME, false, uint32(pid))
	if err != nil {
		windows.CloseHandle(job)
		return fmt.Errorf("process %d: %w", pid, err)
	}
	defer windows.CloseHandle(h)
	if err := windows.AssignProcessToJobObject(job, h); err != nil {
		windows.CloseHandle(job)
		return fmt.Errorf("job object: %w", err)
	}
	// Register the job before resuming so any concurrent killGroup terminates
	// the job immediately; if killGroup already ran before we registered,
	// refuse to resume the cancelled process.
	jobsMu.Lock()
	if killedJobs[pid] {
		delete(killedJobs, pid)
		jobsMu.Unlock()
		windows.TerminateJobObject(job, 1)
		windows.CloseHandle(job)
		return errors.New("process cancelled before resume")
	}
	jobs[pid] = job
	jobsMu.Unlock()
	if st, _, _ := ntResumeProcess.Call(uintptr(h)); st != 0 {
		jobsMu.Lock()
		delete(jobs, pid)
		jobsMu.Unlock()
		windows.TerminateJobObject(job, 1)
		windows.CloseHandle(job)
		return fmt.Errorf("resuming process %d: NTSTATUS %#x", pid, st)
	}
	return nil
}

// killGroup ends the whole tree now.
func killGroup(pgid int) error {
	jobsMu.Lock()
	if j, ok := jobs[pgid]; ok {
		err := windows.TerminateJobObject(j, 1)
		jobsMu.Unlock()
		return err
	}
	killedJobs[pgid] = true
	jobsMu.Unlock()
	if h, err := windows.OpenProcess(windows.PROCESS_TERMINATE, false, uint32(pgid)); err == nil {
		_ = windows.TerminateProcess(h, 1)
		windows.CloseHandle(h)
	}
	return nil
}

// releaseGroup ends what is left of the tree and forgets its job.
func releaseGroup(pgid int) {
	jobsMu.Lock()
	defer jobsMu.Unlock()
	delete(killedJobs, pgid)
	if j, ok := jobs[pgid]; ok {
		delete(jobs, pgid)
		windows.TerminateJobObject(j, 1)
		windows.CloseHandle(j)
	}
}

// GroupPids lists the processes now in the job of the tree whose first
// process is pgid: none for a tree this daemon did not start.
func GroupPids(pgid int) []int {
	jobsMu.RLock()
	defer jobsMu.RUnlock()
	j, ok := jobs[pgid]
	if !ok {
		return nil
	}
	// JOBOBJECT_BASIC_PROCESS_ID_LIST: two DWORD counts, then the ids (ULONG_PTR).
	const word = unsafe.Sizeof(uintptr(0))
	for n := 64; n <= 1<<16; n *= 4 {
		buf := make([]byte, 8+uintptr(n)*word)
		err := windows.QueryInformationJobObject(j, windows.JobObjectBasicProcessIdList, uintptr(unsafe.Pointer(&buf[0])), uint32(len(buf)), nil)
		if err == windows.ERROR_MORE_DATA {
			continue
		}
		if err != nil {
			return nil
		}
		listed := int(*(*uint32)(unsafe.Pointer(&buf[4])))
		pids := make([]int, 0, listed)
		for i := range min(listed, n) {
			pids = append(pids, int(*(*uintptr)(unsafe.Pointer(&buf[8+uintptr(i)*word]))))
		}
		return pids
	}
	return nil
}

// KillGroup ends a process tree this daemon started. Stop has closed the
// agent's stdin and waited already; Windows has no gentler signal to send.
func KillGroup(pgid int) { killGroup(pgid) }

// There are no spawn helpers on Windows: CreateProcess copies no
// descriptor table.

func startSpawn(bin string, args []string, dir string, env []string) (*Proc, error) {
	return nil, errors.ErrUnsupported
}

func runSpawned(ctx context.Context, hs []*spawn.Helper, bin string, args []string, dir string, env []string) (stdout, stderr []byte, err error) {
	return nil, nil, errors.ErrUnsupported
}
