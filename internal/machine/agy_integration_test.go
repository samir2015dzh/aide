package machine

import (
	"context"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"
	"unicode/utf8"

	"connectrpc.com/connect"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/agyapp"
	"github.com/samir2015dzh/aide/internal/agyapp/agyfixture"
	"github.com/samir2015dzh/aide/internal/agyignore"
	"github.com/samir2015dzh/aide/internal/agytools"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp"
	"github.com/samir2015dzh/aide/internal/provider/claude"
)

// TestProjectAntigravityIgnoreAndWorktreeExclude (工单 #216):
//   - GetProjectIgnore / SetProjectIgnore read, write, remove when empty, and
//     enforce MaxBytes;
//   - ListProjects exposes HasAntigravityIgnore;
//   - Worktree sessions copy an untracked .antigravityignore from the project
//     root and exclude it via info/exclude so git status stays clean and
//     per-turn Snapshot commits never include .antigravityignore.
func TestProjectAntigravityIgnoreAndWorktreeExclude(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	proj, err := h.n.st.Project("demo")
	if err != nil || proj == nil {
		t.Fatalf("project demo: %v", err)
	}

	got, err := h.n.GetProjectIgnore("demo")
	if err != nil || got.Exists || got.Content != "" {
		t.Fatalf("initial GetProjectIgnore = %+v, %v", got, err)
	}
	projs, err := (&machineService{n: h.n}).projects(ctx, owner, false)
	if err != nil || len(projs.Projects) != 1 || projs.Projects[0].HasAntigravityIgnore {
		t.Fatalf("initial HasAntigravityIgnore: %+v, %v", projs, err)
	}

	// Oversized content is rejected.
	big := strings.Repeat("a", agyignore.MaxBytes+1)
	if _, err := h.n.SetProjectIgnore("demo", big); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("expected InvalidArgument for oversized ignore file, got %v", err)
	}

	rules := "# secrets and heavy outputs\nsecret_dir/\n*.pem\n"
	setRes, err := h.n.SetProjectIgnore("demo", rules)
	if err != nil || !setRes.Exists {
		t.Fatalf("SetProjectIgnore = %+v, %v", setRes, err)
	}
	got, err = h.n.GetProjectIgnore("demo")
	if err != nil || !got.Exists || got.Content != rules {
		t.Fatalf("GetProjectIgnore after set = %+v, %v", got, err)
	}
	projs, err = (&machineService{n: h.n}).projects(ctx, owner, false)
	if err != nil || !projs.Projects[0].HasAntigravityIgnore {
		t.Fatalf("HasAntigravityIgnore after set: %+v, %v", projs, err)
	}

	// Start a worktree session that modifies tracked work: .antigravityignore
	// is copied into the worktree, invisible to git status, and not committed.
	sid := h.start("write edited.txt hello\nsay done")
	h.wait(sid, idle)
	wt := h.s.ws.Path(sid)
	wtIgnore, err := os.ReadFile(filepath.Join(wt, agyignore.FileName))
	if err != nil || string(wtIgnore) != rules {
		t.Fatalf("worktree .antigravityignore = %q, err=%v", wtIgnore, err)
	}
	stCmd := exec.Command("git", "-C", wt, "status", "--porcelain")
	stOut, err := stCmd.CombinedOutput()
	if err != nil || strings.TrimSpace(string(stOut)) != "" {
		t.Fatalf("worktree git status polluted: %q (err=%v)", stOut, err)
	}
	showCmd := exec.Command("git", "-C", wt, "show", "--name-only", "--format=", "HEAD")
	showOut, err := showCmd.CombinedOutput()
	if err != nil || strings.Contains(string(showOut), agyignore.FileName) {
		t.Fatalf("Snapshot committed .antigravityignore: %q (err=%v)", showOut, err)
	}

	// Clearing with whitespace removes the file on disk.
	setRes, err = h.n.SetProjectIgnore("demo", "   \n\t ")
	if err != nil || setRes.Exists {
		t.Fatalf("SetProjectIgnore(clear) = %+v, %v", setRes, err)
	}
	if _, err := os.Stat(filepath.Join(proj.Path, agyignore.FileName)); !os.IsNotExist(err) {
		t.Fatalf("expected .antigravityignore removed, stat err=%v", err)
	}
}

type autoAllowMockSession struct {
	provider.Session
	mu     sync.Mutex
	scopes []string
}

func (m *autoAllowMockSession) SetAutoAllow(scope string) {
	m.mu.Lock()
	m.scopes = append(m.scopes, scope)
	m.mu.Unlock()
}

type autoAllowProvider struct {
	recorder
	mu   sync.Mutex
	last *autoAllowMockSession
}

func (p *autoAllowProvider) Start(ctx context.Context, spec provider.StartSpec) (provider.Session, error) {
	ps, err := p.recorder.Start(ctx, spec)
	if err != nil {
		return nil, err
	}
	evCh := make(chan provider.Event, 32)
	evCh <- provider.Event{Kind: provider.EventRef, Ref: "ref-auto-1"}
	evCh <- provider.Event{
		Kind:     provider.EventToolCall,
		CallID:   "call-ro-1",
		ToolKind: provider.ToolRead,
		ToolName: "read_file",
		Summary:  "Read README.md",
		Decision: &provider.Decision{Allow: true, Reason: "auto-allow:read_workspace"},
	}
	evCh <- provider.Event{
		Kind:    provider.EventToolResult,
		CallID:  "call-ro-1",
		Summary: "ok",
	}
	go func() {
		for e := range ps.Events() {
			evCh <- e
		}
		close(evCh)
	}()
	wrapped := &autoAllowMockSession{Session: &withEvents{ps, evCh}}
	p.mu.Lock()
	p.last = wrapped
	p.mu.Unlock()
	return wrapped, nil
}

