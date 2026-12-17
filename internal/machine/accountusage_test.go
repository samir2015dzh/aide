package machine

import (
	"os"
	"path/filepath"
	"runtime"
	"sync"
	"testing"
	"time"

	"google.golang.org/protobuf/proto"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp"
	"github.com/samir2015dzh/aide/internal/provider/claude"
	"github.com/samir2015dzh/aide/internal/provider/codex"
)

// cacheByAccount answers as Claude Code's cache in each account's folder
// would ("" the system default's), noting when each was asked.
type cacheByAccount struct {
	mu    sync.Mutex
	out   map[string]claude.Usage
	asked map[string][]time.Time
}

func (f *cacheByAccount) Read(account string) claude.Usage {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.asked[account] = append(f.asked[account], time.Now())
	u, ok := f.out[account]
	if !ok {
		return claude.Usage{Unavailable: "cache_none", Detail: "Claude Code cache: none"}
	}
	return u
}

func (f *cacheByAccount) set(account string, u claude.Usage) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.out[account] = u
}

func (f *cacheByAccount) times(account string) []time.Time {
	f.mu.Lock()
	defer f.mu.Unlock()
	return append([]time.Time(nil), f.asked[account]...)
}

// emailClaude is a Claude Code whose `auth status` names the account whose
// folder holds a file "email" (the system default's: def's), and is signed
// out where none.
func emailClaude(t *testing.T, def string) string {
	t.Helper()
	bin := filepath.Join(t.TempDir(), "claude")
	os.WriteFile(bin, []byte(`#!/bin/sh
case "$CLAUDE_CONFIG_DIR" in */accounts/claude/*) d="$CLAUDE_CONFIG_DIR";; *) d='`+def+`';; esac
case "$1 $2" in
"--version ") echo "2.1.330 (Claude Code)";;
"auth status") if [ -f "$d/email" ]; then echo "{\"loggedIn\":true,\"email\":\"$(cat "$d/email")\"}"; else echo '{"loggedIn":false}'; fi;;
esac
`), 0o755)
	return bin
}

func window(u *machinev1.ClaudeUsage, key string) float64 {
	for _, w := range u.GetWindows() {
		if w.Key == key {
			return w.Utilization
		}
	}
	return -1
}

