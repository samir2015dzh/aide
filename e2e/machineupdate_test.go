package e2e

import (
	"bytes"
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"connectrpc.com/connect"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/internal/update"
)

// TestMachineUpdateFromDevice (工单 #250, docs/machine-updates.md §8): the
// owner's app updates Aide on another machine, reached through the relay,
// and reads the new version back, nobody at that machine. The machine runs
// as its service would (a systemd user unit, restarted whenever it exits),
// on release 0.0.1 of the test's signed releases, its automatic updates off
// so only the device's ask updates it. Nothing newer: nothing happens.
// 0.0.2 out while a session runs there: the update waits for it, the
// machine's status says so, and once the session ends the machine restarts
// on 0.0.2, which the app reads back, with the same machine id, and which is
// no longer pending once it connected. The owner's own machine, run by hand,
// says it can't be updated from a device and why.
func TestMachineUpdateFromDevice(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	if runtime.GOOS != "linux" {
		t.Skip("stands in for systemd")
	}
	releases := newTestReleasesFor(t, "127.0.0.1", runtime.GOOS)
	for _, v := range []string{"0.0.1", "0.0.2"} {
		releases.add(t, v, nil)
	}
	releases.publish("0.0.1")
	env := []string{"AIDE_FAKE_PROVIDERS=1"}
	w := newOwnerMac(t, env, &localv1.GrantSpec{})
	ctx := context.Background()

	vpsID, data, bin, svc := updatableMachine(t, w, releases, "vps-1", "0.0.1", env)

	machine := func(id string) *localv1.Machine {
		res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		if err != nil {
			return nil
		}
		for _, m := range res.Machines {
			if m.MachineId == id && m.Online && m.Status != nil {
				return m
			}
		}
		return nil
	}
	eventually(t, 60*time.Second, "vps-1 online on 0.0.1, updatable", func() bool {
		m := machine(vpsID)
		return m != nil && m.Status.Version == "0.0.1" && m.Status.SelfUpdate != nil && m.Status.SelfUpdate.Unsupported == ""
	})
	var ownerID string
	if res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{}); err == nil {
		for _, m := range res.Machines {
			if m.Local {
				ownerID = m.MachineId
			}
		}
	}
	if m := machine(ownerID); m == nil || m.Status.GetSelfUpdate().GetUnsupported() != "manual" {
		t.Errorf("the owner's machine, run by hand: %v", m.GetStatus().GetSelfUpdate())
	}
	if _, err := w.app.client.UpdateMachine(ctx, &localv1.UpdateMachineRequest{MachineId: ownerID}); connect.CodeOf(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "aided update") {
		t.Errorf("updating the owner's machine: %v", err)
	}

	// Nothing newer.
	res, err := w.app.client.UpdateMachine(ctx, &localv1.UpdateMachineRequest{MachineId: vpsID})
	if err != nil || res.Outcome != "current" || res.Version != "0.0.1" || res.Latest != "0.0.1" {
		t.Fatalf("nothing newer: %v %v", res, err)
	}

	// 0.0.2 while a session runs there.
	repo := gitRepo(t, map[string]string{"README.md": "# vps\n"})
	if _, err := w.app.client.AddProject(ctx, &localv1.AddProjectRequest{MachineId: vpsID, ProjectId: "demo", Path: repo}); err != nil {
		t.Fatal(err)
	}
	started := w.cli(time.Minute, "session", "start", "--project", "vps-1/demo", "-o", "json", "--prompt", "sleep 15s\nsay done")
	s := firstSession(started.stdout)
	if started.code != 0 || s.SessionID == "" {
		t.Fatalf("session start: %+v", started)
	}
	eventually(t, 30*time.Second, "the session running", func() bool { return w.get(s.SessionID).Status == "running" })
	releases.publish("0.0.2")
	res, err = w.app.client.UpdateMachine(ctx, &localv1.UpdateMachineRequest{MachineId: vpsID})
	if err != nil || res.Outcome != "waiting" || res.Busy != 1 || res.Latest != "0.0.2" {
		t.Fatalf("while a session runs: %v %v", res, err)
	}
	eventually(t, 30*time.Second, "its status says it waits", func() bool {
		m := machine(vpsID)
		return m != nil && m.Status.GetSelfUpdate().GetWaiting() == "0.0.2" && m.Status.GetSelfUpdate().GetAvailable() == "0.0.2"
	})
	if m := machine(vpsID); m == nil || m.Status.Version != "0.0.1" || w.get(s.SessionID).Status != "running" {
		t.Fatalf("updated under the session: %v", m.GetStatus().GetVersion())
	}
	eventually(t, 90*time.Second, "the session done", func() bool { return w.get(s.SessionID).Status == "idle" })
	eventually(t, 90*time.Second, "vps-1 back on 0.0.2", func() bool {
		m := machine(vpsID)
		return m != nil && m.Status.Version == "0.0.2"
	})
	if svc.starts() < 2 {
		t.Errorf("the service started it %d times", svc.starts())
	}
	if m := machine(vpsID); m.Status.GetSelfUpdate().GetWaiting() != "" || m.Status.GetSelfUpdate().GetAvailable() != "" {
		t.Errorf("after the update: %v", m.Status.GetSelfUpdate())
	}
	if out, _ := exec.Command(filepath.Join(bin, "aide"), "version").Output(); !strings.HasPrefix(string(out), "0.0.2") {
		t.Errorf("aide beside it: %q", out)
	}
	eventually(t, 30*time.Second, "no longer pending once connected", func() bool { return !update.Load(data).Pending })
	if st := update.Load(data); st.From != "0.0.1" || st.To != "0.0.2" || st.Failed != "" {
		t.Errorf("update state: %+v", st)
	}
	// The session goes on there, on the new version.
	if r := w.cli(time.Minute, "session", "send", s.SessionID, "--wait", "-o", "json", "--message", "say again"); r.code != 0 {
		t.Errorf("a turn after the update: %+v", r)
	}
}

