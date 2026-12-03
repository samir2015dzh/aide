//go:build linux || darwin

package machine

import (
	"context"
	"os/exec"
	"syscall"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/fake"
)

// pidAgent is the fake agent reporting pid as its process group: the
// number its real process had, which another process has once it ended.
type pidAgent struct {
	fake.Provider
	pid int
}

type pidSession struct {
	provider.Session
	pid int
}

func (p pidAgent) Start(ctx context.Context, spec provider.StartSpec) (provider.Session, error) {
	s, err := p.Provider.Start(ctx, spec)
	if err != nil {
		return nil, err
	}
	return pidSession{s, p.pid}, nil
}

func (s pidSession) Pgid() int { return s.pid }

// bystander is a process of this user unrelated to any session, leading a
// group of its own (as a terminal's shell does); exited is closed when it
// ends.
func bystander(t *testing.T) (pid int, exited chan struct{}) {
	t.Helper()
	c := exec.Command("/bin/sleep", "60")
	c.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	if err := c.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { c.Process.Kill() })
	exited = make(chan struct{})
	go func() { c.Wait(); close(exited) }()
	return c.Process.Pid, exited
}

// openAt opens the machine kept in dir, as aided starts.
func openAt(t *testing.T, dir string, lim Limits, prov provider.Provider) *Machine {
	t.Helper()
	n, err := Open(Config{DataDir: dir, Providers: map[string]provider.Provider{"fake": prov}, Limits: lim})
	if err != nil {
		t.Fatal(err)
	}
	n.Discover(context.Background())
	return n
}

var testClient = &Principal{Kind: PrincipalClient, ClientID: "c_test", Grant: &identityv1.Grant{GrantId: "g_test",
	MachineIds: []string{"*"}, ProjectIds: []string{"*"}, Agents: []string{"*"}}}

func statusOf(t *testing.T, n *Machine, id string) sessionv1.SessionStatus {
	t.Helper()
	sess, err := n.sessions.Get(testClient, id)
	if err != nil {
		t.Fatal(err)
	}
	return sess.Status
}

// An agent process that ended (let go while idle, or stopped as aided
// shut down) is no longer the session's: aided starting again kills
// nothing by its number, which another process may have by then, and the
// stored row forgets it (工单 #239 S-01).
func TestS01RecoverSparesProcessesOfEndedAgents(t *testing.T) {
	for _, how := range []string{"idle", "shutdown", "legacy row"} {
		t.Run(how, func(t *testing.T) {
			pid, exited := bystander(t)
			dir := t.TempDir()
			lim := DefaultLimits()
			if how == "idle" {
				lim.IdleProcessTTL = 50 * time.Millisecond
			}
			n := openAt(t, dir, lim, pidAgent{pid: pid})
			if err := n.st.PutProject(Project{ID: "demo", Path: testRepo(t), DefaultBaseRef: "HEAD"}); err != nil {
				t.Fatal(err)
			}
			sess, err := n.sessions.Start(context.Background(), testClient, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "say one"})
			if err != nil {
				t.Fatal(err)
			}
			id := sess.SessionId
			waitFor(t, "an idle session", func() bool { return statusOf(t, n, id) == idle })
			switch how {
			case "idle":
				n.sessions.janitorEvery = 20 * time.Millisecond
				ctx, cancel := context.WithCancel(context.Background())
				go n.sessions.Janitor(ctx)
				n.sessions.mu.Lock()
				l := n.sessions.live[id]
				n.sessions.mu.Unlock()
				waitFor(t, "the idle process to go", func() bool {
					l.mu.Lock()
					defer l.mu.Unlock()
					return l.sess == nil
				})
				cancel()
			case "legacy row":
				// Stored by an aided that neither cleared the group of an
				// ended agent nor kept when its leader started.
				n.sessions.closeProcesses()
				n.sessions.w.sync(writeOp{})
				r, err := n.st.Session(id)
				if err != nil {
					t.Fatal(err)
				}
				r.Pgid, r.PgidStart = pid, 0
				if err := putSession(n.st.db, r); err != nil {
					t.Fatal(err)
				}
			}
			n.Close()

			n = openAt(t, dir, lim, pidAgent{pid: pid})
			defer n.Close()
			if err := n.sessions.Recover(); err != nil {
				t.Fatal(err)
			}
			select {
			case <-exited:
				t.Fatal("recovery killed an unrelated process that has the ended agent's number")
			case <-time.After(300 * time.Millisecond):
			}
			n.sessions.w.sync(writeOp{})
			if r, err := n.st.Session(id); err != nil || r.Pgid != 0 {
				t.Fatalf("stored process group after recovery: %v %v", r.Pgid, err)
			}
		})
	}
}