// TestAccountsReadEachTheirOwn (工单 #294): every account of Claude Code
// shows its own name and plan usage, each read with its own folder through
// the sources of the active one's; the active one's are the agent's own,
// never read twice; the usage endpoint is asked for the system default's
// alone; the accounts are read one at a time, accountReadGap apart, each at
// most once in usageEvery however often the status is read; a read that
// fails keeps its last reading, stale, with when it was read.
func TestAccountsReadEachTheirOwn(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("a shell script stands in for Claude Code")
	}
	gap := accountReadGap
	accountReadGap = 150 * time.Millisecond
	t.Cleanup(func() { accountReadGap = gap })
	def := t.TempDir()
	os.WriteFile(filepath.Join(def, "email"), []byte("home@example.com"), 0o644)
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"claude": &claude.Provider{Binary: emailClaude(t, def)}})
	n := h.n
	work := h.addAccount("claude", "工作号")
	side := h.addAccount("claude", "副号")
	os.WriteFile(filepath.Join(work.Dir, "email"), []byte("work@example.com"), 0o644)
	os.WriteFile(filepath.Join(side.Dir, "email"), []byte("side@example.com"), 0o644)
	h.selectAccount("claude", work.Id)
	h.agentStatus("claude")

	now := time.Now()
	reading := func(pct float64) claude.Usage {
		return claude.Usage{Windows: []claude.Window{{Key: "five_hour", Utilization: pct, ResetsAt: now.Add(time.Hour)}}, FetchedAt: now.Add(-time.Minute)}
	}
	cache := &cacheByAccount{out: map[string]claude.Usage{work.Dir: reading(10), side.Dir: reading(70)}, asked: map[string][]time.Time{}}
	api := &fakeUsage{out: []claude.Usage{reading(33)}} // the system default's token's
	n.mu.Lock()
	n.usageCache, n.usageSrc = cache, api
	n.mu.Unlock()

	var a *machinev1.AgentStatus
	ready := func() bool {
		a = claudeAgent(n.Status())
		w, s, d := accountRow(a, work.Id), accountRow(a, side.Id), accountRow(a, "")
		return window(w.GetUsage(), "five_hour") == 10 && window(s.GetUsage(), "five_hour") == 70 && window(d.GetUsage(), "five_hour") == 33 &&
			s.GetSignedInAs() == "side@example.com" && d.GetSignedInAs() == "home@example.com"
	}
	for deadline := time.Now().Add(20 * time.Second); !ready(); time.Sleep(20 * time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatalf("the accounts' readings: %v", a.GetAccounts())
		}
	}
	if w := accountRow(a, work.Id); w.SignedInAs != "work@example.com" || window(a.Usage, "five_hour") != 10 {
		t.Fatalf("the active one's is the agent's own: %v, agent %q %v", w, a.SignedInAs, a.Usage)
	}
	for _, x := range agentStatus(n, &Principal{Kind: PrincipalClient}, "claude").Accounts {
		if x.SignedInAs != "" {
			t.Fatalf("a client sees the owner's account: %v", x)
		}
	}
	if d := accountRow(a, ""); d.Usage.Source != "api" || accountRow(a, side.Id).Usage.Source != "claude_code_cache" {
		t.Fatalf("sources: %v", a.Accounts)
	}
	// The endpoint, once, for the system default; the active one read by its
	// own reading alone.
	if c := api.count(); c != 1 {
		t.Fatalf("the usage endpoint asked %d times", c)
	}
	if got := len(cache.times(work.Dir)); got != 1 {
		t.Fatalf("the active account's cache read %d times", got)
	}
	// One at a time, the gap apart.
	s, d := cache.times(side.Dir), cache.times("")
	if len(s) != 1 || len(d) != 1 {
		t.Fatalf("read %d and %d times", len(s), len(d))
	}
	if gap := s[0].Sub(d[0]).Abs(); gap < accountReadGap {
		t.Fatalf("the accounts were read %v apart", gap)
	}

	// Read again only once due, however often the status is read.
	for range 20 {
		n.Status()
	}
	time.Sleep(3 * accountReadGap)
	if len(cache.times(side.Dir)) != 1 || len(cache.times("")) != 1 || api.count() != 1 {
		t.Fatalf("read again before due: %d %d %d", len(cache.times(side.Dir)), len(cache.times("")), api.count())
	}

	// Due, and its cache gone: its last reading stays, stale, from then.
	first := accountRow(a, side.Id).Usage.FetchedAt.AsTime()
	cache.set(side.Dir, claude.Usage{Unavailable: "cache_none", Detail: "Claude Code cache: none"})
	n.mu.Lock()
	n.acctReads[accountKey("claude", side.Id)].tried = time.Now().Add(-usageEvery - time.Second)
	n.mu.Unlock()
	var u *machinev1.ClaudeUsage
	for deadline := time.Now().Add(20 * time.Second); ; time.Sleep(20 * time.Millisecond) {
		u = accountRow(claudeAgent(n.Status()), side.Id).GetUsage()
		if u.GetStale() {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("no stale reading: %v", u)
		}
	}
	if window(u, "five_hour") != 70 || !u.FetchedAt.AsTime().Equal(first) || u.Detail == "" {
		t.Fatalf("the last reading kept: %v", u)
	}
	if len(cache.times("")) != 1 || api.count() != 1 {
		t.Fatal("the system default read again with the other account")
	}
}