// updatableMachine logs a machine in, name, on release v of releases: its
// programs in a folder of their own, run as its service would be (a
// systemd user unit, restarted whenever it exits), its automatic updates
// off so that only a device's ask updates it. It returns its id, data and
// programs' folders, and its service.
func updatableMachine(t *testing.T, w *ownerMac, releases *testReleases, name, v string, env []string) (id, data, bin string, svc *service) {
	t.Helper()
	bin = filepath.Join(w.tmp, name+"-bin")
	os.MkdirAll(bin, 0o755)
	for _, b := range []string{"aided", "aide"} {
		raw, err := os.ReadFile(filepath.Join(releases.dir, v, b+"-"+runtime.GOOS+"-"+runtime.GOARCH))
		if err != nil {
			t.Fatal(err)
		}
		os.WriteFile(filepath.Join(bin, b), raw, 0o755)
	}
	data = filepath.Join(w.tmp, name)
	login := run(t, append(slices.Clone(env), loginEnv()...), time.Minute, filepath.Join(bin, "aided"), "login", w.server, "--name", name, "--no-service", "--data-dir", data)
	if id = loggedInMachine(login.stdout); login.code != 0 || id == "" {
		t.Fatalf("aided login: %+v", login)
	}
	// Its service: the unit that runs it, and what systemd sets.
	config := filepath.Join(w.tmp, name+"-config")
	os.MkdirAll(filepath.Join(config, "systemd", "user"), 0o755)
	os.WriteFile(filepath.Join(config, "systemd", "user", "aided.service"), []byte("[Service]\nExecStart="+filepath.Join(bin, "aided")+" run --data-dir "+data+"\n"), 0o644)
	update.Edit(data, func(s *update.State) { s.Off = true })
	svc = supervise(t, filepath.Join(bin, "aided"), append(slices.Clone(env), "XDG_CONFIG_HOME="+config, "INVOCATION_ID=e2e"), "run", "--data-dir", data)
	return id, data, bin, svc
}

// service runs a program as systemd's Restart=always does: started again
// whenever it exits, until the test ends.
type service struct {
	mu  sync.Mutex
	n   int
	out bytes.Buffer
}

func (s *service) starts() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.n
}

func supervise(t *testing.T, bin string, env []string, args ...string) *service {
	s := &service{}
	done := make(chan struct{})
	var wg sync.WaitGroup
	var cur *exec.Cmd
	wg.Add(1)
	go func() {
		defer wg.Done()
		for {
			cmd := exec.Command(bin, args...)
			cmd.Env = append(os.Environ(), env...)
			ownGroup(cmd)
			s.mu.Lock()
			cmd.Stdout, cmd.Stderr = &lockedWriter{s}, &lockedWriter{s}
			err := cmd.Start()
			if err == nil {
				s.n++
				cur = cmd
			}
			s.mu.Unlock()
			if err == nil {
				cmd.Wait()
			}
			select {
			case <-done:
				return
			case <-time.After(200 * time.Millisecond):
			}
		}
	}()
	t.Cleanup(func() {
		close(done)
		s.mu.Lock()
		if cur != nil && cur.Process != nil {
			killGroup(cur.Process.Pid)
		}
		s.mu.Unlock()
		wg.Wait()
		if t.Failed() {
			s.mu.Lock()
			t.Logf("==== service output ====\n%s", s.out.String())
			s.mu.Unlock()
		}
	})
	return s
}

type lockedWriter struct{ s *service }

func (w *lockedWriter) Write(p []byte) (int, error) {
	w.s.mu.Lock()
	defer w.s.mu.Unlock()
	return w.s.out.Write(p)
}

// machineUpdateWorld is the desktop's machineupdate spec's (工单 #250):
// vps-1 online on 0.0.1, its service as the owner set it up, and 0.0.2 out.
func machineUpdateWorld(t *testing.T, f desktopFixture) {
	releases := newTestReleasesFor(t, "127.0.0.1", runtime.GOOS)
	for _, v := range []string{"0.0.1", "0.0.2"} {
		releases.add(t, v, nil)
	}
	releases.publish("0.0.1")
	id, _, _, _ := updatableMachine(t, f.owner, releases, "vps-1", "0.0.1", []string{"AIDE_FAKE_PROVIDERS=1"})
	eventually(t, 60*time.Second, "vps-1 online on 0.0.1", func() bool {
		res, err := f.owner.app.client.ListMachines(context.Background(), &localv1.ListMachinesRequest{})
		return err == nil && slices.ContainsFunc(res.Machines, func(m *localv1.Machine) bool {
			return m.MachineId == id && m.Online && m.Status.GetVersion() == "0.0.1"
		})
	})
	releases.publish("0.0.2")
}
