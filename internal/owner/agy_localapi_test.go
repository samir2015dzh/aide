package owner

import (
	"context"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"sync"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/local/v1/localv1connect"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/agyapp"
	"github.com/samir2015dzh/aide/internal/agyapp/agyfixture"
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp"
)

var (
	ownerFakeACPOnce sync.Once
	ownerFakeACPBin  string
	ownerFakeACPErr  error
)

func buildOwnerFakeACP(t *testing.T) string {
	t.Helper()
	ownerFakeACPOnce.Do(func() {
		dir, err := os.MkdirTemp("", "owner-fakeacp")
		if err != nil {
			ownerFakeACPErr = err
			return
		}
		ownerFakeACPBin = filepath.Join(dir, "fakeacp")
		if runtime.GOOS == "windows" {
			ownerFakeACPBin += ".exe"
		}
		if out, err := exec.Command("go", "build", "-o", ownerFakeACPBin, "../provider/acp/fakeacp").CombinedOutput(); err != nil {
			ownerFakeACPErr = err
			t.Log(string(out))
		}
	})
	if ownerFakeACPErr != nil {
		t.Fatal(ownerFakeACPErr)
	}
	return ownerFakeACPBin
}

type probeCounterProvider struct {
	mu     sync.Mutex
	probed int
}

func (p *probeCounterProvider) Name() string { return "codex" }

func (p *probeCounterProvider) Discover(_ context.Context) provider.Info {
	p.mu.Lock()
	p.probed++
	p.mu.Unlock()
	return provider.Info{Name: "codex", Available: true, LoggedIn: true}
}

func (p *probeCounterProvider) Start(_ context.Context, _ provider.StartSpec) (provider.Session, error) {
	return nil, os.ErrInvalid
}

func (p *probeCounterProvider) count() int {
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.probed
}