// TestAccountsReadOnceSignedIn (工单 #294): an account read before it is
// signed in, as one just added is, is read again accountOutEvery later, not
// left unread for usageEvery.
func TestAccountsReadOnceSignedIn(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("a shell script stands in for Claude Code")
	}
	gap, out := accountReadGap, accountOutEvery
	accountReadGap, accountOutEvery = 10*time.Millisecond, 300*time.Millisecond
	t.Cleanup(func() { accountReadGap, accountOutEvery = gap, out })
	def := t.TempDir()
	os.WriteFile(filepath.Join(def, "email"), []byte("home@example.com"), 0o644)
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"claude": &claude.Provider{Binary: emailClaude(t, def)}})
	n := h.n
	h.agentStatus("claude")
	cache := &cacheByAccount{out: map[string]claude.Usage{}, asked: map[string][]time.Time{}}
	n.mu.Lock()
	n.usageCache = cache
	n.mu.Unlock()
	work := h.addAccount("claude", "工作号")
	for deadline := time.Now().Add(20 * time.Second); len(cache.times(work.Dir)) == 0; time.Sleep(10 * time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatal("the account not read")
		}
		n.Status()
	}
	if w := accountRow(claudeAgent(n.Status()), work.Id); w.SignIn != machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_OUT || w.Usage != nil {
		t.Fatalf("read before it was signed in: %v", w)
	}

	// Signed in now: read again soon.
	os.WriteFile(filepath.Join(work.Dir, "email"), []byte("work@example.com"), 0o644)
	cache.set(work.Dir, claude.Usage{Windows: []claude.Window{{Key: "five_hour", Utilization: 42, ResetsAt: time.Now().Add(time.Hour)}}, FetchedAt: time.Now()})
	var w *machinev1.AgentAccount
	for deadline := time.Now().Add(20 * time.Second); ; time.Sleep(10 * time.Millisecond) {
		w = accountRow(claudeAgent(n.Status()), work.Id)
		if w.SignedInAs == "work@example.com" && window(w.Usage, "five_hour") == 42 {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("not read again once signed in: %v", w)
		}
	}
	// Signed in, it is due only usageEvery later.
	n0 := len(cache.times(work.Dir))
	for range 10 {
		n.Status()
		time.Sleep(2 * accountOutEvery / 10)
	}
	if got := len(cache.times(work.Dir)); got != n0 {
		t.Fatalf("read %d more times once signed in", got-n0)
	}
}

// TestAccountsReadAcrossRestart (工单 #294): what an account showed is
// kept: after a restart its name and last reading show at once, stale,
// and it is not read again before it is due.
func TestAccountsReadAcrossRestart(t *testing.T) {
	data := t.TempDir()
	n, err := Open(Config{DataDir: data, Providers: map[string]provider.Provider{"claude": &claude.Provider{Binary: "/nonexistent/claude"}}})
	if err != nil {
		t.Fatal(err)
	}
	res, err := n.ChangeAgentAccount(&machinev1.ChangeAgentAccountRequest{Agent: "claude", Change: &machinev1.ChangeAgentAccountRequest_Add{Add: "副号"}})
	if err != nil {
		t.Fatal(err)
	}
	id := res.Account.Id
	n.mu.Lock()
	key := accountKey("claude", id)
	n.acctReads = map[string]*accountRead{}
	n.accounts["claude"].setSeen(id, &accountSeen{SignIn: machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_IN, At: time.Now(), As: "side@example.com"})
	n.saveAccountsLocked()
	n.mu.Unlock()
	pb := usageToProto(claude.Usage{Windows: []claude.Window{{Key: "seven_day", Utilization: 44}}, FetchedAt: time.Now().Add(-5 * time.Minute)}, nil)
	if err := n.st.Set(usageKeyOf("claude", key), mustMarshal(t, pb)); err != nil {
		t.Fatal(err)
	}
	n.Close()

	n, err = Open(Config{DataDir: data, Providers: map[string]provider.Provider{"claude": &claude.Provider{Binary: "/nonexistent/claude"}}})
	if err != nil {
		t.Fatal(err)
	}
	defer n.Close()
	n.mu.Lock()
	n.usageCache = &fakeCache{}
	row := n.accountProtoLocked("claude", n.accounts["claude"].byID(id))
	_, due := n.nextAccountLocked(time.Now())
	n.mu.Unlock()
	if row.SignedInAs != "side@example.com" || window(row.Usage, "seven_day") != 44 || !row.Usage.Stale {
		t.Fatalf("after a restart: %v", row)
	}
	if due {
		t.Fatal("due again at once")
	}
}