// TestACPAutoAllowAndToolTraceAndKVCleanup (工单 #210, #199):
//   - Project default auto-allow is inherited by new sessions unless overridden;
//   - SetSessionAutoAllow updates live running sessions and persists metadata;
//   - ToolCall events persist Decision.Reason even when Allow == true;
//   - DeleteSession removes session_meta/<id> and DeleteProject removes project_auto_allow/<id>.
func TestACPAutoAllowAndToolTraceAndKVCleanup(t *testing.T) {
	ap := &autoAllowProvider{}
	lim := DefaultLimits()
	lim.IdleProcessTTL = time.Hour
	h := newHarnessWith(t, lim, map[string]provider.Provider{"antigravity": ap})
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	h.p = owner

	if _, err := normalizeAutoAllowScope("bogus"); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("expected InvalidArgument on bogus scope, got %v", err)
	}

	// Set project-level auto-allow to "session".
	if _, err := h.n.execAdmin(ctx, &identityv1.AdminCommand{
		Command: &identityv1.AdminCommand_SetProjectAutoAllow{
			SetProjectAutoAllow: &identityv1.SetProjectAutoAllow{ProjectId: "demo", AcpAutoAllow: "session"},
		},
	}); err != nil {
		t.Fatalf("SetProjectAutoAllow: %v", err)
	}
	projs, _ := (&machineService{n: h.n}).projects(ctx, owner, false)
	if len(projs.Projects) != 1 || projs.Projects[0].AcpAutoAllow != "session" {
		t.Fatalf("Project.AcpAutoAllow = %+v", projs.Projects)
	}

	// Session inheriting project default ("session").
	s1, err := h.s.Start(ctx, owner, &sessionv1.StartSessionRequest{
		ProjectId: "demo",
		Agent:     "antigravity",
		Prompt:    "say hello",
	})
	if err != nil || s1.AcpAutoAllow != "session" {
		t.Fatalf("Start inheriting project auto-allow = %+v, %v", s1, err)
	}
	h.wait(s1.SessionId, idle)
	if got := ap.spec(0).ACPAutoAllow; got != "session" {
		t.Fatalf("StartSpec.ACPAutoAllow = %q, want session", got)
	}

	// Verify ToolCall.Reason is persisted on allowed calls!
	var sawReason string
	for _, ev := range h.events(s1.SessionId) {
		if tc := ev.GetToolCall(); tc != nil && tc.CallId == "call-ro-1" {
			if tc.Decision != "allow" {
				t.Fatalf("ToolCall.Decision = %q, want allow", tc.Decision)
			}
			sawReason = tc.Reason
		}
	}
	if sawReason != "auto-allow:read_workspace" {
		t.Fatalf("ToolCall.Reason = %q, want auto-allow:read_workspace", sawReason)
	}

	// Live SetSessionAutoAllow updates idle kept process and persisted metadata.
	updated, err := h.s.SetAutoAllow(ctx, owner, s1.SessionId, "once")
	if err != nil || updated.AcpAutoAllow != "once" {
		t.Fatalf("SetAutoAllow(once) = %+v, %v", updated, err)
	}
	ap.mu.Lock()
	scopes := append([]string(nil), ap.last.scopes...)
	ap.mu.Unlock()
	if len(scopes) != 1 || scopes[0] != "once" {
		t.Fatalf("live SetAutoAllow scopes = %v, want [once]", scopes)
	}

	// Explicit "off" override on Start ignores project default.
	s2, err := h.s.Start(ctx, owner, &sessionv1.StartSessionRequest{
		ProjectId:    "demo",
		Agent:        "antigravity",
		Prompt:       "say off",
		AcpAutoAllow: "off",
	})
	if err != nil || s2.AcpAutoAllow != "" {
		t.Fatalf("Start with off override = %+v, %v", s2, err)
	}
	h.wait(s2.SessionId, idle)
	_, _ = h.s.Archive(ctx, owner, s2.SessionId)

	// Archive and delete s1 -> session_meta/<s1> must be completely removed from kv.
	if _, err := h.s.Archive(ctx, owner, s1.SessionId); err != nil {
		t.Fatalf("Archive: %v", err)
	}
	if b, _ := h.n.st.Get(sessionMetaKey(s1.SessionId)); len(b) == 0 {
		t.Fatalf("expected session_meta stored before delete")
	}
	if err := h.s.Delete(ctx, owner, s1.SessionId); err != nil {
		t.Fatalf("Delete: %v", err)
	}
	if b, _ := h.n.st.Get(sessionMetaKey(s1.SessionId)); b != nil {
		t.Fatalf("session_meta leaked after DeleteSession: %q", b)
	}

	// DeleteProject removes project_auto_allow/demo from kv.
	_ = h.s.Delete(ctx, owner, s2.SessionId)
	if err := h.n.st.DeleteProject("demo"); err != nil {
		t.Fatalf("DeleteProject: %v", err)
	}
	if b, _ := h.n.st.Get(projectAutoAllowKey("demo")); b != nil {
		t.Fatalf("project_auto_allow leaked after DeleteProject: %q", b)
	}
}