func initGitRepo(t *testing.T) string {
	t.Helper()
	dir := t.TempDir()
	run := func(args ...string) {
		t.Helper()
		cmd := exec.Command("git", args...)
		cmd.Dir = dir
		cmd.Env = append(os.Environ(),
			"GIT_AUTHOR_NAME=Test",
			"GIT_AUTHOR_EMAIL=test@example.com",
			"GIT_COMMITTER_NAME=Test",
			"GIT_COMMITTER_EMAIL=test@example.com",
		)
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, out)
		}
	}
	run("init", "-b", "main")
	if err := os.WriteFile(filepath.Join(dir, "README.md"), []byte("hello\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	run("add", "README.md")
	run("commit", "-m", "initial")
	return dir
}

func waitSessionIdle(t *testing.T, cli localv1connect.LocalServiceClient, sessionID string) *sessionv1.Session {
	t.Helper()
	deadline := time.Now().Add(15 * time.Second)
	for {
		res, err := cli.ListSessions(context.Background(), &localv1.ListSessionsRequest{Limit: 50})
		if err == nil && res != nil {
			for _, s := range res.Sessions {
				if s.SessionId != sessionID {
					continue
				}
				switch s.Status {
				case sessionv1.SessionStatus_SESSION_STATUS_IDLE:
					return s
				case sessionv1.SessionStatus_SESSION_STATUS_CRASHED:
					t.Fatalf("session %s crashed: %+v", sessionID, s)
				}
			}
		}
		if time.Now().After(deadline) {
			t.Fatalf("timed out waiting for session %s to reach IDLE", sessionID)
		}
		time.Sleep(15 * time.Millisecond)
	}
}

func exerciseLocalAntigravitySuite(
	t *testing.T,
	cli localv1connect.LocalServiceClient,
	machineID string,
	repoDir string,
	codexProbe *probeCounterProvider,
	archiveID string,
) {
	t.Helper()
	ctx := context.Background()

	// 1. AddProject + SetProjectAutoAllow + SetProjectIgnore + GetProjectIgnore + ListProjects (#210, #216).
	if _, err := cli.AddProject(ctx, &localv1.AddProjectRequest{
		MachineId:      machineID,
		ProjectId:      "demo",
		Path:           repoDir,
		DefaultBaseRef: "main",
		Workspace:      identityv1.Workspace_WORKSPACE_WORKTREE,
		Agents:         []string{"antigravity"},
	}); err != nil {
		t.Fatalf("AddProject: %v", err)
	}
	if _, err := cli.SetProjectAutoAllow(ctx, &localv1.SetProjectAutoAllowRequest{
		MachineId:    machineID,
		ProjectId:    "demo",
		AcpAutoAllow: "session",
	}); err != nil {
		t.Fatalf("SetProjectAutoAllow: %v", err)
	}
	if _, err := cli.SetProjectIgnore(ctx, &localv1.SetProjectIgnoreRequest{
		MachineId: machineID,
		ProjectId: "demo",
		Content:   "node_modules/\n*.secret\n",
	}); err != nil {
		t.Fatalf("SetProjectIgnore: %v", err)
	}
	ign, err := cli.GetProjectIgnore(ctx, &localv1.GetProjectIgnoreRequest{
		MachineId: machineID,
		ProjectId: "demo",
	})
	if err != nil || !ign.Exists || ign.Content != "node_modules/\n*.secret\n" {
		t.Fatalf("GetProjectIgnore = %+v, %v", ign, err)
	}

	projs, err := cli.ListProjects(ctx, &localv1.ListProjectsRequest{})
	if err != nil || len(projs.Projects) != 1 {
		t.Fatalf("ListProjects = %+v, %v", projs, err)
	}
	if p := projs.Projects[0]; p.AcpAutoAllow != "session" || !p.HasAntigravityIgnore {
		t.Fatalf("ListProjects project missing AcpAutoAllow/HasAntigravityIgnore: %+v", p)
	}

	// 2. SetAgentKickoffPack (#209) + targeted single-agent CheckAgents (#217).
	if _, err := cli.SetAgentKickoffPack(ctx, &localv1.SetAgentKickoffPackRequest{
		MachineId: machineID,
		Agent:     "antigravity",
		Enabled:   true,
	}); err != nil {
		t.Fatalf("SetAgentKickoffPack: %v", err)
	}
	// SetAgentQuotaWarmup (#222): kept on the machine, shown in its status;
	// a bad time refused.
	if _, err := cli.SetAgentQuotaWarmup(ctx, &localv1.SetAgentQuotaWarmupRequest{
		MachineId: machineID, Agent: "antigravity", Enabled: true, OnReset: true, DailyTimes: []string{"07:30"},
	}); err != nil {
		t.Fatalf("SetAgentQuotaWarmup: %v", err)
	}
	if _, err := cli.SetAgentQuotaWarmup(ctx, &localv1.SetAgentQuotaWarmupRequest{
		MachineId: machineID, Agent: "antigravity", Enabled: true, DailyTimes: []string{"25:00"},
	}); err == nil {
		t.Fatal("SetAgentQuotaWarmup took 25:00")
	}
	ms, err := cli.ListMachines(ctx, &localv1.ListMachinesRequest{})
	if err != nil {
		t.Fatalf("ListMachines: %v", err)
	}
	var qw *machinev1.QuotaWarmup
	for _, m := range ms.Machines {
		for _, a := range m.GetStatus().GetAgents() {
			if a.Name == "antigravity" {
				qw = a.QuotaWarmup
			}
		}
	}
	if !qw.GetEnabled() || !qw.GetOnReset() || len(qw.GetDailyTimes()) != 1 || qw.GetDailyTimes()[0] != "07:30" {
		t.Fatalf("its quota warm-up in status: %+v", qw)
	}
	beforeCodex := codexProbe.count()
	if _, err := cli.CheckAgents(ctx, &localv1.CheckAgentsRequest{
		MachineId: machineID,
		Agent:     "antigravity",
	}); err != nil {
		t.Fatalf("CheckAgents(Agent=antigravity): %v", err)
	}
	if afterCodex := codexProbe.count(); afterCodex != beforeCodex {
		t.Fatalf("targeted CheckAgents(antigravity) unexpectedly probed codex: before=%d after=%d", beforeCodex, afterCodex)
	}

	// 3. StartSession -> inherits AcpAutoAllow="session", then SetSessionAutoAllow("once") (#210).
	started, err := cli.StartSession(ctx, &localv1.StartSessionRequest{
		MachineId: machineID,
		Session: &sessionv1.StartSessionRequest{
			ProjectId: "demo",
			Agent:     "antigravity",
			Model:     "claude-sonnet-5-5",
			Prompt:    "tokens 1000 350 6000 1000\nsay uniqueLocalSuiteTokenTarget",
		},
	})
	if err != nil {
		t.Fatalf("StartSession: %v", err)
	}
	sid := started.Session.SessionId
	if started.Session.AcpAutoAllow != "session" {
		t.Fatalf("StartSession AcpAutoAllow = %q, want session", started.Session.AcpAutoAllow)
	}
	waitSessionIdle(t, cli, sid)

	updatedAllow, err := cli.SetSessionAutoAllow(ctx, &sessionv1.SetSessionAutoAllowRequest{
		SessionId:    sid,
		AcpAutoAllow: "once",
	})
	if err != nil || updatedAllow.Session.AcpAutoAllow != "once" {
		t.Fatalf("SetSessionAutoAllow = %+v, %v", updatedAllow, err)
	}

	// 4. GetSessionStats (#207) + SetSessionAutoWarmup + WarmSessionCache (#214).
	stats, err := cli.GetSessionStats(ctx, &sessionv1.GetSessionStatsRequest{SessionId: sid})
	if err != nil {
		t.Fatalf("GetSessionStats: %v", err)
	}
	if len(stats.Turns) != 1 || stats.CacheReadTokens != 6000 || stats.ReferenceCostUsd <= 0 {
		t.Fatalf("unexpected GetSessionStats: %+v", stats)
	}
	autoRes, err := cli.SetSessionAutoWarmup(ctx, &sessionv1.SetSessionAutoWarmupRequest{
		SessionId:  sid,
		AutoWarmup: true,
	})
	if err != nil || !autoRes.Session.GetCacheStatus().GetAutoWarmup() {
		t.Fatalf("SetSessionAutoWarmup = %+v, %v", autoRes, err)
	}
	warmRes, err := cli.WarmSessionCache(ctx, &sessionv1.WarmSessionCacheRequest{SessionId: sid})
	if err != nil || warmRes.Session.GetCacheStatus().GetWarmupCount() != 1 {
		t.Fatalf("WarmSessionCache = %+v, %v", warmRes, err)
	}

	// 5. ForkSession with ShareWorkspace=true and empty Prompt (Android one-tap branch, #206).
	forked, err := cli.ForkSession(ctx, &localv1.ForkSessionRequest{
		SessionId:      sid,
		Turn:           1,
		Prompt:         "",
		ShareWorkspace: true,
	})
	if err != nil {
		t.Fatalf("ForkSession(ShareWorkspace=true, Prompt=\"\"): %v", err)
	}
	forkDone := waitSessionIdle(t, cli, forked.Session.SessionId)
	if forkDone.ForkedFromSessionId != sid || !forkDone.ForkNative {
		t.Fatalf("unexpected forked session metadata: %+v", forkDone)
	}

	// 6. RescueSession (#211).
	rescued, err := cli.RescueSession(ctx, &localv1.RescueSessionRequest{
		SessionId: sid,
		Prompt:    "say rescued cleanly",
	})
	if err != nil {
		t.Fatalf("RescueSession: %v", err)
	}
	rescueDone := waitSessionIdle(t, cli, rescued.Session.SessionId)
	if rescueDone.RescuedFromSessionId != sid {
		t.Fatalf("RescuedFromSessionId = %q, want %q", rescueDone.RescuedFromSessionId, sid)
	}

	// 7. SearchAntigravitySessions (#208) merges archive hits and Aide-managed session hits.
	searchRes, err := cli.SearchAntigravitySessions(ctx, &localv1.SearchAntigravitySessionsRequest{
		Query: "SuiteTokenTarget",
		Scope: "all",
	})
	if err != nil {
		t.Fatalf("SearchAntigravitySessions: %v", err)
	}
	var sawArchive, sawManaged bool
	for _, entry := range searchRes.Hits {
		if entry.MachineId != machineID || entry.Hit == nil {
			t.Fatalf("unexpected search entry metadata: %+v", entry)
		}
		if entry.Hit.SessionId == archiveID && entry.Hit.IsAppSession {
			sawArchive = true
		}
		if entry.Hit.SessionId == sid && !entry.Hit.IsAppSession {
			sawManaged = true
		}
	}
	if !sawArchive || !sawManaged {
		t.Fatalf("SearchAntigravitySessions missing hits (sawArchive=%v sawManaged=%v): %+v", sawArchive, sawManaged, searchRes.Hits)
	}
}

func TestLocalServiceAntigravityOwnerModeEndToEnd(t *testing.T) {
	geminiHome := t.TempDir()
	t.Setenv("GEMINI_HOME", geminiHome)
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("FAKE_ACP_FORK", "1")
	t.Setenv("FAKE_ACP_MODELS", "gemini-4-carbon,claude-sonnet-5-5")

	const archiveID = "11111111-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
	t0 := time.Now().Add(-5 * time.Minute).UTC()
	agyDir := agyapp.FolderFor([]string{"GEMINI_HOME=" + geminiHome})
	agyfixture.DB(t, agyDir, archiveID, "file:///tmp/owner-standalone", [][2]any{
		{14, agyfixture.Step(19, 2, "inspect archiveSuiteTokenTarget", t0)},
		{15, agyfixture.Step(20, 1, "archiveSuiteTokenTarget verified", t0.Add(5*time.Second))},
	})

	repoDir := initGitRepo(t)
	bin := buildOwnerFakeACP(t)
	codex := &probeCounterProvider{}
	lim := machine.DefaultLimits()
	lim.IdleProcessTTL = time.Hour
	m, err := machine.Open(machine.Config{
		DataDir: t.TempDir(),
		Limits:  lim,
		Providers: map[string]provider.Provider{
			"antigravity": &acp.Provider{Agent: acp.Agent{Name: "antigravity", Command: "fakeacp", Args: []string{"acp"}}, Binary: bin},
			"codex":       codex,
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = m.Close() })
	<-m.CheckAgentsOnPurpose()

	dev, err := Open(Config{DataDir: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(dev.Close)
	o := dev.owner()

	settled := make(chan struct{})
	close(settled)
	ctx, cancel := context.WithCancel(context.Background())
	t.Cleanup(cancel)

	o.mu.Lock()
	o.ownerID = "ow_test_owner"
	o.localMachine = m
	o.mu.Unlock()

	o.rep.mu.Lock()
	o.rep.src = &sources{
		ctx:       ctx,
		cancel:    cancel,
		who:       "ow_test_owner",
		settled:   settled,
		isSettled: true,
		listed:    settled,
		feeds:     map[string]*feed{},
		rewatch:   make(chan chan struct{}),
	}
	o.rep.mu.Unlock()

	srv := httptest.NewServer(dev.LocalHandler())
	t.Cleanup(srv.Close)
	cli := localv1connect.NewLocalServiceClient(srv.Client(), srv.URL)

	exerciseLocalAntigravitySuite(t, cli, m.Local().MachineID(), repoDir, codex, archiveID)
}

func TestLocalServiceAntigravityMachineOnlyModeEndToEnd(t *testing.T) {
	geminiHome := t.TempDir()
	t.Setenv("GEMINI_HOME", geminiHome)
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("FAKE_ACP_FORK", "1")
	t.Setenv("FAKE_ACP_MODELS", "gemini-4-carbon,claude-sonnet-5-5")

	const archiveID = "22222222-bbbb-4bbb-8bbb-bbbbbbbbbbbb"
	t0 := time.Now().Add(-5 * time.Minute).UTC()
	agyDir := agyapp.FolderFor([]string{"GEMINI_HOME=" + geminiHome})
	agyfixture.DB(t, agyDir, archiveID, "file:///tmp/machonly-standalone", [][2]any{
		{14, agyfixture.Step(19, 2, "inspect machineOnlySuiteTokenTarget", t0)},
		{15, agyfixture.Step(20, 1, "machineOnlySuiteTokenTarget verified", t0.Add(5*time.Second))},
	})

	repoDir := initGitRepo(t)
	bin := buildOwnerFakeACP(t)
	codex := &probeCounterProvider{}
	lim := machine.DefaultLimits()
	lim.IdleProcessTTL = time.Hour
	m, err := machine.Open(machine.Config{
		DataDir: t.TempDir(),
		Limits:  lim,
		Providers: map[string]provider.Provider{
			"antigravity": &acp.Provider{Agent: acp.Agent{Name: "antigravity", Command: "fakeacp", Args: []string{"acp"}}, Binary: bin},
			"codex":       codex,
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = m.Close() })
	<-m.CheckAgentsOnPurpose()

	dev, err := Open(Config{DataDir: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(dev.Close)
	o := dev.owner()
	if err := o.st.set(kMachineOnly, []byte("1")); err != nil {
		t.Fatal(err)
	}
	o.mu.Lock()
	o.localMachine = m
	o.mu.Unlock()

	srv := httptest.NewServer(dev.LocalHandler())
	t.Cleanup(srv.Close)
	cli := localv1connect.NewLocalServiceClient(srv.Client(), srv.URL)

	exerciseLocalAntigravitySuite(t, cli, m.Local().MachineID(), repoDir, codex, archiveID)
}