// codexAccounts is a Codex whose app server answers account/read and
// account/rateLimits/read as the account in CODEX_HOME is: a file "email"
// a ChatGPT sign-in with a week at the percent in "pct", "apikey" an API
// key (no window), neither signed out; its normal folder is signed out.
func codexAccounts(t *testing.T) string {
	t.Helper()
	bin := filepath.Join(t.TempDir(), "codex")
	os.WriteFile(bin, []byte(`#!/bin/sh
d="$CODEX_HOME"
case "$d" in */accounts/codex/*) ;; *) d=/nonexistent;; esac
case "$1" in --version) echo "codex-cli 0.178.0"; exit;; login) if [ -f "$d/email" ]; then echo "Logged in using ChatGPT"; else echo "Not logged in"; fi; exit;; esac
while read req; do
  id=$(echo "$req" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$req" in
  *'"account/read"'*)
    if [ -f "$d/email" ]; then echo '{"id":'$id',"result":{"account":{"type":"chatgpt","email":"'$(cat "$d/email")'","planType":"plus"},"requiresOpenaiAuth":true}}'
    elif [ -f "$d/apikey" ]; then echo '{"id":'$id',"result":{"account":{"type":"apiKey"},"requiresOpenaiAuth":true}}'
    else echo '{"id":'$id',"result":{"account":null,"requiresOpenaiAuth":true}}'; fi;;
  *'"account/rateLimits/read"'*)
    if [ -f "$d/pct" ]; then echo '{"id":'$id',"result":{"rateLimits":{"primary":{"usedPercent":'$(cat "$d/pct")',"windowDurationMins":10080,"resetsAt":1795678770},"secondary":null,"planType":"plus"}}}'
    else echo '{"id":'$id',"result":{"rateLimits":{"primary":null,"secondary":null}}}'; fi;;
  *) echo '{"id":'$id',"result":{}}';;
  esac
done
`), 0o755)
	return bin
}

// TestCodexAccountsReadEachTheirOwn (工单 #294): each Codex account not in
// use says its own email and week, asked of Codex with its folder; one
// signed in with an API key gives no usage, said so, and no name; the
// system default, signed out, neither.
func TestCodexAccountsReadEachTheirOwn(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("a shell script stands in for Codex")
	}
	gap := accountReadGap
	accountReadGap = 10 * time.Millisecond
	t.Cleanup(func() { accountReadGap = gap })
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"codex": &codex.Provider{Binary: codexAccounts(t)}})
	n := h.n
	a1, a2, key := h.addAccount("codex", "一号"), h.addAccount("codex", "二号"), h.addAccount("codex", "密钥")
	for dir, files := range map[string]map[string]string{a1.Dir: {"email": "one@example.com", "pct": "12"}, a2.Dir: {"email": "two@example.com", "pct": "88"}, key.Dir: {"apikey": ""}} {
		for f, v := range files {
			os.WriteFile(filepath.Join(dir, f), []byte(v), 0o644)
		}
	}
	h.selectAccount("codex", a1.Id)
	n.mu.Lock()
	n.usageCache = &fakeCache{} // the machine reads plan usage
	n.mu.Unlock()
	var a *machinev1.AgentStatus
	for deadline := time.Now().Add(20 * time.Second); ; time.Sleep(20 * time.Millisecond) {
		a = h.agentStatus("codex")
		r2, rk, rd := accountRow(a, a2.Id), accountRow(a, key.Id), accountRow(a, "")
		if window(r2.GetUsage(), "seven_day") == 88 && rk.GetNoUsage() && rd.GetSignIn() == machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_OUT {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("the accounts' readings: %v", a.GetAccounts())
		}
	}
	r2, rk, rd := accountRow(a, a2.Id), accountRow(a, key.Id), accountRow(a, "")
	if r2.SignedInAs != "two@example.com" || r2.Usage.Plan != "plus" || r2.NoUsage {
		t.Fatalf("二号: %v", r2)
	}
	if rk.SignedInAs != "" || rk.Usage != nil || rk.SignIn != machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_IN {
		t.Fatalf("an API key: %v", rk)
	}
	if rd.Usage != nil || rd.SignedInAs != "" || rd.NoUsage {
		t.Fatalf("the system default, signed out: %v", rd)
	}
	// The active one's usage: the agent's own, its check's (none asked
	// here); its name, which its check does not say, asked alone.
	if r1 := accountRow(a, a1.Id); window(r1.GetUsage(), "seven_day") == 88 || r1.GetUsage() != nil && r1.Usage.Source != "codex_check" {
		t.Fatalf("another account's reading on the active one: %v", r1)
	}
	for deadline := time.Now().Add(20 * time.Second); accountRow(h.agentStatus("codex"), a1.Id).GetSignedInAs() != "one@example.com"; time.Sleep(20 * time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatalf("the active one's name: %v", accountRow(h.agentStatus("codex"), a1.Id))
		}
	}
}