// TestAntigravityKickoffPack (工单 #209):
//   - Defaults to true for "antigravity" and exposes KickoffPack + KickoffGuidance on AgentStatus;
//   - Injects bounded <= 1500B <antigravity_kickoff_pack> into spec.Prompt on turn 1 while keeping UserMessage.Text clean;
//   - Filters out .antigravityignore-matched paths from the snapshot tree;
//   - Injects nothing when disabled via SetAgentKickoffPack.
func TestAntigravityKickoffPack(t *testing.T) {
	rec := &recorder{}
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"antigravity": rec})
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	h.p = owner
	<-h.n.CheckAgents(false, AgentsOnce)

	proj, _ := h.n.st.Project("demo")
	if err := os.MkdirAll(filepath.Join(proj.Path, "ignored_secrets"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(proj.Path, "ignored_secrets", "key.txt"), []byte("nope"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(proj.Path, "Makefile"), []byte("build:\n\tgo build ./...\ntest:\n\tgo test ./...\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := h.n.SetProjectIgnore("demo", "ignored_secrets/\n"); err != nil {
		t.Fatal(err)
	}

	st := agentRow(h.n.Status(), "antigravity")
	if st == nil || !st.KickoffPack || !strings.Contains(st.KickoffGuidance, "batch_search") || !strings.Contains(st.KickoffGuidance, ".antigravityignore") {
		t.Fatalf("AgentStatus kickoff fields = %+v", st)
	}

	s1, err := h.s.Start(ctx, owner, &sessionv1.StartSessionRequest{
		ProjectId: "demo",
		Agent:     "antigravity",
		Prompt:    "say first",
	})
	if err != nil {
		t.Fatal(err)
	}
	h.wait(s1.SessionId, idle)

	gotPrompt := rec.spec(0).Prompt
	if !strings.HasPrefix(gotPrompt, "<antigravity_kickoff_pack>\n") || !strings.HasSuffix(gotPrompt, "</antigravity_kickoff_pack>\n\nsay first") {
		t.Fatalf("unexpected injected prompt:\n%s", gotPrompt)
	}
	packOnly := strings.TrimSuffix(gotPrompt, "\n\nsay first")
	if !utf8.ValidString(packOnly) || len(packOnly) > MaxKickoffPackBytes {
		t.Fatalf("kickoff pack size = %d (validUTF8=%v), want <= %d", len(packOnly), utf8.ValidString(packOnly), MaxKickoffPackBytes)
	}
	if strings.Contains(packOnly, "ignored_secrets") {
		t.Fatalf("kickoff pack leaked .antigravityignored directory:\n%s", packOnly)
	}
	if u := h.userTexts(s1.SessionId); len(u) != 1 || u[0] != "say first" {
		t.Fatalf("UserMessage.Text was modified by kickoff pack: %q", u)
	}

	// Disable kickoff pack -> Turn 1 of a new session receives raw prompt only.
	if _, err := h.n.execAdmin(ctx, &identityv1.AdminCommand{
		Command: &identityv1.AdminCommand_SetAgentKickoffPack{
			SetAgentKickoffPack: &identityv1.SetAgentKickoffPack{Agent: "antigravity", Enabled: false},
		},
	}); err != nil {
		t.Fatal(err)
	}
	if st := agentRow(h.n.Status(), "antigravity"); st.KickoffPack {
		t.Fatalf("expected KickoffPack=false after disabling")
	}
	s2, err := h.s.Start(ctx, owner, &sessionv1.StartSessionRequest{
		ProjectId: "demo",
		Agent:     "antigravity",
		Prompt:    "say plain",
	})
	if err != nil {
		t.Fatal(err)
	}
	h.wait(s2.SessionId, idle)
	if got2 := rec.spec(1).Prompt; got2 != "say plain" {
		t.Fatalf("disabled kickoff still modified prompt: %q", got2)
	}
}

// TestMessageMCPBatchToolsAndOutputSlimming (工单 #212, #213):
//   - ToolWhoAmI exposes Agent, WorkDir, ProjectDir, Mode, SpillDir;
//   - ServeMessageMCP registers batch_search, quick_outline, apply_edits (with
//     verify command enabled in danger-full-access mode);
//   - Explicit access to a .antigravityignored file logs session.ignore_access;
//   - Large tool outputs (> 8.8 KB) for Antigravity are slimmed with full spill file saved.
func TestMessageMCPBatchToolsAndOutputSlimming(t *testing.T) {
	rec := &recorder{}
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"antigravity": rec})
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	go h.n.serveSessionTools(ctx)
	for i := 0; i < 100; i++ {
		h.n.tools.mu.Lock()
		ready := h.n.tools.path != ""
		h.n.tools.mu.Unlock()
		if ready {
			break
		}
		time.Sleep(5 * time.Millisecond)
	}

	owner := &Principal{Kind: PrincipalOwner}
	h.p = owner
	h.n.offered("antigravity", provider.Offers{Modes: []provider.Mode{{ID: "danger-full-access", Name: "Full access"}}})
	proj, _ := h.n.st.Project("demo")
	_, _ = h.n.SetProjectIgnore("demo", "secret.env\n")

	sess, err := h.s.Start(ctx, owner, &sessionv1.StartSessionRequest{
		ProjectId: "demo",
		Agent:     "antigravity",
		Mode:      "danger-full-access",
		Prompt:    "say mcp",
	})
	if err != nil {
		t.Fatal(err)
	}
	h.wait(sess.SessionId, idle)
	wt := h.s.ws.Path(sess.SessionId)

	// Write a secret ignored file and a > 16 KB source file in the worktree.
	if err := os.WriteFile(filepath.Join(wt, "secret.env"), []byte("API_TOKEN=xyz\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	var bigLines strings.Builder
	for i := 0; i < 300; i++ {
		wordA := fmt.Sprintf("%c%c%c", 'a'+i%26, 'a'+(i/3)%26, 'a'+(i/7)%26)
		wordB := fmt.Sprintf("%c%c%c%c", 'a'+(i*5)%26, 'a'+(i*11)%26, 'a'+(i*13)%26, 'a'+(i*17)%26)
		fmt.Fprintf(&bigLines, "symbol_%s :: handler_%s { payload_identifier_%s_%s }\n", wordA, wordB, wordB, wordA)
	}
	if err := os.WriteFile(filepath.Join(wt, "large.txt"), []byte(bigLines.String()), 0o644); err != nil {
		t.Fatal(err)
	}

	mcps := h.n.mcpServers(sess.SessionId)
	if len(mcps) != 1 {
		t.Fatalf("mcpServers = %+v", mcps)
	}
	sock, tok := mcps[0].Env["AIDE_TOOLS_SOCKET"], mcps[0].Env["AIDE_TOOLS_TOKEN"]
	if sock == "" || tok == "" {
		t.Fatalf("missing AIDE_TOOLS_SOCKET/TOKEN in mcp env: %+v", mcps[0].Env)
	}
	t.Setenv("AIDE_TOOLS_SOCKET", sock)
	t.Setenv("AIDE_TOOLS_TOKEN", tok)

	serverTr, clientTr := mcp.NewInMemoryTransports()
	mcpDone := make(chan error, 1)
	go func() {
		mcpDone <- serveMessageMCPTransport(ctx, serverTr)
	}()

	cli := mcp.NewClient(&mcp.Implementation{Name: "test-client", Version: "1.0.0"}, nil)
	cliSess, err := cli.Connect(ctx, clientTr, nil)
	if err != nil {
		t.Fatalf("mcp client connect: %v", err)
	}
	defer func() {
		_ = cliSess.Close()
		<-mcpDone
	}()

	listed, err := cliSess.ListTools(ctx, nil)
	if err != nil {
		t.Fatalf("ListTools: %v", err)
	}
	var toolNames []string
	for _, tl := range listed.Tools {
		toolNames = append(toolNames, tl.Name)
	}
	for _, wantTool := range []string{"message_send", "message_contacts", "batch_search", "quick_outline", "apply_edits"} {
		if !slices.Contains(toolNames, wantTool) {
			t.Fatalf("ListTools missing %q: %v", wantTool, toolNames)
		}
	}

	// Explicit search targeting secret.env triggers /ignore/trace -> session.ignore_access audit.
	ignoreRes, err := cliSess.CallTool(ctx, &mcp.CallToolParams{
		Name: "batch_search",
		Arguments: map[string]any{
			"queries": []map[string]any{{"type": "text", "pattern": "API_TOKEN", "path": "secret.env"}},
		},
	})
	if err != nil || ignoreRes.IsError {
		t.Fatalf("batch_search on secret.env: err=%v res=%+v", err, ignoreRes)
	}
	if recs := h.auditOf("session.ignore_override"); len(recs) == 0 || recs[0].Action != "batch_search" || recs[0].Detail != "secret.env" {
		t.Fatalf("expected session.ignore_override audit record on explicit ignored path access, got %+v", recs)
	}

	// Large output through apply_edits with verify shell command (> 15 KB) is slimmed <= MaxInlineBytes and writes a spill file!
	bigRes, err := cliSess.CallTool(ctx, &mcp.CallToolParams{
		Name: "apply_edits",
		Arguments: map[string]any{
			"edits":  []map[string]any{{"path": "edited.txt", "create": "ok\n"}},
			"verify": "cat large.txt",
		},
	})
	if err != nil || bigRes.IsError {
		t.Fatalf("apply_edits with verify: err=%v res=%+v", err, bigRes)
	}
	txt := bigRes.Content[0].(*mcp.TextContent).Text
	if len(txt) > agytools.MaxInlineBytes || !strings.Contains(txt, "spill") {
		t.Fatalf("expected slimmed output <= %d with spill reference, len=%d text=%q", agytools.MaxInlineBytes, len(txt), txt[:min(240, len(txt))])
	}
	spillDir := filepath.Join(h.n.cfg.DataDir, "sessions", sess.SessionId, "tmp", "spill")
	entries, err := os.ReadDir(spillDir)
	if err != nil || len(entries) == 0 {
		t.Fatalf("expected spill file in %s: entries=%v err=%v", spillDir, entries, err)
	}
	_ = proj
}

// TestAntigravityArchiveStatsAndSearch (工单 #207, #208):
//   - AntigravitySessions deduplicates Aide-managed ProviderRefs and managed worktrees;
//   - ReadAntigravitySession attaches AntigravitySessionStats;
//   - GetSessionStats computes per-turn token/cache/latency/reference-cost stats;
//   - SearchAntigravitySessions merges archive hits and Aide-managed Antigravity session hits.
func TestAntigravityArchiveStatsAndSearch(t *testing.T) {
	geminiHome := t.TempDir()
	t.Setenv("GEMINI_HOME", geminiHome)
	agyDir := agyapp.FolderFor([]string{"GEMINI_HOME=" + geminiHome})

	const (
		appOnlyID   = "aaaaaaaa-1111-4111-8111-111111111111"
		managedRef  = "bbbbbbbb-2222-4222-8222-222222222222"
		worktreeApp = "cccccccc-3333-4333-8333-333333333333"
	)
	t0 := time.Now().Add(-10 * time.Minute).UTC()
	agyfixture.DB(t, agyDir, appOnlyID, "file:///tmp/standalone-proj", [][2]any{
		{14, agyfixture.Step(19, 2, "optimize uniqueArchiveTokenTarget", t0)},
		{15, agyfixture.Step(20, 1, "refactored uniqueArchiveTokenTarget cleanly", t0.Add(10*time.Second))},
	})
	agyfixture.DB(t, agyDir, managedRef, "file:///tmp/managed-proj", [][2]any{
		{14, agyfixture.Step(19, 2, "managed duplicate", t0)},
		{15, agyfixture.Step(20, 1, "managed reply", t0.Add(5*time.Second))},
	})

	bin := fakeACP(t)
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("FAKE_ACP_MODELS", "gemini-4-carbon,claude-sonnet-5-5")
	prov := &acp.Provider{Agent: acp.Agent{Name: "antigravity", Command: "fakeacp", Args: []string{"acp"}}, Binary: bin}
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"antigravity": prov})
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	h.p = owner

	// Create an archive entry whose workspace points inside Aide's managed worktrees root.
	agyfixture.DB(t, agyDir, worktreeApp, "file:///"+strings.TrimPrefix(filepath.ToSlash(filepath.Join(h.s.ws.root, "s_wt_dummy")), "/"), [][2]any{
		{14, agyfixture.Step(19, 2, "worktree duplicate", t0)},
		{15, agyfixture.Step(20, 1, "worktree reply", t0.Add(5*time.Second))},
	})

	// Start an Aide-managed Antigravity session and also seed managedRef on a second stored row.
	s1, err := h.s.Start(ctx, owner, &sessionv1.StartSessionRequest{
		ProjectId: "demo",
		Agent:     "antigravity",
		Model:     "gemini-4-carbon",
		Prompt:    "tokens 4000 300 3200 400\nsay uniqueManagedTokenTarget",
	})
	if err != nil {
		t.Fatal(err)
	}
	h.wait(s1.SessionId, idle)

	// Record managedRef on another session so AntigravitySessions deduplicates it.
	if err := putSession(h.n.st.db, &sessionRow{
		ID: "s_dedup_ref", ProjectID: "demo", Agent: "antigravity",
		Status: sessionv1.SessionStatus_SESSION_STATUS_IDLE, CreatedBy: "owner",
		ProviderRef: managedRef, Progress: &sessionv1.SessionProgress{},
		CreatedAt: t0, UpdatedAt: t0,
	}); err != nil {
		t.Fatal(err)
	}

	listed := h.n.AntigravitySessions()
	if len(listed.Sessions) != 1 || listed.Sessions[0].SessionId != appOnlyID {
		t.Fatalf("AntigravitySessions dedup failed: got %+v, want only %s", listed.Sessions, appOnlyID)
	}

	readApp, err := h.n.ReadAntigravitySession(&machinev1.ReadAntigravitySessionRequest{SessionId: appOnlyID})
	if err != nil || readApp.Stats == nil || readApp.Session.SessionId != appOnlyID {
		t.Fatalf("ReadAntigravitySession = %+v, %v", readApp, err)
	}

	stats, err := h.s.SessionStats(ctx, owner, s1.SessionId)
	if err != nil {
		t.Fatalf("SessionStats: %v", err)
	}
	if len(stats.Turns) != 1 || stats.CacheReadTokens != 3200 || stats.CacheWriteTokens != 400 || stats.ReferenceCostUsd <= 0 {
		t.Fatalf("unexpected SessionStats: %+v", stats)
	}
	if cost, ok := h.n.estimateTurnCost("antigravity", "gemini-4-carbon", 10_000, 1_000); !ok || cost <= 0 {
		t.Fatalf("estimateTurnCost(antigravity) = (%v, %v), want >0", cost, ok)
	}

	// Cross-session search finds both appOnlyID and s1, while skipping deduplicated managedRef/worktreeApp.
	hits := h.n.SearchAntigravitySessions(&machinev1.SearchAntigravitySessionsRequest{Query: "TokenTarget", Scope: "all"})
	var gotApp, gotManaged bool
	for _, hit := range hits.Hits {
		if hit.SessionId == appOnlyID && hit.IsAppSession {
			gotApp = true
		}
		if hit.SessionId == s1.SessionId && !hit.IsAppSession {
			gotManaged = true
		}
		if hit.SessionId == managedRef || hit.SessionId == worktreeApp {
			t.Fatalf("deduplicated session leaked into SearchAntigravitySessions: %+v", hit)
		}
	}
	if !gotApp || !gotManaged {
		t.Fatalf("SearchAntigravitySessions hits = %+v (gotApp=%v gotManaged=%v)", hits.Hits, gotApp, gotManaged)
	}
}