func mustMarshal(t *testing.T, u *machinev1.ClaudeUsage) []byte {
	t.Helper()
	b, err := proto.Marshal(u)
	if err != nil {
		t.Fatal(err)
	}
	return b
}

// TestAntigravityAccountsReadEachTheirOwn (工单 #294): each Antigravity
// account not in use says its own plan usage, its server's /usage asked
// with its folder; its server names no account, so none is said.
func TestAntigravityAccountsReadEachTheirOwn(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("a shell script stands in for Antigravity's server")
	}
	gap := accountReadGap
	accountReadGap = 10 * time.Millisecond
	t.Cleanup(func() { accountReadGap = gap })
	h, _ := accountWorld(t)
	bin := filepath.Join(t.TempDir(), "antigravity")
	os.WriteFile(bin, []byte("#!/bin/sh\nexport FAKE_ACP_AGENT_VERSION=1.5.2 FAKE_ACP_AGY_STORE=\"$GEMINI_HOME\" FAKE_ACP_USAGE=\"$(cat \"$GEMINI_HOME/usage\" 2>/dev/null)\"\nexec '"+fakeACP(t)+"' \"$@\"\n"), 0o755)
	h.n.cfg.Providers["antigravity"].(*acp.Provider).Binary = bin
	n := h.n
	usage := func(pct string) string {
		return "### Quota Limits\n- **Gemini Models**\n  - **Weekly Limit Remaining:** " + pct + "% remaining\n"
	}
	one, two := h.addAccount("antigravity", "一号"), h.addAccount("antigravity", "二号")
	for dir, left := range map[string]string{one.Dir: "90", two.Dir: "40"} {
		os.MkdirAll(filepath.Join(dir, "antigravity-acp"), 0o700)
		os.WriteFile(filepath.Join(dir, "antigravity-acp", "settings.json"), []byte(`{"auth":{"type":"oauth-personal"}}`), 0o600)
		os.WriteFile(filepath.Join(dir, "usage"), []byte(usage(left)), 0o644)
	}
	<-n.CheckAgents(true, 0)
	n.mu.Lock()
	n.usageCache = &fakeCache{} // the machine reads plan usage
	n.mu.Unlock()
	var a *machinev1.AgentStatus
	for deadline := time.Now().Add(60 * time.Second); ; time.Sleep(50 * time.Millisecond) {
		a = h.agentStatus("antigravity")
		if accountRow(a, one.Id).GetUsage() != nil && accountRow(a, two.Id).GetUsage() != nil {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("the accounts' readings: %v", a.GetAccounts())
		}
	}
	r1, r2 := accountRow(a, one.Id), accountRow(a, two.Id)
	if len(r1.Usage.Windows) != 1 || len(r2.Usage.Windows) != 1 || r1.Usage.Windows[0].Utilization == r2.Usage.Windows[0].Utilization {
		t.Fatalf("each its own: %v %v", r1.Usage, r2.Usage)
	}
	if r1.Usage.Windows[0].Label != "Gemini Models" || r1.SignedInAs != "" || r2.SignedInAs != "" || r1.SignIn != machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_IN {
		t.Fatalf("its rows: %v %v", r1, r2)
	}
}