// TestNativeACPForkAndSharedWorkspaceBranch (工单 #206):
//   - Fork with ShareWorkspace=true from latest completed turn on a fork-capable
//     ACP agent shares the workspace directory (keeping dirty files without
//     creating a new worktree), invokes ACP session/fork (ForkNative=true), and
//     archiving the parent keeps the shared directory intact;
//   - Fork from an earlier turn (turn < done) sets ForkNative=false and prepends
//     a structured turn-history summary.
func TestNativeACPForkAndSharedWorkspaceBranch(t *testing.T) {
	bin := fakeACP(t)
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("FAKE_ACP_FORK", "1")
	prov := &acp.Provider{Agent: acp.Agent{Name: "antigravity", Command: "fakeacp", Args: []string{"acp"}}, Binary: bin}
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"antigravity": prov})
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	h.p = owner
	<-h.n.CheckAgentsOnPurpose()

	s1, err := h.s.Start(ctx, owner, &sessionv1.StartSessionRequest{
		ProjectId: "demo",
		Agent:     "antigravity",
		Mode:      "danger-full-access",
		Prompt:    "write committed.txt v1\nsay turn1",
	})
	if err != nil {
		t.Fatal(err)
	}
	h.wait(s1.SessionId, idle)
	h.send(s1.SessionId, "say turn2")
	h.wait(s1.SessionId, idle)

	// Create an uncommitted dirty file in s1's worktree.
	srcWT := h.s.ws.Path(s1.SessionId)
	if err := os.WriteFile(filepath.Join(srcWT, "dirty.txt"), []byte("uncommitted\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	// 1. Latest-turn shared-workspace branch -> native ACP session/fork!
	forkLatest, err := h.s.Fork(ctx, owner, &sessionv1.ForkSessionRequest{
		SessionId:      s1.SessionId,
		Turn:           2,
		Prompt:         "history",
		ShareWorkspace: true,
	})
	if err != nil {
		t.Fatalf("Fork(latest, ShareWorkspace): %v", err)
	}
	gotLatest := h.wait(forkLatest.SessionId, idle)
	if !gotLatest.ForkNative || gotLatest.ForkedFromSessionId != s1.SessionId || gotLatest.ForkedFromTurn != 2 {
		t.Fatalf("expected native fork lineage, got %+v", gotLatest)
	}
	if !strings.Contains(gotLatest.Result, "history: 3 turns") {
		t.Fatalf("expected inherited 2 turns + 1 = 3 turns in fakeacp, got %q", gotLatest.Result)
	}
	forkRow, _ := h.n.st.Session(forkLatest.SessionId)
	if forkRow.Workspace != identityv1.Workspace_WORKSPACE_IN_PLACE || forkRow.Worktree != srcWT {
		t.Fatalf("expected shared workspace %q, got mode=%v wt=%q", srcWT, forkRow.Workspace, forkRow.Worktree)
	}

	// 2. Earlier-turn shared-workspace branch (turn 1 of 2) -> ForkNative=false + history summary.
	forkEarlier, err := h.s.Fork(ctx, owner, &sessionv1.ForkSessionRequest{
		SessionId:      s1.SessionId,
		Turn:           1,
		Prompt:         "say branched-early",
		ShareWorkspace: true,
	})
	if err != nil {
		t.Fatalf("Fork(earlier, ShareWorkspace): %v", err)
	}
	gotEarlier := h.wait(forkEarlier.SessionId, idle)
	if gotEarlier.ForkNative || gotEarlier.ForkedFromSessionId != s1.SessionId || gotEarlier.ForkedFromTurn != 1 {
		t.Fatalf("expected non-native fork lineage for turn 1 of 2, got %+v", gotEarlier)
	}

	// Archiving parent s1 while child shares srcWT must NOT delete srcWT!
	if _, err := h.s.Archive(ctx, owner, s1.SessionId); err != nil {
		t.Fatalf("Archive(s1): %v", err)
	}
	if got := readText(t, filepath.Join(srcWT, "dirty.txt")); got != "uncommitted\n" {
		t.Fatalf("shared workspace dirty.txt lost after parent archive: %q", got)
	}
}

// TestSessionRescueAndProviderErrorRecycle (工单 #211):
//   - PROVIDER_ERROR on Antigravity recycles the broken agent process while keeping ProviderRef;
//   - RescueSession reconstructs a bounded <= 5800B secret-redacted brief, preserves committed + dirty files,
//     emits SessionRescued, sets RescuedFromSessionId, and leaves the original session untouched.
func TestSessionRescueAndProviderErrorRecycle(t *testing.T) {
	bin := fakeACP(t)
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	lim := DefaultLimits()
	lim.IdleProcessTTL = time.Hour
	prov := &acp.Provider{Agent: acp.Agent{Name: "antigravity", Command: "fakeacp", Args: []string{"acp"}}, Binary: bin}
	h := newHarnessWith(t, lim, map[string]provider.Provider{"antigravity": prov})
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	h.p = owner

	s1, err := h.s.Start(ctx, owner, &sessionv1.StartSessionRequest{
		ProjectId: "demo",
		Agent:     "antigravity",
		Mode:      "danger-full-access",
		Prompt:    "write saved.txt step1\nsay finished step 1 with sk-ant-api03-secretsecretsecretsecret123456",
	})
	if err != nil {
		t.Fatal(err)
	}
	h.wait(s1.SessionId, idle)

	// Trigger a provider error on turn 2: process must be recycled while ProviderRef stays.
	h.send(s1.SessionId, "fail Internal Server Error: HTTP 500 upstream provider failure")
	afterFail := h.wait(s1.SessionId, idle)
	if afterFail.ProviderSessionRef == "" {
		t.Fatalf("expected ProviderSessionRef preserved on PROVIDER_ERROR")
	}
	if h.agentRunning(s1.SessionId) {
		t.Fatalf("expected broken Antigravity process recycled on PROVIDER_ERROR")
	}

	// Leave an uncommitted file in s1's worktree before rescuing.
	origWT := h.s.ws.Path(s1.SessionId)
	if err := os.WriteFile(filepath.Join(origWT, "wip.txt"), []byte("half-written\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	rec := &recorder{}
	h.n.mu.Lock()
	h.n.cfg.Providers["antigravity"] = rec
	h.n.mu.Unlock()

	rescued, err := h.s.Rescue(ctx, owner, &sessionv1.RescueSessionRequest{
		SessionId:      s1.SessionId,
		IdempotencyKey: "rescue-key-1",
	})
	if err != nil {
		t.Fatalf("Rescue: %v", err)
	}
	if rescued.RescuedFromSessionId != s1.SessionId {
		t.Fatalf("RescuedFromSessionId = %q, want %q", rescued.RescuedFromSessionId, s1.SessionId)
	}
	h.wait(rescued.SessionId, idle)

	// Verify dirty + committed files exist in the rescued worktree, and original worktree is untouched.
	newWT := h.s.ws.Path(rescued.SessionId)
	if newWT == origWT {
		t.Fatalf("expected isolated worktree for rescued session, got same %q", newWT)
	}
	if got := readText(t, filepath.Join(newWT, "saved.txt")); got != "step1\n" {
		t.Fatalf("rescued saved.txt = %q", got)
	}
	if got := readText(t, filepath.Join(newWT, "wip.txt")); got != "half-written\n" {
		t.Fatalf("rescued wip.txt = %q", got)
	}

	// Verify secret was redacted from injected rescue package and SessionRescued event was recorded.
	rescueSpec := rec.spec(0)
	if strings.Contains(rescueSpec.Prompt, "sk-ant-api03-secretsecretsecretsecret123456") {
		t.Fatalf("secret leaked into rescue prompt:\n%s", rescueSpec.Prompt)
	}
	if len(rescueSpec.Prompt) > MaxRescueBriefBytes+MaxKickoffPackBytes+256 {
		t.Fatalf("rescue prompt exceeded budget: %d bytes", len(rescueSpec.Prompt))
	}
	var sawRescuedEvent bool
	for _, ev := range h.events(rescued.SessionId) {
		if sr := ev.GetSessionRescued(); sr != nil && sr.FromSessionId == s1.SessionId {
			sawRescuedEvent = true
		}
	}
	if !sawRescuedEvent {
		t.Fatalf("missing SessionRescued event on rescued session")
	}
}

// TestPromptCacheStatusBustCauseAndSilentWarmup (工单 #214):
//   - Tracks hot/warm/cold/under_threshold states and countdowns;
//   - Exempts Gemini 4 models < 2050 context tokens from false-positive bust causes;
//   - Classifies short-interval drops (tool_or_mode_change) vs TTL expiry (ttl_expired);
//   - WarmSessionCache refreshes prompt cache silently with CacheWarmupEvent and zero chat bubbles.
func TestPromptCacheStatusBustCauseAndSilentWarmup(t *testing.T) {
	bin := fakeACP(t)
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("FAKE_ACP_MODELS", "gemini-4-carbon,claude-sonnet-5-5")
	lim := DefaultLimits()
	lim.IdleProcessTTL = time.Hour
	prov := &acp.Provider{Agent: acp.Agent{Name: "antigravity", Command: "fakeacp", Args: []string{"acp"}}, Binary: bin}
	h := newHarnessWith(t, lim, map[string]provider.Provider{"antigravity": prov})
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	h.p = owner

	// 1. Gemini 4 under 2050 context tokens -> under_threshold, no drop cause.
	sSmall, err := h.s.Start(ctx, owner, &sessionv1.StartSessionRequest{
		ProjectId: "demo",
		Agent:     "antigravity",
		Model:     "gemini-4-carbon",
		Prompt:    "tokens 1200 100 0 0\nsay small",
	})
	if err != nil {
		t.Fatal(err)
	}
	gotSmall := h.wait(sSmall.SessionId, idle)
	if cs := gotSmall.GetCacheStatus(); cs == nil || cs.Warmth != "under_threshold" || cs.LastDropCause != "" {
		t.Fatalf("expected under_threshold with no drop cause on Gemini 4 <2050, got %+v", cs)
	}

	// 2. Session above threshold: hot -> short-interval prefix_drift -> compaction_or_truncation -> silent WarmCache!
	sHot, err := h.s.Start(ctx, owner, &sessionv1.StartSessionRequest{
		ProjectId:  "demo",
		Agent:      "antigravity",
		Model:      "claude-sonnet-5-5",
		AutoWarmup: true,
		Prompt:     "tokens 1000 400 6000 1000\nsay turn1",
	})
	if err != nil {
		t.Fatal(err)
	}
	gotHot := h.wait(sHot.SessionId, idle)
	if cs := gotHot.GetCacheStatus(); cs == nil || cs.Warmth != "hot" || !cs.AutoWarmup || cs.TtlSeconds == 0 {
		t.Fatalf("expected hot cache status, got %+v", cs)
	}

	// Short-interval cache miss (< 5m) with context >= 75% (8500 vs 8000) -> classifies prefix_drift.
	h.send(sHot.SessionId, "tokens 8500 300 0 0\nsay turn2")
	gotDrop := h.wait(sHot.SessionId, idle)
	if cs := gotDrop.GetCacheStatus(); cs.LastDropCause != "prefix_drift" || cs.LastDropWastedTokens != 8000 {
		t.Fatalf("expected prefix_drift bust cause with 8000 wasted tokens, got %+v", cs)
	}

	// Context shrinking < 75% (4500 vs 8500) -> classifies compaction_or_truncation.
	h.send(sHot.SessionId, "tokens 4500 200 0 0\nsay turn3")
	gotCompact := h.wait(sHot.SessionId, idle)
	if cs := gotCompact.GetCacheStatus(); cs.LastDropCause != "compaction_or_truncation" || cs.LastDropWastedTokens != 8500 {
		t.Fatalf("expected compaction_or_truncation bust cause, got %+v", cs)
	}

	msgCountBefore := len(h.userTexts(sHot.SessionId))
	warmed, err := h.s.WarmCache(ctx, owner, sHot.SessionId)
	if err != nil {
		t.Fatalf("WarmCache: %v", err)
	}
	if cs := warmed.GetCacheStatus(); cs.WarmupCount != 1 {
		t.Fatalf("expected WarmupCount=1 after WarmCache, got %+v", cs)
	}
	if afterMsgs := len(h.userTexts(sHot.SessionId)); afterMsgs != msgCountBefore {
		t.Fatalf("WarmCache polluted UserMessage bubbles: before=%d after=%d", msgCountBefore, afterMsgs)
	}
	var sawWarmEvent bool
	for _, ev := range h.events(sHot.SessionId) {
		if cw := ev.GetCacheWarmup(); cw != nil && !cw.Auto && cw.Error == "" {
			sawWarmEvent = true
		}
	}
	if !sawWarmEvent {
		t.Fatalf("expected CacheWarmupEvent recorded")
	}

	toggled, err := h.s.SetAutoWarmup(ctx, owner, sHot.SessionId, false)
	if err != nil || toggled.GetCacheStatus().GetAutoWarmup() {
		t.Fatalf("SetAutoWarmup(false) = %+v, %v", toggled.GetCacheStatus(), err)
	}
}

// TestSilentBurnMonitorAndOwnerOnlyVisibility (工单 #215):
//   - Detects unattended running Antigravity sessions (>= 10m since last UserMessage);
//   - Incrementally tails Antigravity CLI logs for 429_avalanche and heavy_burst_or_sticky;
//   - Clears alerts on MarkSeen(Opened: true);
//   - Strips SilentBurns for non-owner principals in statusFor.
func TestSilentBurnMonitorAndOwnerOnlyVisibility(t *testing.T) {
	geminiHome := t.TempDir()
	cliDir := filepath.Join(geminiHome, "antigravity-cli", "logs")
	if err := os.MkdirAll(cliDir, 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("GEMINI_HOME", geminiHome)

	bin := fakeACP(t)
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	prov := &acp.Provider{Agent: acp.Agent{Name: "antigravity", Command: "fakeacp", Args: []string{"acp"}}, Binary: bin}
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"antigravity": prov})
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	h.p = owner

	s1, err := h.s.Start(ctx, owner, &sessionv1.StartSessionRequest{
		ProjectId: "demo",
		Agent:     "antigravity",
		Mode:      "danger-full-access",
		Prompt:    "sleep 10s\nsay done",
	})
	if err != nil {
		t.Fatal(err)
	}
	h.wait(s1.SessionId, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)

	// Backdate lastUserAt by 12 minutes to simulate an unattended running session.
	h.s.mu.Lock()
	l := h.s.live[s1.SessionId]
	h.s.mu.Unlock()
	l.mu.Lock()
	l.lastUserAt = time.Now().Add(-12 * time.Minute)
	l.unattendedInTokens = 50_000
	l.unattendedOutTokens = 4_000
	l.mu.Unlock()

	// Write a Safety Monitor log file with 429 avalanche + 3 severe_internal_risks_agy entries.
	logFile := filepath.Join(cliDir, "cli.log")
	logLines := strings.Join([]string{
		"2026-11-30 INFO parent sir_flash_lite failed, running it anyway",
		"2026-11-30 WARN severe_internal_risks_agy call 1",
		"2026-11-30 WARN severe_internal_risks_agy call 2",
		"2026-11-30 WARN severe_internal_risks_agy call 3",
		"",
	}, "\n")
	if err := os.WriteFile(logFile, []byte(logLines), 0o644); err != nil {
		t.Fatal(err)
	}

	stOwner := h.n.statusFor(owner)
	var sawUnattended, sawSafety bool
	for _, b := range stOwner.SilentBurns {
		switch b.Kind {
		case "unattended_session":
			if b.SessionId == s1.SessionId && b.BurnedInputTokens == 50_000 {
				sawUnattended = true
			}
		case "safety_monitor":
			if strings.Contains(b.Detail, "429_avalanche") && strings.Contains(b.Detail, "heavy_burst_or_sticky") {
				sawSafety = true
			}
		}
	}
	if !sawUnattended || !sawSafety {
		t.Fatalf("expected both unattended_session and safety_monitor alerts, got %+v", stOwner.SilentBurns)
	}

	// Non-owner client principal must NEVER see SilentBurns.
	clientPrincipal := &Principal{
		Kind:     PrincipalClient,
		ClientID: "c_viewer",
		Grant:    &identityv1.Grant{GrantId: "g1", MachineIds: []string{"*"}, ProjectIds: []string{"*"}, Agents: []string{"*"}},
	}
	if stClient := h.n.statusFor(clientPrincipal); len(stClient.SilentBurns) != 0 {
		t.Fatalf("non-owner principal saw SilentBurns: %+v", stClient.SilentBurns)
	}

	// MarkSeen(Opened: true) acknowledges and clears the alerts, and Interrupt stops the turn.
	if _, err := h.s.MarkSeen(ctx, owner, &sessionv1.MarkSessionSeenRequest{SessionId: s1.SessionId, Opened: true}); err != nil {
		t.Fatal(err)
	}
	_, _ = h.s.Interrupt(ctx, owner, s1.SessionId)
	h.wait(s1.SessionId, idle)
	if after := h.n.statusFor(owner).SilentBurns; len(after) != 0 {
		t.Fatalf("expected SilentBurns cleared after MarkSeen+Interrupt, got %+v", after)
	}
}

// TestUsageFailureRetentionEventRefreshAndTargetedCheck (工单 #217):
//   - Failed refreshes preserve previous windows as Stale with Detail and LastAttemptAt,
//     or record Unavailable="failed" + LastAttemptAt when no prior windows exist;
//   - Event-triggered refresh after TurnCompleted respects the 60s cooldown and
//     NEVER hits Claude's remote HTTP usage endpoint (usageSrc);
//   - GetInfo(Recheck: true, Agent: "antigravity") refreshes only "antigravity" synchronously.
func TestUsageFailureRetentionEventRefreshAndTargetedCheck(t *testing.T) {
	origCooldown, origSettle := eventUsageCooldown, eventUsageSettleDelay
	eventUsageCooldown = 500 * time.Millisecond
	eventUsageSettleDelay = 15 * time.Millisecond
	defer func() {
		eventUsageCooldown = origCooldown
		eventUsageSettleDelay = origSettle
	}()

	agy := &askingAgent{
		name:  "antigravity",
		usage: provider.PlanUsage{Plan: "Pro", At: time.Now(), Windows: []provider.UsageWindow{{Key: "five_hour", Utilization: 22}}},
	}
	codex := &askingAgent{
		name:  "codex",
		usage: provider.PlanUsage{Plan: "Plus", At: time.Now(), Windows: []provider.UsageWindow{{Key: "seven_day", Utilization: 15}}},
	}
	n, err := Open(Config{
		DataDir:     t.TempDir(),
		ClaudeUsage: true,
		Providers: map[string]provider.Provider{
			"antigravity": agy,
			"codex":       codex,
			"claude":      &claude.Provider{Binary: "/nonexistent/claude"},
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	defer n.Close()

	httpAPI := &fakeUsage{out: []claude.Usage{{Windows: []claude.Window{{Key: "five_hour", Utilization: 99}}, FetchedAt: time.Now()}}}
	localCache := &fakeCache{out: claude.Usage{Windows: []claude.Window{{Key: "five_hour", Utilization: 33}}, FetchedAt: time.Now()}}
	n.mu.Lock()
	n.usageSrc = httpAPI
	n.usageCache = localCache
	n.usageCLI = nil
	n.usageAt = time.Now() // prevent Status() periodic 15m background HTTP fetch
	n.mu.Unlock()

	// 1. Failure when prev == nil records Unavailable="failed" + LastAttemptAt.
	n.noteCheckedUsage("antigravity", "antigravity", provider.Info{
		PlanUsage: &provider.PlanUsage{Unavailable: provider.UsageFailed, Detail: "handshake timeout"},
	})
	u0 := n.agentUsage["antigravity"]
	if u0 == nil || u0.Unavailable != "failed" || u0.Detail != "handshake timeout" || u0.LastAttemptAt == nil {
		t.Fatalf("expected failed usage record when prev==nil, got %+v", u0)
	}

	// 2. Targeted single-agent GetInfo(Recheck: true, Agent: "antigravity") probes ONLY antigravity!
	ownerCtx := context.WithValue(context.Background(), principalKey{}, &Principal{Kind: PrincipalOwner})
	infoRes, err := (&machineService{n: n}).GetInfo(ownerCtx, &machinev1.GetInfoRequest{Recheck: true, Agent: "antigravity"})
	if err != nil {
		t.Fatalf("GetInfo(Agent=antigravity): %v", err)
	}
	if gotCodex := codex.wasAsked(); len(gotCodex) != 0 {
		t.Fatalf("targeted antigravity check unexpectedly probed codex: %v", gotCodex)
	}
	uAgy := agentRow(infoRes.Status, "antigravity").GetUsage()
	if uAgy == nil || uAgy.Stale || len(uAgy.Windows) != 1 || uAgy.Windows[0].Utilization != 22 || uAgy.LastAttemptAt == nil {
		t.Fatalf("targeted antigravity usage = %+v", uAgy)
	}

	// 3. Subsequent failure preserves Utilization=22 as Stale with Detail and updated LastAttemptAt.
	n.noteCheckedUsage("antigravity", "antigravity", provider.Info{
		PlanUsage: &provider.PlanUsage{Unavailable: provider.UsageFailed, Detail: "transient 503"},
	})
	uStale := n.agentUsage["antigravity"]
	if uStale == nil || !uStale.Stale || len(uStale.Windows) != 1 || uStale.Windows[0].Utilization != 22 || uStale.Detail != "transient 503" || uStale.LastAttemptAt == nil {
		t.Fatalf("stale retention failed: %+v", uStale)
	}

	// 4. Event-triggered refresh for Claude reads localCache, NEVER httpAPI, and respects cooldown!
	n.noteSessionUsageActivity("s_claude_1", "claude", 30_000, true)
	n.noteSessionUsageActivity("s_claude_1", "claude", 60_000, true) // within cooldown -> coalesced/skipped
	time.Sleep(80 * time.Millisecond)
	if httpAPI.count() != 0 {
		t.Fatalf("event-triggered Claude refresh hit HTTP usage endpoint %d times!", httpAPI.count())
	}
	n.mu.Lock()
	uClaude := n.usage
	n.mu.Unlock()
	if uClaude == nil || uClaude.Source != "claude_code_cache" || uClaude.Windows[0].Utilization != 33 {
		t.Fatalf("expected local cache Claude usage, got %+v", uClaude)
	}
}
