package machine

import (
	"cmp"
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"github.com/samir2015dzh/aide/internal/brandenv"
	"github.com/samir2015dzh/aide/pkg/metrics"
	"log/slog"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unicode/utf8"

	"connectrpc.com/connect"
	"github.com/oklog/ulid/v2"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/agyapp"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp"
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
	"github.com/samir2015dzh/aide/internal/provider/claude"
	"github.com/samir2015dzh/aide/internal/reason"
	"github.com/samir2015dzh/aide/internal/resident"
	"github.com/samir2015dzh/aide/internal/shellenv"
	"github.com/samir2015dzh/aide/pkg/identity"
)

type Limits struct {
	// MaxConcurrent caps the sessions running at once; more wait queued.
	// 0, the default: no cap.
	MaxConcurrent int
	// Liveness of a running turn (see docs/reliability-plan.md §3): the
	// agent must write something within FirstOutputTimeout of starting,
	// then may stay silent for IdleTimeout, or for ToolTimeout while one
	// of its tools runs (0: no limit while a tool runs). TurnTimeout caps a
	// turn that keeps making progress (0: no cap). StartTimeout caps the
	// start before that (the worktree and the agent's own startup), which
	// a busy machine makes slow, not stuck: generous, and the only limit
	// on it (0: none).
	StartTimeout       time.Duration
	FirstOutputTimeout time.Duration
	IdleTimeout        time.Duration
	ToolTimeout        time.Duration
	TurnTimeout        time.Duration
	IdleProcessTTL     time.Duration
	// BackgroundProcessTTL is how long an idle agent process with work
	// running in the background (provider.Backgrounder) is kept, at least.
	BackgroundProcessTTL time.Duration
	// RetryDelay is how long a turn that failed on a rate limit (or a
	// model at capacity) waits before it goes on by itself in the same
	// conversation; the next waits are retryFactors times as long, then
	// the turn fails (0: it fails at once).
	RetryDelay time.Duration
}

func DefaultLimits() Limits {
	return Limits{StartTimeout: 10 * time.Minute, FirstOutputTimeout: 3 * time.Minute, IdleTimeout: 15 * time.Minute, ToolTimeout: 2 * time.Hour,
		IdleProcessTTL: 10 * time.Minute, BackgroundProcessTTL: 2 * time.Hour, RetryDelay: 30 * time.Second}
}

type PrincipalKind int

const (
	PrincipalClient PrincipalKind = iota + 1
	PrincipalOwner
)

// Principal is the verified caller of an RPC.
type Principal struct {
	Kind     PrincipalKind
	ClientID string
	Grant    *identityv1.Grant
	// An owner device's device key id, over a tunnel (signing it out ends it),
	// and the root key id that signed its device cert (removing the root key ends it).
	DeviceKey string
	SignerKey string
	// literal: what it sends is not a prompt of its own but a room's letter
	// (工单 #239 R-03): no macro or #s_ reference in it is expanded. Its turn
	// is the room's (roomConv).
	literal bool
}

// roomConv is the conversation a room's letters are of (Principal.literal):
// the owner's own messages in the session, of none, are then another
// asker's, and wait for a turn of their own instead of going into the turn
// whose answer goes to the room (工单 #239 R-02).
const roomConv = "room"

func (p *Principal) ID() string {
	if p.Kind == PrincipalOwner {
		return "owner"
	}
	return p.ClientID
}

// Name is the name p's messages show: an agent's label, "" for the owner.
func (p *Principal) Name() string {
	if p.Kind == PrincipalOwner {
		return ""
	}
	return p.Grant.GetClientLabel()
}

// Sessions is the session kernel of a machine.
type Sessions struct {
	// changeLog numbers its sessions' and projects' changes (feed.go).
	changesOnce sync.Once
	changeLog   *changeLog

	st        *Store
	ws        *Workspace
	audit     *Audit
	log       *slog.Logger
	machineID string
	dataDir   string
	// metaMu: one change at a time to the metadata of a session not live
	// (editMeta).
	metaMu sync.Mutex
	// sending: the client_message_ids being delivered now (holdSend).
	sendMu  sync.Mutex
	sending map[string]chan struct{}
	// archives: what the agents' own apps said of archiving at the last look (archivesync.go).
	archives archiveSync
	provider func(name string) provider.Provider // built in or custom; nil: none by that name
	info     func(name string) provider.Info
	// offeredEfforts keeps the reasoning efforts an agent's session told of
	// a model it was switched to (工单 #296); nil in tests.
	offeredEfforts func(agent, model string, efforts []string)
	// outOfProcesses says why no program can start on this machine now, or "".
	outOfProcesses func() string
	limits         Limits
	// janitorEvery is how often the Janitor checks (default 10s).
	janitorEvery time.Duration
	paused       func() bool
	// queued, when set (tests), runs as a turn has been queued to start an
	// agent process (nextTurn, a retry, a fresh restart), before it starts
	// (工单 #239 S-L03).
	queued func()
	// preparing, when set (tests), runs as dispatch has made a queued
	// session preparing, before prepare starts its agent.
	preparing func(id string)
	// storing, when set (tests), runs as an RPC stores the row it changed
	// of a session it found live (工单 #239 S-L06).
	storing func()
	// joining, when set (tests), runs as a message has joined a turn being
	// restarted that waits to start (take's QUEUED branch), once it is
	// recorded (工单 #239 7.1).
	joining func()
	// agentPaused: the owner paused the agent here (pausedagents.go), until
	// a time when it resumes by itself.
	agentPaused func(agent string) (bool, time.Time)
	// quotaWarming: a quota warm-up of the agent runs now (工单 #222): the
	// prompt-cache warm-up (#214) waits for it.
	quotaWarming func(agent string) bool
	// defaults is what an agent's sessions run with when the client names
	// no model.
	defaults func(agent string) provider.Settings
	// defaultProject is the project an agent's sessions start in when the
	// client names none (工单 #230); "" for none.
	defaultProject func(agent string) string
	// offered learns what an ACP agent's new session offers; nil in tests.
	offered func(agent string, o provider.Offers)
	// signedIn hears what a session showed of its agent's sign-in: false
	// when it failed not signed in, true when it ran a turn (工单 #108);
	// nil in tests. account is the session's (工单 #191).
	signedIn func(agent, account string, in bool, why string)
	// account is the account of agent new sessions start with, and
	// accountEnv what a session's process with account is given (its
	// folder's variable; an error when that account was removed), the
	// account held from removal until release; both nil in tests (工单
	// #191, agentaccounts.go).
	account    func(agent string) string
	accountEnv func(agent, account string) (env []string, release func(), err error)
	// estimateCost estimates USD cost from open reference pricing when a turn
	// reports tokens without a provider-reported cost (工单 #114); nil in tests.
	estimateCost func(agent, model string, inputTokens, outputTokens uint64) (float64, bool)

	// checkpoints controls per-turn hidden git ref retention (工单 #113).
	checkpoints CheckpointRetention
	mu          sync.Mutex
	live        map[string]*live
	dispatchMu  sync.Mutex
	// memoryLow says whether the system is short of memory (resident.MemoryLow;
	// tests replace it): queued sessions wait while it is, and memRetry (held
	// with dispatchMu) looks again.
	memoryLow func() (bool, string)
	memRetry  *time.Timer
	w         *writer
	// counts tracks live sessions per status so hot paths never scan.
	counts [10]atomic.Int64
	// watchers are the WatchSessions streams.
	watchMu  sync.Mutex
	watchers map[*watcher]bool
	// notice tells the owner's devices of a question, a failure or a
	// finished turn (notify.go); nil in tests.
	notice func(noticeSession, *sessionv1.SessionEvent)
	// mcp are the tools a session's coding agent gets (sessiontools.go);
	// nil in tests.
	mcp func(sessionID string) []provider.MCPServer
	// requester is a client's name ("" when unknown); nil in tests.
	requester func(clientID string) string
	// ownerID is the account this machine is the owner's of: an agent of it
	// may stop its sessions for the owner (工单 #284); nil: none may.
	ownerID func() string
	// gone lets the machine forget what it keeps per session once one is
	// archived or deleted (work order #40: nothing per session outlives
	// it); nil in tests.
	gone           func(sessionID string)
	kickoffEnabled func(agent string) bool
	agyFolders     func(account string) []string
	burnAck        func(sessionID string)
	// cont: the moves to or from another machine (continue.go).
	cont continues
	// todos: agent follow-up todos store (工单 #268, todos.go).
	todos agentTodoStore
	// discoverResources lists installed skills and MCP servers for Saved Agent validation (工单 #267).
	discoverResources func(projectPath string) ([]discoveredSkill, []discoveredMCP)
	// onQuotaFailure triggers automatic quota recovery when configured (工单 #265).
	onQuotaFailure func(sessionID, agent string)
	// quotaResumeOff drops a resume waiting for a quota reset (a message,
	// an interrupt, an archive), and with all the count of auto-resumes in
	// a row too (a turn went through) (工单 #297 #4).
	quotaResumeOff func(sessionID string, all bool)
	// quotaReset fills in when a failure an agent's turn ended on can be
	// tried again, from what the machine knows of the agent's usage at
	// that time (工单 #293); quotaResumeAt is when a resume after a quota
	// reset is scheduled for a session (zero: none).
	quotaReset    func(agent string, f *sessionv1.Failure, at time.Time)
	quotaResumeAt func(sessionID string) time.Time
	// closing stops in-flight prepare() goroutines on shutdown and waits for
	// them to exit before closing the store so restarts cannot race worktrees.
	closing atomic.Bool
	prepWG  sync.WaitGroup
}

// agentBusy: a session of agent runs a turn, starts, or warms its prompt
// cache (#214) now (工单 #222: a quota warm-up waits for it).
func (s *Sessions) agentBusy(agent string) bool {
	s.mu.Lock()
	ls := make([]*live, 0, len(s.live))
	for _, l := range s.live {
		ls = append(ls, l)
	}
	s.mu.Unlock()
	for _, l := range ls {
		l.mu.Lock()
		st := l.row.Status
		busy := l.row.Agent == agent && (l.warming || st == sessionv1.SessionStatus_SESSION_STATUS_RUNNING ||
			st == sessionv1.SessionStatus_SESSION_STATUS_PREPARING || st == sessionv1.SessionStatus_SESSION_STATUS_QUEUED)
		l.mu.Unlock()
		if busy {
			return true
		}
	}
	return false
}

// agentPausedUntil: the owner paused the agent here, until a time when it
// resumes by itself (zero: until they resume it).
func (s *Sessions) agentPausedUntil(agent string) (bool, time.Time) {
	if s.agentPaused == nil {
		return false, time.Time{}
	}
	return s.agentPaused(agent)
}

// record adds an event to a live session's conversation (a message its
// coding agent wrote).
func (s *Sessions) record(id string, e *sessionv1.SessionEvent) {
	s.mu.Lock()
	l := s.live[id]
	s.mu.Unlock()
	if l != nil {
		s.emit(l, e)
	}
}

func (s *Sessions) count(st sessionv1.SessionStatus, d int64) {
	if int(st) < len(s.counts) && !isTerminal(st) {
		s.counts[st].Add(d)
	}
}

type live struct {
	id            string
	stop          *provider.Failure // an interrupt that came while preparing
	emitMu        sync.Mutex        // orders emits of one session into the writer
	persistedSeq  uint64
	statRunning   bool
	statPending   bool
	repo          string
	lastCommit    string
	mayHaveEdits  bool // a tool that can change files ran this turn
	mu            sync.Mutex
	row           *sessionRow
	sess          provider.Session
	seq           uint64
	turn          uint32
	subs          map[chan *sessionv1.SessionEvent]bool   // true: it takes drafts
	followers     map[chan *sessionv1.SessionEvent]string // who each subscriber is (Principal.ID)
	lastEvent     time.Time
	lastProgress  time.Time // last event that was not an error
	turnStarted   time.Time
	procStarted   time.Time
	idleSince     time.Time
	pending       message // the prompt of the turn to start
	resume        bool
	queuedAt      time.Time
	heldMemory    bool // queued and kept from starting while memory is low
	awaitingFirst bool
	tools         map[string]string
	// The current turn: its prompt, tool calls so far, whether its process
	// was started with a resume, and whether it is being finished (by its
	// result, a crash or the watchdog; only one of them finishes it).
	turnMsg   message
	turnTools int
	// asker is who asked for the current (or last) turn; asked are messages
	// from others, each waiting for a turn of its own once the session is
	// idle (docs/agent-messages.md §7.2).
	asker string
	asked []message
	// fyi are messages for information only, waiting for the next turn.
	fyi []message
	// askerConv is the conversation of the turn's asker, where its news
	// goes (known since this aided started; the creator's is the row's).
	askerConv string
	// followUps are messages sent while the turn could not take them
	// (starting, finishing, or an agent without mid-turn input); they
	// become the next turn when this one succeeds.
	followUps []message
	// steerMu lets one message at a time into the running turn, so that the
	// session records them in the order its agent got them (工单 #302). It is
	// taken before mu and emitMu.
	steerMu sync.Mutex
	// unsentSaved: the store keeps messages of pending or followUps
	// (saveUnsent).
	unsentSaved bool
	// restartJoined: the messages joined into a restarted turn's pending,
	// taken and not given to its agent yet (工单 #239 S-02).
	restartJoined []message
	// notesSaved: the store keeps its startNotes (saveStartNotes).
	notesSaved bool
	// rollback, while a Rollback resets the worktree, is closed when it is
	// done (工单 #239 S-07).
	rollback chan struct{}
	// ended: its terminal status went out to its subscribers, the last
	// thing it sends; it takes no more (工单 #239 S-L07).
	ended bool
	// waitedTo: up to when the turn's time has been moved for waiting on
	// questions (工单 #239 S-L11).
	waitedTo time.Time
	// questions the agent waits on, oldest first.
	questions    []*question
	questionSeq  int
	resumedStart bool
	finishing    bool
	// turnFailed: the last turn failed and no status followed it yet (the
	// crashed status that does is no news of its own).
	turnFailed bool
	// restarting re-runs the current turn in a fresh provider session
	// (the resume was refused before the turn did anything), or resumes
	// it after a rate limit (retryLater).
	restarting bool
	// retries counts the times the current turn went on by itself after a
	// rate limit; retryTimer waits for the next (nil: not waiting).
	retries    int
	retryTimer *time.Timer
	// lostContext says why the provider conversation was dropped; the next
	// fresh provider session is told (see continuityNotice).
	lostContext string
	// rollbackNotice, after a rollback, is what the next fresh provider
	// session is told instead (see rollbackNotice); a fork's first turn is
	// told its forkNotice so.
	rollbackNotice string
	// prepCancel stops the start under way (worktree, agent process),
	// begun at prepStarted; nil when the session is not PREPARING.
	prepCancel  context.CancelCauseFunc
	prepStarted time.Time
	// lastErr is the agent's last error this turn (e.g. a retry it keeps
	// making), and when: a stall after it is reported as that failure.
	lastErr   *provider.Failure
	lastErrAt time.Time
	// draft is the reply the agent is still writing (docs/reply-streaming.md):
	// draftQueued bytes of it are queued for subscribers (0: the next send
	// is the whole draft), draftTimer is the pending send, and
	// draftShown what subscribers have been sent of it.
	draft       strings.Builder
	draftQueued int
	draftTimer  *time.Timer
	draftShown  string
	// shown: the paths of the pictures this turn's replies showed, kept
	// when it ends (TurnCompleted.shown).
	shown []string

	// continuing: the id of the move to another machine under way
	// (Continue On, continue.go): it takes no new turns meanwhile.
	continuing      string
	forkRef         string
	copyDirtyFrom   string
	kickoffSnapshot string
	warming         bool
	warmDone        chan struct{}
	warmTurn        *warmupCapture
	// bgProc is the agent process row.Background is of; bgStop, why it is
	// being let go while that work goes on ("idle", "released"; 工单 #276).
	bgProc              provider.Session
	bgStop              string
	lastUserAt          time.Time
	unattendedSince     time.Time
	unattendedTurns     uint32
	unattendedInTokens  uint64
	unattendedOutTokens uint64
	unattendedCostUSD   float64
	// What the agent did by itself between turns (工单 #243): woke up and
	// went on, or was warmed automatically. offTurnAt is the last of it,
	// offTurnSince the first since it was last acknowledged (or the
	// last episode went quiet), offTurnWakes how many times, and the
	// usage what is known of it (a warm-up's; a wake reports none).
	offTurnAt    time.Time
	offTurnSince time.Time
	offTurnWakes uint32
	offTurnIn    uint64
	offTurnOut   uint64
	offTurnCost  float64
}

// continuityNotice tells an agent starting a fresh provider session in an
// existing Aide session that the earlier conversation is gone.
func continuityNotice(reason string, inPlace bool) string {
	if reason == "" {
		reason = "the agent's session ended"
	}
	r, _ := provider.Truncate(provider.Redact(reason), 300)
	work := "Work from previous turns is still in this worktree, committed once per turn; check `git log` and `git diff` to see what was done, "
	if inPlace {
		work = "Work from previous turns is still in this directory; look at its files (and `git status` if it is a git repository) to see what was done, "
	}
	return "[Aide] The earlier conversation in this session could not be restored (" + strings.TrimSpace(r) + "). " + work +
		"then continue with the request below.\n\n"
}

// isTerminal: an archived session takes no more messages until it is
// unarchived. Nothing else ends a session.
func isTerminal(s sessionv1.SessionStatus) bool {
	return s == sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED
}

// unavailable says why agent can't run here, for the agent that asked.
func unavailable(agent string, i provider.Info) string {
	switch i.Problem {
	case provider.ProblemAppWithoutCLI:
		if agent == "claude" && i.Detail == claude.WindowsApp {
			return "claude is not on this machine yet: open the Claude app's Code page once so it downloads Claude Code"
		}
		return fmt.Sprintf("%s's command line tool is not installed on this machine (only %s is)", agent, i.Detail)
	case provider.ProblemNoProcesses:
		return fmt.Sprintf("%s can't start on this machine: it is out of processes (%s)", agent, i.Detail)
	case provider.ProblemTimedOut:
		return fmt.Sprintf("%s on this machine did not answer when checked (%s)", agent, i.Binary)
	case provider.ProblemMissingRuntime:
		return fmt.Sprintf("%s on this machine can't run: %s, which runs it, is missing", agent, i.Detail)
	case provider.ProblemFailed:
		return fmt.Sprintf("%s on this machine can't run: %s", agent, i.Detail)
	}
	return fmt.Sprintf("%s is not installed on this machine", agent)
}

func cerr(code connect.Code, format string, a ...any) error {
	return connect.NewError(code, fmt.Errorf(format, a...))
}

func cerrReason(code connect.Code, reasonCode string, meta map[string]string, format string, a ...any) error {
	args := make([]string, 0, len(meta)*2)
	for k, v := range meta {
		args = append(args, k, v)
	}
	return reason.New(code, reasonCode, fmt.Sprintf(format, a...), args...)
}

func newUUID() string {
	b := make([]byte, 16)
	rand.Read(b)
	b[6] = b[6]&0x0f | 0x40
	b[8] = b[8]&0x3f | 0x80
	return fmt.Sprintf("%x-%x-%x-%x-%x", b[0:4], b[4:6], b[6:8], b[8:10], b[10:])
}

// Recover loads the sessions that are not archived after a restart. Running
// processes from the previous daemon are killed and those sessions marked
// crashed. A turn whose agent never got its prompt starts again.
func (s *Sessions) Recover() error {
	rows, err := s.st.Sessions(`status != ?`, int(sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED))
	if err != nil {
		return err
	}
	requeued := false
	for _, r := range rows {
		hadProc := r.Pgid > 0
		if hadProc { // the previous daemon's agent and everything it started, if still that agent (工单 #239 S-01)
			provider.KillTree(r.Pgid, r.PgidStart)
			r.Pgid, r.PgidStart = 0, 0
		}
		r.meta = s.loadSessionMeta(r.ID)
		r.metaLoaded = true
		seq, _ := s.st.MaxSeq(r.ID)
		s.catchUpProgress(r, seq)
		s.count(r.Status, 1)
		l := &live{id: r.ID, row: r, seq: seq, persistedSeq: seq, turn: r.Progress.GetTurnCount(), subs: map[chan *sessionv1.SessionEvent]bool{}, tools: map[string]string{}, idleSince: time.Now(),
			lastUserAt: r.UpdatedAt, asked: s.loadAsked(r.ID), fyi: s.loadFYI(r.ID)}
		if n := s.loadStartNotes(r.ID); n != (startNotes{}) {
			l.forkRef, l.copyDirtyFrom, l.rollbackNotice, l.notesSaved = n.ForkRef, n.CopyDirtyFrom, n.Notice, true
		}
		r.Queued = l.waiting()
		s.mu.Lock()
		s.live[r.ID] = l
		s.mu.Unlock()
		if hadProc { // stored forgotten, or the next start would kill by the number again
			s.storeQuietly(l)
		}
		// What it took and its agent was not given (工单 #239 S-02).
		unsent := s.loadMessages(unsentKey(r.ID))
		switch {
		case len(unsent) > 0 && !turnActive(r.Status) && r.Progress.GetTurnStartedAt() == nil:
			// A turn that never started (queued, preparing, or its start
			// failed): it starts again, as a retry of the start or a resend
			// of a message would expect.
			m := unsent[0]
			for _, o := range unsent[1:] {
				m = m.join(o)
			}
			l.pending, l.resume, l.queuedAt, l.unsentSaved = m, r.ProviderRef != "", time.Now(), true
			s.setStatus(l, sessionv1.SessionStatus_SESSION_STATUS_QUEUED, "aided restarted before the turn started: it starts again")
			requeued = true
		case r.Status != sessionv1.SessionStatus_SESSION_STATUS_IDLE && r.Status != sessionv1.SessionStatus_SESSION_STATUS_CRASHED:
			r.Progress.PendingQuestion = nil // it went with the agent process
			if turnActive(r.Status) || r.Status == sessionv1.SessionStatus_SESSION_STATUS_PREPARING {
				r.Progress.LastFailure = (&provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_AGENT_CRASHED, Message: "aided restarted during the turn"}).Proto()
			}
			s.setStatus(l, sessionv1.SessionStatus_SESSION_STATUS_CRASHED, "aided restarted")
			if len(unsent) > 0 { // sent during the turn, which failed: as finishTurn drops them, a resend is taken again
				s.st.Set(unsentKey(r.ID), []byte("[]"))
				s.dropQueuedMessages(r.ID, unsent...)
				msg := fmt.Sprintf("%d message(s) sent during the turn were not delivered because aided restarted; send them again", len(unsent))
				s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_Error{Error: &sessionv1.ErrorEvent{Message: msg}}})
			}
		}
		if len(l.asked) > 0 { // messages that waited for a turn of their own
			go s.startAsked(l)
		}
	}
	if requeued {
		s.dispatch()
	}
	return nil
}

// catchUpProgress brings a stored row's last event up to its events (工单
// #285): the row is stored with some events only, and events after it (the
// agent's output between turns, an error said after a turn) leave it
// behind. Read back after a restart as it was stored, the session would be
// an earlier state than the one its owner's devices hold, and they would
// keep that one, and drop every change after it that is no event, such as
// what the owner has seen of it.
func (s *Sessions) catchUpProgress(r *sessionRow, seq uint64) {
	p := r.Progress
	if seq <= p.GetLastEventSeq() {
		return
	}
	p.LastEventSeq = seq
	if evs, err := s.st.Events(r.ID, seq-1, 1); err == nil && len(evs) == 1 && evs[0].Ts != nil {
		p.LastEventAt = evs[0].Ts
	}
}

// ---------------------------------------------------------------------------
// Authorization helpers.

func (s *Sessions) canRead(p *Principal, r *sessionRow) bool {
	if p.Kind == PrincipalOwner || r.CreatedBy == p.ClientID {
		return true
	}
	g := p.Grant
	return g.TaskVisibility == identityv1.TaskVisibility_TASK_VISIBILITY_ALL && identity.Allows(g.ProjectIds, r.ProjectID)
}

// canWrite: the client that started the session, or Her, whose grant
// (her_machine_id) acts on every session she may read (docs/her-team.md
// §6.1); the owner, on a session one of the owner's devices started. An
// agent's session stays the agent's to drive.
func (s *Sessions) canWrite(p *Principal, r *sessionRow) bool {
	if p.Kind == PrincipalOwner {
		return r.CreatedBy == p.ID()
	}
	if p.Kind != PrincipalClient {
		return false
	}
	if p.Grant == nil || !identity.Allows(p.Grant.ProjectIds, r.ProjectID) || !identity.Allows(p.Grant.Agents, r.Agent) {
		return false
	}
	return r.CreatedBy == p.ClientID || p.Grant.GetHerMachineId() != "" && s.canRead(p, r)
}

// canControl: who may interrupt or archive r. The owner, on any session;
// whoever may write it; and the owner's personal agents, which act for the
// owner (工单 #284, 所有者 2026-12-16): on any session of the account they can
// see, within their grant's projects and agents, whoever started it. An agent
// of another account never has a grant here; one with a grant of another
// account is refused all the same. A coding agent on a machine keeps to the
// sessions it started.
func (s *Sessions) canControl(p *Principal, r *sessionRow) bool {
	return p.Kind == PrincipalOwner || s.canWrite(p, r) || s.forOwner(p, r)
}

// forOwner: p is a personal agent of this machine's owner that may stop r for
// the owner, though it did not start r (canControl).
func (s *Sessions) forOwner(p *Principal, r *sessionRow) bool {
	if p.Kind != PrincipalClient || r.CreatedBy == p.ClientID || !identity.PersonalAgent(p.Grant) {
		return false
	}
	if s.ownerID == nil || p.Grant.GetOwnerId() == "" || p.Grant.GetOwnerId() != s.ownerID() {
		return false
	}
	return s.canRead(p, r) && identity.Allows(p.Grant.ProjectIds, r.ProjectID) && identity.Allows(p.Grant.Agents, r.Agent)
}

// findToControl is find for an interrupt or an archive (canControl).
func (s *Sessions) findToControl(p *Principal, id string) (*live, *sessionRow, error) {
	l, r, err := s.find(p, id, false)
	if err != nil {
		return nil, nil, err
	}
	if !s.canControl(p, r) {
		return nil, nil, cerr(connect.CodePermissionDenied, "only the client that started the session, the owner or the owner's personal agents may stop or archive it")
	}
	return l, r, nil
}

// controlledFor records in r's session that an agent stopped or archived it
// for the owner (工单 #284): the owner sees who, and when, in its record.
func (s *Sessions) controlledFor(l *live, p *Principal, r *sessionRow, action string) {
	if p.Kind != PrincipalClient || r.CreatedBy == p.ClientID {
		return
	}
	s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_AgentControl{AgentControl: &sessionv1.AgentControl{Action: action, By: p.ClientID, ByName: p.Name()}}})
}

func (s *Sessions) find(p *Principal, id string, write bool) (*live, *sessionRow, error) {
	s.mu.Lock()
	l := s.live[id]
	s.mu.Unlock()
	var r *sessionRow
	if l != nil {
		l.mu.Lock()
		r = cloneRow(l.row)
		l.mu.Unlock()
	} else {
		var err error
		if r, err = s.st.Session(id); err != nil {
			return nil, nil, err
		}
	}
	if r == nil || !s.canRead(p, r) {
		// Keyed (session_not_found): the owner's devices tell a session that is gone from one they cannot read
		// now, and forget what they kept of it (工单 #297 #35).
		return nil, nil, cerrReason(connect.CodeNotFound, "session_not_found", map[string]string{"session": id}, "session %s not found", id)
	}
	if write && !s.canWrite(p, r) {
		if p.Kind == PrincipalOwner {
			return nil, nil, cerr(connect.CodePermissionDenied, "session %s was started by an agent: only it sends the session messages (you can answer its questions or interrupt it)", id)
		}
		return nil, nil, cerr(connect.CodePermissionDenied, "only the client that started the session may change it")
	}
	return l, r, nil
}

// ---------------------------------------------------------------------------
// RPC operations.

// Start starts a session for a client, within its grant, or for the owner
// from one of the owner's devices, on any project and coding agent here
// (created_by "owner"; docs/technical-design.md §3.4).
func (s *Sessions) Start(ctx context.Context, p *Principal, req *sessionv1.StartSessionRequest) (*sessionv1.Session, error) {
	return s.start(ctx, p, req, startOpts{})
}

// resumed is a conversation an agent had outside Aide that a session goes
// on with (工单 #181): the agent's own id of it and the folder it worked
// in, worked in where it is (never a worktree of Aide's, never removed).
type resumed struct{ ref, dir string }

// startOpts is how a start differs from a plain one: ext, a conversation
// it goes on with; notice, what its first turn's fresh agent conversation
// is told before the prompt (a fork's, see forkNotice).
type startOpts struct {
	ext            *resumed
	notice         string
	forkRef        string
	inPlaceDir     string
	copyDirtyFrom  string
	meta           sessionMeta
	hasMeta        bool
	rescuedEvent   *sessionv1.SessionRescued
	beforeDispatch func(sessionID string)
}

func (s *Sessions) start(ctx context.Context, p *Principal, req *sessionv1.StartSessionRequest, opts startOpts) (*sessionv1.Session, error) {
	ext := opts.ext
	if p.Kind != PrincipalClient && p.Kind != PrincipalOwner {
		return nil, cerr(connect.CodePermissionDenied, "only clients and the owner may start sessions")
	}
	owner := p.Kind == PrincipalOwner
	g := p.Grant
	if req.IdempotencyKey != "" {
		// One start of a key at a time (工单 #239 S-03): a retry that comes
		// while the first is being made waits, then finds its session (or,
		// when it failed, tries itself).
		release, err := s.holdSend(ctx, "start\x00"+p.ID()+"\x00"+req.IdempotencyKey)
		if err != nil {
			return nil, reason.New(connect.CodeUnavailable, "start_in_progress", "the same start is still under way; try again")
		}
		defer release()
		if id, err := s.st.Idempotent(p.ID(), req.IdempotencyKey); err != nil {
			return nil, err
		} else if id != "" {
			l, r, err := s.find(p, id, false)
			if err != nil {
				return nil, err
			}
			if l != nil {
				l.mu.Lock()
				r = cloneRow(l.row)
				l.mu.Unlock()
			}
			return s.toProto(r), nil
		}
	}
	if s.paused() {
		return nil, reason.New(connect.CodeUnavailable, "machine_paused", "this machine is paused by its owner")
	}
	if !owner && !identity.Allows(g.Agents, req.Agent) {
		return nil, cerr(connect.CodePermissionDenied, "agent %q is not in this client's grant", req.Agent)
	}
	prov := s.provider(req.Agent)
	if prov == nil {
		return nil, cerr(connect.CodeInvalidArgument, "unknown agent %q (one of: %s)", req.Agent, strings.Join(AgentNames(), ", "))
	}
	var repo githubRepo
	if req.Repo != "" {
		if req.ProjectId != "" {
			return nil, cerr(connect.CodeInvalidArgument, "give a project or a repository, not both")
		}
		var err error
		if repo, err = parseGitHubRepo(req.Repo); err != nil {
			return nil, cerr(connect.CodeInvalidArgument, "%v", err)
		}
		req = proto.CloneOf(req)
		req.ProjectId = repo.projectID()
		if !owner && !identity.Allows(g.ProjectIds, req.ProjectId) {
			return nil, cerr(connect.CodePermissionDenied, "GitHub repository %s is not in this client's grant: it needs a grant for every project, or for project %q", repo, req.ProjectId)
		}
	}
	// No project named: the agent's default workspace here (工单 #230), never
	// a list's first, never none; without one, said so.
	if req.ProjectId == "" && req.Repo == "" && s.defaultProject != nil {
		def := s.defaultProject(req.Agent)
		if def == "" {
			return nil, reason.New(connect.CodeFailedPrecondition, "no_default_project",
				fmt.Sprintf("no project named, and %s has no default workspace on this machine: name a project, or set one of its projects as its default (add a project first if it has none)", req.Agent), "agent", req.Agent)
		}
		req = proto.CloneOf(req)
		req.ProjectId = def
	}
	// A project merged into another (工单 #298): a client, a contact or a
	// room that still names it starts in the one kept (the same folder),
	// which its grant must allow.
	if to, err := s.st.MergedInto(req.ProjectId); err != nil {
		return nil, err
	} else if to != "" {
		req = proto.CloneOf(req)
		req.ProjectId = to
	}
	if !owner && req.ProjectId == aideBridgeProject {
		return nil, cerr(connect.CodePermissionDenied, "project %q is reserved for the owner", req.ProjectId)
	}
	if !owner && !identity.Allows(g.ProjectIds, req.ProjectId) {
		return nil, cerr(connect.CodePermissionDenied, "project %q is not in this client's grant", req.ProjectId)
	}
	if paused, until := s.agentPausedUntil(req.Agent); paused {
		if until.IsZero() {
			return nil, reason.New(connect.CodeFailedPrecondition, "agent_paused", fmt.Sprintf("%s is paused on this machine by its owner: resume it to start sessions with it", req.Agent), "agent", req.Agent)
		}
		return nil, reason.New(connect.CodeFailedPrecondition, "agent_paused_until", fmt.Sprintf("%s is paused on this machine by its owner until %s", req.Agent, until.UTC().Format(time.RFC3339)), "agent", req.Agent, "until", until.UTC().Format(time.RFC3339))
	}
	proj, err := s.st.Project(req.ProjectId)
	if err != nil {
		return nil, err
	}
	newProject := repo.Name != "" && proj == nil
	if repo.Name != "" {
		if proj, err = s.repoProject(proj, repo); err != nil {
			return nil, err
		}
	}
	if proj == nil {
		return nil, reason.New(connect.CodeNotFound, "project_missing", fmt.Sprintf("project %q does not exist on this machine", req.ProjectId), "project", req.ProjectId)
	}
	if !proj.AllowsAgent(req.Agent) {
		return nil, cerr(connect.CodePermissionDenied, "project %q is not set up for agent %q (it is for: %s)", req.ProjectId, req.Agent, strings.Join(proj.Agents, ", "))
	}
	if proj.InPlace() && req.BaseRef != "" {
		return nil, cerr(connect.CodeInvalidArgument, "project %q works in place (no worktree), so it has no base ref", req.ProjectId)
	}
	if why := s.outOfProcesses(); why != "" {
		return nil, cerr(connect.CodeUnavailable, "this machine can't start programs now: %s; start the session on another machine, or ask the owner to quit what holds them", why)
	}
	info := s.info(req.Agent)
	if !info.Available {
		return nil, reason.New(connect.CodeFailedPrecondition, "agent_unavailable", unavailable(req.Agent, info), "agent", req.Agent)
	}
	set, err := s.startSettings(req, proj, prov, info, false)
	if err != nil {
		return nil, err
	}
	acpAutoAllow, err := resolveStartAutoAllow(req.AcpAutoAllow, s.st.ProjectAutoAllow(proj.ID))
	if err != nil {
		return nil, err
	}
	// Saved Agent recipe validation (#267): fail explicitly when any referenced
	// skill or MCP server is missing rather than silently downgrading.
	recipePrompt, recipeMCP, err := s.resolveSavedAgentRecipe(proj.Path, req.SystemPrompt, req.Skills, req.McpServers)
	if err != nil {
		return nil, err
	}
	outputs, err := expectedOutputs(req.ExpectedOutputs)
	if err != nil {
		return nil, err
	}
	if strings.TrimSpace(req.Prompt) == "" && len(req.Attachments) == 0 {
		return nil, cerr(connect.CodeInvalidArgument, "prompt is empty")
	}
	if err := checkAttachments(req.Prompt, req.Attachments); err != nil {
		return nil, err
	}
	text, err := s.expandPrompt(p, req.Prompt)
	if err != nil {
		return nil, err
	}
	if max := g.GetMaxConcurrentSessions(); max > 0 && s.activeFor(p.ClientID) >= int(max) {
		return nil, cerr(connect.CodeResourceExhausted, "this client already has %d active sessions", max)
	}
	baseRef, repoBranch := req.BaseRef, ""
	if repo.Name != "" {
		// Reached now, so that one the machine can't reach fails here; it is
		// cloned or fetched as the session starts.
		if repoBranch, err = remoteBranch(ctx, repo, req.BaseRef); err != nil {
			return nil, err
		}
		baseRef = "refs/remotes/origin/" + repoBranch
		if newProject {
			if err := s.st.PutProject(*proj); err != nil {
				return nil, err
			}
			s.changes().project(proj.ID)
		}
	}
	id := "s_" + strings.TrimPrefix(s.machineID, "m_")[:8] + "_" + strings.ToLower(ulid.Make().String())
	prompt, err := newMessage(s.attachmentsDir(id), text, req.Attachments)
	if err != nil {
		return nil, fmt.Errorf("saving attachments: %w", err)
	}
	now := time.Now()
	title := provider.CleanTitle(req.Title)
	if title == "" {
		title = provider.CleanTitle(req.Prompt)
	}
	meta := opts.meta
	if !opts.hasMeta {
		meta = sessionMeta{}
	}
	meta.AcpAutoAllow = acpAutoAllow
	meta.RequestedModel, meta.RequestedEffort, meta.RequestedMode = req.Model, req.Effort, req.Mode
	if req.AutoWarmup {
		meta.AutoWarmup = true
	}
	if req.SavedAgentId != "" {
		meta.SavedAgentID = req.SavedAgentId
	}
	if recipePrompt != "" {
		meta.SystemPrompt = recipePrompt
	}
	if len(req.Skills) > 0 {
		meta.Skills = slices.Clone(req.Skills)
	}
	if len(recipeMCP) > 0 {
		meta.MCPServers = recipeMCP
	}
	if len(outputs) > 0 {
		meta.ExpectedOutputs = outputs
	}
	meta.ExpectPullRequest = req.ExpectPullRequest
	meta.TitleBy = ""
	if provider.CleanTitle(req.Title) != "" {
		meta.TitleBy = titleSet
	}
	r := &sessionRow{ID: id, ProjectID: req.ProjectId, Agent: req.Agent,
		Status: sessionv1.SessionStatus_SESSION_STATUS_QUEUED, CreatedBy: p.ID(), GrantID: g.GetGrantId(), Model: set.Model, Effort: set.Effort, Speed: set.Speed, Mode: set.Mode,
		BaseCommit: baseRef, Workspace: proj.Workspace, QuestionTimeout: -1, Title: title, Conversation: req.Conversation, Progress: &sessionv1.SessionProgress{Phase: "queued"}, CreatedAt: now, UpdatedAt: now,
		metaLoaded: true, meta: meta}
	if repo.Name != "" {
		r.Repo, r.RepoURL, r.RepoBranch = repo.String(), repo.URL, repoBranch
	}
	// It keeps the agent's account it starts with for its life (工单 #191);
	// one Claude Code kept on its own is in its normal home's.
	if s.account != nil && ext == nil {
		r.Account = s.account(req.Agent)
	}
	if opts.inPlaceDir != "" {
		r.Workspace, r.Worktree = identityv1.Workspace_WORKSPACE_IN_PLACE, opts.inPlaceDir
	}
	if ext != nil { // in its own folder, resuming its conversation from the first turn
		r.Workspace, r.Worktree, r.ProviderRef = identityv1.Workspace_WORKSPACE_IN_PLACE, ext.dir, ext.ref
	}
	if req.QuestionTimeoutSeconds != nil {
		r.QuestionTimeout = int(*req.QuestionTimeoutSeconds)
	}
	s.count(r.Status, 1)
	prompt.by, prompt.conv, prompt.byName = p.ID(), req.Conversation, p.Name()
	if p.literal {
		prompt.conv = roomConv
	}
	l := &live{id: id, row: r, subs: map[chan *sessionv1.SessionEvent]bool{}, tools: map[string]string{}, pending: prompt, lastEvent: now, queuedAt: now,
		asker: p.ID(), askerConv: prompt.conv, resume: ext != nil, rollbackNotice: opts.notice,
		forkRef: opts.forkRef, copyDirtyFrom: opts.copyDirtyFrom, lastUserAt: now}
	s.saveUnsent(l) // before the session is stored: its prompt is never lost (工单 #239 S-02)
	s.saveStartNotes(l)
	s.mu.Lock()
	s.live[id] = l
	s.mu.Unlock()
	s.audit.Log(AuditRecord{Kind: "session.start", Subject: p.ID(), Session: id, Action: req.Agent + " " + req.ProjectId, Decision: "allow",
		Detail: fmt.Sprintf("prompt_sha=%s%s", sha(req.Prompt), filesDetail(prompt.files))})
	s.auditPluginCommand(p, id, req.Prompt)
	// The QUEUED status event carries the row; wait for it (and the
	// idempotency key) to commit so a started session survives a crash.
	// Not r.Status: once in s.live, dispatch may already be moving it on.
	queued := &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_Status{Status: &sessionv1.StatusChanged{Status: sessionv1.SessionStatus_SESSION_STATUS_QUEUED}}}
	s.emit(l, queued)
	if opts.rescuedEvent != nil {
		s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_SessionRescued{SessionRescued: opts.rescuedEvent}})
	}
	var idem *idemKey
	if req.IdempotencyKey != "" {
		idem = &idemKey{p.ID(), req.IdempotencyKey, id}
	}
	commit := time.Now()
	err = s.w.sync(writeOp{idem: idem})
	mStartCommit.Since(commit)
	if err != nil { // never stored: forget it
		s.mu.Lock()
		delete(s.live, id)
		s.mu.Unlock()
		l.mu.Lock()
		st := l.row.Status
		l.mu.Unlock()
		s.count(st, -1)
		return nil, err
	}
	l.mu.Lock() // as it is now: it may have changed since it went live
	if !l.row.meta.isZero() {
		s.saveSessionMeta(id, l.row.meta)
	}
	l.mu.Unlock()
	var ns noticeSession
	if s.notice != nil && !owner {
		l.mu.Lock()
		ns = noticeSession{id, l.row.Title, l.row.CreatedBy, l.row.ProjectID, l.row.Agent, l.asker, l.askerConv, l.row.Conversation, nil, nil}
		l.mu.Unlock()
	}
	if opts.beforeDispatch != nil {
		opts.beforeDispatch(id)
	}
	s.dispatch()
	if s.notice != nil && !owner { // the owner hears of a session an agent started
		go s.notice(ns, queued)
	}
	l.mu.Lock()
	defer l.mu.Unlock()
	return s.toProto(l.row), nil
}

// startSettings is what a session of req in proj runs with, refusing a
// model, effort or mode the agent does not offer here. The client's model,
// effort and mode, else the machine's defaults; what neither sets follows
// the agent's own configuration. A DSH session's permission preset not
// chosen for it is its project's, when the project has one
// (SetProjectPermission), before the machine's. later: the session starts
// later (an automation's, checked as it is saved, 工单 #189), so what an
// ACP agent tells only once a session of it ran here, its modes and its
// models' efforts, is not refused while not told yet.
func (s *Sessions) startSettings(req *sessionv1.StartSessionRequest, proj *Project, prov provider.Provider, info provider.Info, later bool) (provider.Settings, error) {
	set := s.defaults(req.Agent)
	projectMode := ""
	if req.Agent == dshAgent || req.Agent == "antigravity" && hasMode(info, proj.DSHPreset) {
		// Antigravity takes it where it has a mode of that name (the three
		// presets DSH and it share, 工单 #111); one of DSH's own presets is
		// no reason to refuse its sessions, which then start with the
		// machine's default for it.
		projectMode = proj.DSHPreset
	}
	ceiling := claudeCeiling(req.Agent, proj)
	if ceiling != "" {
		// A Claude Code session is held to its project's preset (工单 #200),
		// which it starts in when none is chosen for it, as DSH's do.
		projectMode = ceiling
	}
	set.Model, set.Effort, set.Mode = cmp.Or(req.Model, set.Model), cmp.Or(req.Effort, set.Effort), cmp.Or(req.Mode, projectMode, set.Mode)
	// No mode chosen, for the session, its project or by the machine: the
	// agent's own default, as agent list shows it (default_mode), named to
	// the agent and recorded as the session's mode, never left out (工单
	// #280: DSH started with none exited as it started, where the same
	// preset named ran; Antigravity's is Aide's gate's only enforcement).
	// Claude Code's provider runs "" as its own default itself, which its
	// sessions keep showing as that (工单 #200).
	ownMode := req.Agent != "claude"
	if ownMode {
		set.Mode = cmp.Or(set.Mode, info.Own.Mode)
	}
	if sp, ok := prov.(provider.ScopedModels); ok && sp.ScopedModels() {
		// Its models are its sessions' catalogs, not the machine's list (工单 #197): an effort none told of yet
		// is the agent's to refuse, at the start, not Aide's to call one it takes none of.
		info.SomeEfforts = true
	}
	_, isACP := prov.(*acp.Provider)
	untold := later && isACP
	if untold && len(info.Models) == 0 {
		info.SomeEfforts = true
	}
	if err := checkSettings(req.Agent, info, req.Model, req.Effort, cmp.Or(set.Model, info.Own.Model)); err != nil {
		return set, err
	}
	if untold && len(info.Modes) == 0 {
		return set, nil
	}
	if err := checkMode(req.Agent, info, cmp.Or(req.Mode, projectMode)); err != nil {
		return set, err
	}
	if err := checkDefaultMode(req.Agent, info, set.Mode, ownMode); err != nil {
		return set, err
	}
	return set, checkCeiling(req.Agent, proj, set.Mode)
}

func (s *Sessions) activeFor(clientID string) int {
	s.mu.Lock()
	defer s.mu.Unlock()
	n := 0
	for _, l := range s.live {
		l.mu.Lock()
		st := l.row.Status
		if l.row.CreatedBy == clientID && (st == sessionv1.SessionStatus_SESSION_STATUS_QUEUED ||
			st == sessionv1.SessionStatus_SESSION_STATUS_PREPARING || turnActive(st)) {
			n++
		}
		l.mu.Unlock()
	}
	return n
}

// Counts returns live sessions by status ("running", "idle", ...).
func (s *Sessions) Counts() map[string]uint32 {
	out := map[string]uint32{}
	for i := range s.counts {
		if n := s.counts[i].Load(); n > 0 {
			out[strings.ToLower(strings.TrimPrefix(sessionv1.SessionStatus(i).String(), "SESSION_STATUS_"))] = uint32(n)
		}
	}
	return out
}

// Running counts sessions that hold a slot.
func (s *Sessions) Running() int {
	return int(s.counts[sessionv1.SessionStatus_SESSION_STATUS_PREPARING].Load() + s.counts[sessionv1.SessionStatus_SESSION_STATUS_RUNNING].Load() +
		s.counts[sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT].Load())
}

func (s *Sessions) Get(p *Principal, id string) (*sessionv1.Session, error) {
	l, r, err := s.find(p, id, false)
	if err != nil {
		return nil, err
	}
	if l == nil {
		return ownersOnly(p, s.toProto(r)), nil
	}
	l.mu.Lock() // r is the live row, changed by the session's goroutines
	sess := ownersOnly(p, s.toProto(r))
	l.mu.Unlock()
	s.noteResultRead(p, sess)
	return sess, nil
}

// List returns the sessions p can read: all of them, or one page (with
// where the next starts) when req has a limit; in req's view.
func (s *Sessions) List(p *Principal, req *sessionv1.ListSessionsRequest) ([]*sessionv1.Session, *sessionv1.SessionCursor, error) {
	list, next, err := s.list(p, req)
	for _, sess := range list {
		ownersOnly(p, sess)
	}
	if req.View == sessionv1.SessionView_SESSION_VIEW_BASIC {
		list = BasicSessions(list)
	}
	return list, next, err
}

func (s *Sessions) list(p *Principal, req *sessionv1.ListSessionsRequest) ([]*sessionv1.Session, *sessionv1.SessionCursor, error) {
	if req.Limit > 0 {
		return s.listPage(p, req)
	}
	rows, err := s.st.Sessions("")
	if err != nil {
		return nil, nil, err
	}
	var out []*sessionv1.Session
	for _, r := range rows {
		s.mu.Lock()
		l := s.live[r.ID]
		s.mu.Unlock()
		if l != nil {
			l.mu.Lock()
			r = cloneRow(l.row)
			l.mu.Unlock()
		}
		if !s.canRead(p, r) {
			continue
		}
		if req.Status != 0 && r.Status != req.Status {
			continue
		}
		if req.Since != nil && r.UpdatedAt.Before(req.Since.AsTime()) {
			continue
		}
		out = append(out, s.toProto(r))
	}
	return out, nil, nil
}

// ActiveByProject counts the sessions with a turn in progress (queued,
// preparing, running, or waiting for an answer) in each project.
func (s *Sessions) ActiveByProject() map[string]uint32 {
	s.mu.Lock()
	ls := make([]*live, 0, len(s.live))
	for _, l := range s.live {
		ls = append(ls, l)
	}
	s.mu.Unlock()
	out := map[string]uint32{}
	for _, l := range ls {
		l.mu.Lock()
		status, project := l.row.Status, l.row.ProjectID
		l.mu.Unlock()
		switch status {
		case sessionv1.SessionStatus_SESSION_STATUS_QUEUED, sessionv1.SessionStatus_SESSION_STATUS_PREPARING,
			sessionv1.SessionStatus_SESSION_STATUS_RUNNING, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT:
			out[project]++
		}
	}
	return out
}

func (s *Sessions) Send(ctx context.Context, p *Principal, id, text string, atts []*sessionv1.Attachment) (*sessionv1.Session, error) {
	return s.SendWithID(ctx, p, id, text, atts, "", 0)
}

// maxClientMessageID bounds SendMessageRequest.client_message_id (a UUID
// is 36 characters).
const maxClientMessageID = 128

// SendWithID delivers a message to a session, deduplicating weak-network
// resends that carry the same non-empty clientMsgID (工单 #115): a resend
// of one already taken saves nothing and starts nothing, and one that
// comes while the first is still being delivered waits for its outcome.
func (s *Sessions) SendWithID(ctx context.Context, p *Principal, id, text string, atts []*sessionv1.Attachment, clientMsgID string, clientSeq uint64) (*sessionv1.Session, error) {
	return s.SendWithRequest(ctx, p, &sessionv1.SendMessageRequest{SessionId: id, Text: text, Attachments: atts, ClientMessageId: clientMsgID, ClientSeq: clientSeq})
}

// SendWithRequest delivers a SendMessageRequest: SendWithID, into the
// running turn or the next one as its mode says (工单 #302), preserving
// ForwardedInfo provenance and honoring expect_reply=false (record-only
// forward, 工单 #263).
func (s *Sessions) SendWithRequest(ctx context.Context, p *Principal, req *sessionv1.SendMessageRequest) (*sessionv1.Session, error) {
	id, text, atts, clientMsgID := req.SessionId, req.Text, req.Attachments, req.ClientMessageId
	if len(clientMsgID) > maxClientMessageID {
		return nil, cerr(connect.CodeInvalidArgument, "client_message_id is %d bytes; at most %d", len(clientMsgID), maxClientMessageID)
	}
	l, _, err := s.find(p, id, true)
	if err != nil {
		return nil, err
	}
	if err := checkAttachments(text, atts); err != nil {
		return nil, err
	}
	if l == nil {
		return nil, reason.New(connect.CodeFailedPrecondition, "session_archived", fmt.Sprintf("session %s is archived (read-only); unarchive it to send messages", id))
	}
	if s.paused() {
		return nil, reason.New(connect.CodeUnavailable, "machine_paused", "this machine is paused by its owner")
	}
	expanded, err := s.expandPrompt(p, text)
	if err != nil {
		return nil, err
	}
	if clientMsgID != "" {
		release, err := s.holdSend(ctx, p.ID()+"\x00"+id+"\x00"+clientMsgID)
		if err != nil {
			return nil, err
		}
		defer release()
		// Before any file is saved: a resend leaves nothing behind.
		dup, err := s.st.ReserveSentMessage(p.ID(), id, clientMsgID, req.ClientSeq)
		if err != nil {
			return nil, err
		}
		if dup {
			l.mu.Lock()
			defer l.mu.Unlock()
			return s.toProto(l.row), nil
		}
	}
	m, err := newMessage(s.attachmentsDir(id), expanded, atts)
	if err != nil {
		if clientMsgID != "" {
			s.st.ForgetSentMessage(p.ID(), id, clientMsgID)
		}
		return nil, fmt.Errorf("saving attachments: %w", err)
	}
	m.by, m.byName, m.mode = p.ID(), p.Name(), req.Mode
	if p.literal {
		m.conv = roomConv
	}
	if clientMsgID != "" {
		m.clientIDs = []string{clientMsgID}
	}
	m.forwarded = req.Forwarded
	// Record-only forward (expect_reply=false, 工单 #263): persist the forwarded
	// UserMessage event and attachments in the target session without waking the bot.
	if req.Forwarded != nil && req.ExpectReply != nil && !*req.ExpectReply {
		s.emitUser(l, m)
		l.mu.Lock()
		l.row.UpdatedAt = time.Now()
		sess := s.toProto(l.row)
		l.mu.Unlock()
		s.storeRow(l, false)
		s.audit.Log(AuditRecord{Kind: "session.forward", Subject: p.ID(), Session: id, Decision: "allow", Detail: "record_only=true" + filesDetail(m.files)})
		return sess, nil
	}
	if s.quotaResumeOff != nil { // a message now: no resume waits for the quota (工单 #297 #4)
		s.quotaResumeOff(id, false)
	}
	delivered, err := s.take(ctx, l, m)
	if err != nil {
		// Not taken: nothing of it stays, and a resend may try again. Taken
		// but its turn failed to start: the session recorded it, so a
		// resend is the same message and is not taken twice.
		if delivered == "" {
			m.dropFiles()
			if clientMsgID != "" {
				s.st.ForgetSentMessage(p.ID(), id, clientMsgID)
			}
		}
		return nil, err
	}
	s.audit.Log(AuditRecord{Kind: "session.send", Subject: p.ID(), Session: id, Decision: "allow", Detail: "message_sha=" + sha(text) + filesDetail(m.files)})
	s.auditPluginCommand(p, id, text)
	l.mu.Lock()
	defer l.mu.Unlock()
	return s.toProto(l.row), nil
}

// holdSend lets one send of a client_message_id (key) be delivered at a
// time: another with the same key waits until the first is done, and
// then finds it taken or, if it failed, tries itself. The caller calls
// the returned release when done. Waiting is cut short by ctx with a
// retryable error.
func (s *Sessions) holdSend(ctx context.Context, key string) (func(), error) {
	for {
		s.sendMu.Lock()
		if s.sending == nil {
			s.sending = map[string]chan struct{}{}
		}
		busy, ok := s.sending[key]
		if !ok {
			done := make(chan struct{})
			s.sending[key] = done
			s.sendMu.Unlock()
			return func() {
				s.sendMu.Lock()
				delete(s.sending, key)
				s.sendMu.Unlock()
				close(done)
			}, nil
		}
		s.sendMu.Unlock()
		select {
		case <-busy:
		case <-ctx.Done():
			return nil, reason.New(connect.CodeUnavailable, "send_in_progress", "the same message is still being delivered; try again")
		}
	}
}

// take delivers a message by the session's state: a new turn when idle,
// into the running turn when the agent takes input mid-turn, otherwise
// as the turn after the current one. A message from someone else than the
// turn's asker, an agent and its name (docs/agent-names.md §6), never goes
// into that turn and never answers its question: it waits for a turn of
// its own (docs/agent-messages.md §7.2). m.mode chooses between the running
// turn and the next (工单 #302): a steer goes past the messages already
// waiting for the next turn, which stay as they are, in their order. It says
// what became of m: "turn", "joined", "answer" or "queued".
func (s *Sessions) take(ctx context.Context, l *live, m message) (string, error) {
	// ordered: l.emitMu is held as m joins a turn being restarted, so that
	// m is recorded in that turn before an interrupt that comes right then
	// ends it (工单 #239 7.1). It is taken before l.mu, as emit takes them.
	ordered := false
	for {
		l.mu.Lock()
		if joins := l.joinsRestart(m); joins != ordered {
			if ordered {
				l.emitMu.Unlock()
				ordered = false
			} else {
				l.mu.Unlock()
				l.emitMu.Lock()
				ordered = true
				continue
			}
		}
		if l.warming && l.warmDone != nil || l.rollback != nil {
			wait := l.warmDone
			if l.rollback != nil { // its worktree is being reset (工单 #239 S-07)
				wait = l.rollback
			}
			l.mu.Unlock()
			select {
			case <-wait:
				continue
			case <-ctx.Done():
				return "", ctx.Err()
			}
		}
		if l.continuing != "" && (l.row.Status != sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT || l.finishing || len(l.questions) == 0) {
			// Moving to another machine: only the question its last turn
			// asks is answered here (工单 #250).
			l.mu.Unlock()
			if ordered {
				l.emitMu.Unlock()
			}
			return "", reason.New(connect.CodeFailedPrecondition, "session_continuing", fmt.Sprintf("session %s is moving to another machine: send it there once it has moved", l.id), "session", l.id)
		}
		if m.fyi && (l.row.Status != sessionv1.SessionStatus_SESSION_STATUS_RUNNING || l.asker != m.by || l.askerConv != m.conv) {
			// For information only: it starts no turn and answers no
			// question; the next turn takes it (nextTurn).
			l.fyi = append(l.fyi, m)
			s.saveFYI(l)
			l.mu.Unlock()
			return "queued", nil
		}
		if (l.asker != m.by || l.askerConv != m.conv) && turnBusy(l.row.Status) {
			l.asked = append(l.asked, m.queued())
			s.saveAsked(l)
			l.mu.Unlock()
			s.storeQuietly(l) // its queued messages changed
			return "queued", nil
		}
		switch l.row.Status {
		case sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT: // the answer to the agent's question
			if l.finishing || len(l.questions) == 0 || m.mode == sessionv1.SendMode_SEND_MODE_QUEUE {
				// The turn is being finished: its questions go with it, and
				// m waits for the next turn (工单 #239 S-L02). So does one
				// sent for the next turn before the agent asked.
				break
			}
			l.mu.Unlock()
			if s.answerWithText(l, m.by, m.answerText(), m.clientIDs) {
				return "answer", nil
			}
			continue // answered meanwhile
		case sessionv1.SessionStatus_SESSION_STATUS_IDLE, sessionv1.SessionStatus_SESSION_STATUS_CRASHED:
			if m.mode == sessionv1.SendMode_SEND_MODE_STEER { // the turn it was for is over
				m = m.queued()
			}
			return "turn", s.nextTurn(ctx, l, m)
		case sessionv1.SessionStatus_SESSION_STATUS_QUEUED: // not started: one prompt
			restarting := l.restarting
			if restarting && m.mode == sessionv1.SendMode_SEND_MODE_QUEUE {
				break // that turn had begun: not into it
			}
			if restarting {
				m.route = sessionv1.MessageRoute_MESSAGE_ROUTE_STEERED
			} else if m.mode == sessionv1.SendMode_SEND_MODE_STEER { // the turn it was for is over
				m = m.queued()
			}
			l.pending = l.pending.join(m)
			if restarting {
				l.restartJoined = append(l.restartJoined, m)
			}
			s.saveUnsent(l)
			l.mu.Unlock()
			if restarting { // a restarted turn records no prompt of its own
				s.emitUserOrdered(l, m)
				l.emitMu.Unlock()
				if s.joining != nil {
					s.joining()
				}
			}
			return "joined", nil
		case sessionv1.SessionStatus_SESSION_STATUS_RUNNING:
			// Not once it is being finished: that ends the turn, and m waits
			// for the next one (工单 #239 S-L01).
			if m.mode == sessionv1.SendMode_SEND_MODE_QUEUE {
				break
			}
			if l.retryTimer != nil && !l.finishing { // waiting to retry after a rate limit: now, with m
				m.route = sessionv1.MessageRoute_MESSAGE_ROUTE_STEERED
				s.startRetry(l, m, true)
				return "joined", nil
			}
			ps, turn := l.sess, l.turn
			if ps == nil || l.finishing {
				break
			}
			l.mu.Unlock()
			l.steerMu.Lock()
			l.mu.Lock()
			// Not into a turn that began while m waited for another's steer.
			same := l.sess == ps && l.turn == turn && l.row.Status == sessionv1.SessionStatus_SESSION_STATUS_RUNNING
			l.mu.Unlock()
			taken := same && s.steer(ctx, l, ps, m)
			l.steerMu.Unlock()
			if taken {
				return "joined", nil
			}
			if !same {
				continue
			}
			l.mu.Lock()
			if st := l.row.Status; st != sessionv1.SessionStatus_SESSION_STATUS_RUNNING {
				l.mu.Unlock()
				continue // the turn ended meanwhile
			}
		case sessionv1.SessionStatus_SESSION_STATUS_PREPARING:
		default:
			l.mu.Unlock()
			return "", reason.New(connect.CodeFailedPrecondition, "session_archived", fmt.Sprintf("session %s is archived (read-only); unarchive it to send messages", l.id))
		}
		if l.row.Status != sessionv1.SessionStatus_SESSION_STATUS_PREPARING || m.mode == sessionv1.SendMode_SEND_MODE_QUEUE {
			m = m.queued() // else its agent, once started, may take it into this turn (prepare)
		}
		l.followUps = append(l.followUps, m)
		s.saveUnsent(l)
		l.mu.Unlock()
		s.storeQuietly(l) // its queued messages changed
		return "joined", nil
	}
}

// steer gives m to ps's running turn and records it there; false: the agent
// did not take it. l.steerMu is held.
func (s *Sessions) steer(ctx context.Context, l *live, ps provider.Session, m message) bool {
	if ps.Steer(ctx, m.input()) != nil {
		return false
	}
	m.route = sessionv1.MessageRoute_MESSAGE_ROUTE_STEERED
	l.mu.Lock()
	l.turnMsg = l.turnMsg.join(m) // a restarted turn includes it
	l.mu.Unlock()
	s.emitUser(l, m)
	return true
}

// steerSupport is whether a message of the owner's can go into the running
// turn (l.mu held).
func (l *live) steerSupport() sessionv1.SteerSupport {
	if l.asker != "owner" || l.askerConv != "" {
		return sessionv1.SteerSupport_STEER_SUPPORT_OTHERS_TURN
	}
	can := defaultCapabilitiesFor(l.row.Agent, nil).Steer
	if ps, ok := l.sess.(provider.Steerer); ok {
		can = ps.CanSteer()
	}
	if can {
		return sessionv1.SteerSupport_STEER_SUPPORT_YES
	}
	return sessionv1.SteerSupport_STEER_SUPPORT_AGENT_CANNOT
}

// waiting are the messages that wait for the next turn, as clients see them
// (l.mu held): not those its agent, still starting, may take into this one,
// nor agents' messages, recorded as they came (MessageReceived).
func (l *live) waiting() []*sessionv1.QueuedMessage {
	var out []*sessionv1.QueuedMessage
	for _, m := range slices.Concat(l.followUps, l.asked) {
		if m.quiet || m.route == sessionv1.MessageRoute_MESSAGE_ROUTE_UNSPECIFIED {
			continue
		}
		text, _ := provider.Truncate(m.text, maxQueuedText)
		out = append(out, &sessionv1.QueuedMessage{Text: text, Attachments: m.files, From: m.by, FromName: m.byName, ClientMessageIds: m.clientIDs, Route: m.route})
	}
	return out
}

// maxQueuedText bounds the text of a Session's queued_messages, sent with
// each change of the session.
const maxQueuedText = 4000

// joinsRestart reports whether take gives m to the session's turn being
// restarted (l.mu held): one waiting to retry after a rate limit, or one
// queued to start again.
func (l *live) joinsRestart(m message) bool {
	if l.warming && l.warmDone != nil || l.rollback != nil || l.asker != m.by || l.askerConv != m.conv || m.mode == sessionv1.SendMode_SEND_MODE_QUEUE {
		return false
	}
	switch l.row.Status {
	case sessionv1.SessionStatus_SESSION_STATUS_QUEUED:
		return l.restarting && !m.fyi
	case sessionv1.SessionStatus_SESSION_STATUS_RUNNING:
		return l.retryTimer != nil && !l.finishing
	}
	return false
}

// askedBy reports whether who asked for the session's current turn.
func (l *live) askedBy(who string) bool {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.asker == who
}

// Deliver hands the session a message an agent wrote (docs/agent-messages.md
// §7.2): p is that agent, with its grant, which must cover the session's
// project and coding agent, and the session must be one it may read. text
// is what the coding agent is given; rec is what the session records.
func (s *Sessions) Deliver(ctx context.Context, p *Principal, id, conv, text string, rec *sessionv1.MessageReceived, atts []*sessionv1.Attachment, fyi bool) (*sessionv1.Session, string, error) {
	if p.Kind != PrincipalClient {
		return nil, "", cerr(connect.CodePermissionDenied, "only an agent delivers messages")
	}
	l, r, err := s.find(p, id, false)
	if err != nil {
		return nil, "", err
	}
	if !identity.Allows(p.Grant.ProjectIds, r.ProjectID) || !identity.Allows(p.Grant.Agents, r.Agent) {
		return nil, "", cerr(connect.CodePermissionDenied, "this agent's grant does not cover session %s", id)
	}
	if err := checkAttachments(text, atts); err != nil {
		return nil, "", err
	}
	if l == nil {
		return nil, "", reason.New(connect.CodeFailedPrecondition, "session_archived", fmt.Sprintf("session %s is archived (read-only); unarchive it to send messages", id))
	}
	if s.paused() {
		return nil, "", reason.New(connect.CodeUnavailable, "machine_paused", "this machine is paused by its owner")
	}
	m, err := newMessage(s.attachmentsDir(id), text, atts)
	if err != nil {
		return nil, "", fmt.Errorf("saving attachments: %w", err)
	}
	m.by, m.conv, m.byName, m.quiet, m.answer, m.fyi = p.ID(), conv, p.Name(), true, rec.Text, fyi
	delivered, err := s.take(ctx, l, m)
	if err != nil {
		if delivered == "" { // not taken: nothing of it stays, as with Send (工单 #239 S-L08)
			m.dropFiles()
		}
		return nil, "", err
	}
	rec.Delivered, rec.Attachments = delivered, m.files
	s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_MessageReceived{MessageReceived: rec}})
	s.audit.Log(AuditRecord{Kind: "session.message", Subject: p.ID(), Session: id, Decision: "allow", Detail: "message=" + rec.MessageId + " delivered=" + delivered + filesDetail(m.files)})
	l.mu.Lock()
	defer l.mu.Unlock()
	return s.toProto(l.row), delivered, nil
}

// turnBusy: a turn is under way, from being queued to its question.
func turnBusy(st sessionv1.SessionStatus) bool {
	switch st {
	case sessionv1.SessionStatus_SESSION_STATUS_QUEUED, sessionv1.SessionStatus_SESSION_STATUS_PREPARING,
		sessionv1.SessionStatus_SESSION_STATUS_RUNNING, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT:
		return true
	}
	return false
}

// emitUser records what the agent was given of m.
func (s *Sessions) emitUser(l *live, m message) {
	for _, e := range m.userEvents() {
		s.emit(l, e)
	}
}

// emitUserOrdered is emitUser with l.emitMu held.
func (s *Sessions) emitUserOrdered(l *live, m message) {
	for _, e := range m.userEvents() {
		s.emitHeld(l, e, "")
	}
}

// startAsked begins the turn the oldest message from another asker waits
// for, with the later ones from that asker, once the session is idle.
func (s *Sessions) startAsked(l *live) {
	l.mu.Lock()
	st := l.row.Status
	if len(l.asked) == 0 || (st != sessionv1.SessionStatus_SESSION_STATUS_IDLE && st != sessionv1.SessionStatus_SESSION_STATUS_CRASHED) || l.rollback != nil || l.continuing != "" {
		l.mu.Unlock()
		return
	}
	m := l.asked[0]
	var keep []message
	for _, o := range l.asked[1:] {
		if o.by == m.by && o.conv == m.conv {
			m = m.join(o)
		} else {
			keep = append(keep, o)
		}
	}
	l.asked = keep
	s.saveAsked(l)
	if err := s.nextTurn(context.Background(), l, m); err != nil {
		s.log.Warn("starting a waiting message's turn", "session", l.id, "err", err)
	}
}

// askedJSON is a message waiting for its turn, as the store keeps it.
type askedJSON struct {
	Text      string   `json:"text"`
	Files     [][]byte `json:"files,omitempty"` // AttachmentInfo
	By        string   `json:"by"`
	ByName    string   `json:"by_name,omitempty"`
	Conv      string   `json:"conv,omitempty"`
	Quiet     bool     `json:"quiet,omitempty"`
	Answer    string   `json:"answer,omitempty"`
	ClientIDs []string `json:"client_ids,omitempty"`
	// Events: what a joined message's turn records (message.events).
	Events [][]byte `json:"events,omitempty"`
	// Route: message.route (工单 #302).
	Route sessionv1.MessageRoute `json:"route,omitempty"`
}

func askedKey(id string) string { return "asked/" + id }

// saveAsked stores the messages waiting for a turn of their own, so that
// they outlast a restart; it is called with l.mu held.
func (s *Sessions) saveAsked(l *live) {
	l.row.Queued = l.waiting()
	if err := s.saveMessages(askedKey(l.id), l.asked); err != nil {
		s.log.Warn("storing the messages waiting for a turn", "session", l.id, "err", err)
	}
}

// loadAsked is what saveAsked stored.
func (s *Sessions) loadAsked(id string) []message { return s.loadMessages(askedKey(id)) }

func fyiKey(id string) string { return "fyi/" + id }

// startNotes is what a session's next agent start is given besides its
// prompt (a fork's provider conversation or the notice it is told, the
// files a rescue copies), as the store keeps it.
type startNotes struct {
	ForkRef       string `json:"fork_ref,omitempty"`
	CopyDirtyFrom string `json:"copy_dirty_from,omitempty"`
	Notice        string `json:"notice,omitempty"`
}

func startNotesKey(id string) string { return "startnotes/" + id }

// saveStartNotes stores the session's startNotes, so that they outlast a
// restart (工单 #239 S-02); it is called with l.mu held, after they
// changed.
func (s *Sessions) saveStartNotes(l *live) {
	n := startNotes{ForkRef: l.forkRef, CopyDirtyFrom: l.copyDirtyFrom, Notice: l.rollbackNotice}
	if n == (startNotes{}) && !l.notesSaved {
		return
	}
	b, _ := json.Marshal(n)
	if err := s.st.Set(startNotesKey(l.id), b); err != nil {
		s.log.Warn("storing what the agent's next start is told", "session", l.id, "err", err)
		return
	}
	l.notesSaved = n != (startNotes{})
}

// loadStartNotes is what saveStartNotes stored.
func (s *Sessions) loadStartNotes(id string) startNotes {
	var n startNotes
	if b, err := s.st.Get(startNotesKey(id)); err == nil && b != nil {
		json.Unmarshal(b, &n)
	}
	return n
}

// saveFYI stores the messages for information only that wait for the next
// turn, so that they outlast a restart (工单 #239 S-02); it is called with
// l.mu held.
func (s *Sessions) saveFYI(l *live) {
	if err := s.saveMessages(fyiKey(l.id), l.fyi); err != nil {
		s.log.Warn("storing the messages for information", "session", l.id, "err", err)
	}
}

// loadFYI is what saveFYI stored.
func (s *Sessions) loadFYI(id string) []message {
	ms := s.loadMessages(fyiKey(id))
	for i := range ms {
		ms[i].fyi = true
	}
	return ms
}

// saveMessages stores ms under key, as loadMessages reads them.
func (s *Sessions) saveMessages(key string, ms []message) error {
	out := []askedJSON{}
	for _, m := range ms {
		a := askedJSON{Text: m.text, By: m.by, ByName: m.byName, Conv: m.conv, Quiet: m.quiet, Answer: m.answer, ClientIDs: m.clientIDs, Route: m.route}
		for _, f := range m.files {
			b, _ := proto.Marshal(f)
			a.Files = append(a.Files, b)
		}
		for _, e := range m.events {
			b, _ := proto.Marshal(e)
			a.Events = append(a.Events, b)
		}
		out = append(out, a)
	}
	b, _ := json.Marshal(out)
	return s.st.Set(key, b)
}

func (s *Sessions) loadMessages(key string) []message {
	b, err := s.st.Get(key)
	if err != nil || b == nil {
		return nil
	}
	var in []askedJSON
	json.Unmarshal(b, &in)
	var out []message
	for _, a := range in {
		m := message{text: a.Text, by: a.By, byName: a.ByName, conv: a.Conv, quiet: a.Quiet, answer: a.Answer, clientIDs: a.ClientIDs, route: a.Route}
		for _, f := range a.Files {
			info := &sessionv1.AttachmentInfo{}
			if proto.Unmarshal(f, info) == nil {
				m.files = append(m.files, info)
			}
		}
		for _, b := range a.Events {
			e := &sessionv1.SessionEvent{}
			if proto.Unmarshal(b, e) == nil {
				m.events = append(m.events, e)
			}
		}
		out = append(out, m)
	}
	return out
}

func unsentKey(id string) string { return "unsent/" + id }

// saveUnsent stores what the session took that its agent was not given
// yet, the prompt of the turn to start (not a restarted turn's, which its
// agent had) and the messages that came while it could not take them, so
// that they outlast a restart (工单 #239 S-02); it is called with l.mu
// held, after they changed.
func (s *Sessions) saveUnsent(l *live) {
	l.row.Queued = l.waiting()
	var ms []message
	if !l.restarting && (l.pending.text != "" || len(l.pending.files) > 0) {
		ms = append(ms, l.pending)
	}
	if l.restarting {
		ms = append(ms, l.restartJoined...)
	}
	ms = append(ms, l.followUps...)
	if len(ms) == 0 && !l.unsentSaved {
		return
	}
	if err := s.saveMessages(unsentKey(l.id), ms); err != nil {
		s.log.Warn("storing the messages not yet given to the agent", "session", l.id, "err", err)
		return
	}
	l.unsentSaved = len(ms) > 0
}

// nextTurn starts a turn with m, in the running agent process or a new
// one. It is called with l.mu held and releases it.
func (s *Sessions) nextTurn(ctx context.Context, l *live, m message) error {
	if len(l.fyi) > 0 { // the messages for information that waited: this turn takes them
		var f message
		for _, x := range l.fyi {
			f = f.join(x)
		}
		j := f.join(m)
		j.by, j.conv, j.byName = m.by, m.conv, m.byName // m's turn
		m, l.fyi = j, nil
		s.saveFYI(l)
	}
	ps := l.sess
	alive := ps != nil
	if alive {
		select {
		case <-ps.Done():
			alive = false
		default:
		}
	}
	if alive && l.row.ProviderRef == "" && l.turn > 0 {
		// The provider conversation was dropped (refused resume, context
		// overflow): continue in a fresh process.
		alive = false
		l.sess, l.row.Pgid = nil, 0
		go ps.Close()
	}
	l.asker, l.askerConv = m.by, m.conv
	l.lastUserAt = time.Now()
	l.row.meta.AutoWarmupsThisTurn = 0
	l.row.meta.ColdMissTripped = false
	if !alive {
		// pending: what a failed start never delivered (interruptStart).
		l.pending, l.resume, l.queuedAt = l.pending.join(m), l.row.ProviderRef != "", time.Now()
		s.saveUnsent(l)
		// Queued with m, under the lock: an Archive or interrupt in between
		// would find the session idle, or its last turn ending, and m
		// taken but lost (工单 #239 S-L03).
		changed := s.setStatusLocked(l, sessionv1.SessionStatus_SESSION_STATUS_QUEUED)
		l.mu.Unlock()
		if s.queued != nil {
			s.queued()
		}
		if changed {
			s.queuedChanged(l, "")
		}
		s.dispatch()
		return nil
	}
	l.turn++
	l.turnStarted, l.lastEvent, l.awaitingFirst = time.Now(), time.Now(), true
	l.row.Progress.TurnStartedAt = timestamppb.Now()
	l.lastProgress, l.lastErr = time.Now(), nil
	l.turnMsg, l.turnTools, l.resumedStart, l.finishing, l.retries = m, 0, false, false, 0
	turn := l.turn
	// Running before the agent has the message: a fast agent may finish
	// the turn, and the session go idle, before Send returns.
	changed := s.setStatusLocked(l, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	l.mu.Unlock()
	if changed {
		s.statusChanged(l, sessionv1.SessionStatus_SESSION_STATUS_RUNNING, "")
	}
	s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_TurnStarted{TurnStarted: &sessionv1.TurnStarted{Turn: turn, Asker: m.by}}})
	s.emitUser(l, m)
	// Not cut short with the caller's request: the turn is the session's
	// now, and its agent may already run it (工单 #239 S-06).
	if err := ps.Send(context.WithoutCancel(ctx), m.input()); err != nil {
		s.interruptTurn(l, ps, &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_AGENT_CRASHED, Message: "could not send the message: " + err.Error()})
		return err
	}
	return nil
}

// Interrupt stops the turn in progress (or about to start). The session
// stays, idle, and the next message goes on in the same conversation.
func (s *Sessions) Interrupt(ctx context.Context, p *Principal, id string) (*sessionv1.Session, error) {
	l, r, err := s.findToControl(p, id)
	if err != nil {
		return nil, err
	}
	if l == nil {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s is archived", id)
	}
	s.interrupt(l, "interrupted by "+p.ID())
	if s.quotaResumeOff != nil {
		s.quotaResumeOff(id, false)
	}
	s.controlledFor(l, p, r, "interrupt")
	detail := ""
	if s.releaseIdle(l) {
		detail = "idle agent process let go"
	}
	if s.burnAck != nil {
		s.burnAck(id)
	}
	s.audit.Log(AuditRecord{Kind: "session.interrupt", Subject: p.ID(), Session: id, Decision: "allow", Detail: detail})
	l.mu.Lock()
	defer l.mu.Unlock()
	return s.toProto(l.row), nil
}

// releaseIdle stops what an idle session's agent does by itself (工单 #243's
// 立即停止): its process is let go, as the janitor lets an idle one go,
// with any background task of its; a warm-up in progress is interrupted,
// and no more are made before the next turn. The next message resumes the
// conversation. true: a process was let go.
func (s *Sessions) releaseIdle(l *live) bool {
	l.mu.Lock()
	st := l.row.Status
	if st != sessionv1.SessionStatus_SESSION_STATUS_IDLE && st != sessionv1.SessionStatus_SESSION_STATUS_CRASHED {
		l.mu.Unlock()
		return false
	}
	if !l.row.metaLoaded {
		l.row.meta = s.loadSessionMeta(l.id)
		l.row.metaLoaded = true
	}
	l.row.meta.AutoWarmupsThisTurn = maxAutoWarmupsPerTurn
	ps := l.sess
	if l.warming {
		l.mu.Unlock()
		if ps != nil {
			_ = ps.Interrupt(context.Background())
		}
		return false
	}
	if ps == nil {
		l.mu.Unlock()
		return false
	}
	l.sess, l.row.Pgid = nil, 0
	if l.bgProc == ps {
		l.bgStop = "released"
	}
	l.mu.Unlock()
	s.log.Info("idle agent process let go on request", "session", l.id, "pid", ps.Pgid())
	s.storeQuietly(l)
	go ps.Close()
	return true
}

func (s *Sessions) dropQueuedMessages(id string, msgs ...message) {
	for _, m := range msgs {
		m.dropFiles()
		if m.by != "" && s.st != nil {
			for _, cid := range m.clientIDs {
				if cid != "" {
					s.st.ForgetSentMessage(m.by, id, cid)
				}
			}
		}
	}
}

func (s *Sessions) interrupt(l *live, by string) {
	f := &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_INTERRUPTED, Message: by}
	l.mu.Lock()
	switch l.row.Status {
	case sessionv1.SessionStatus_SESSION_STATUS_RUNNING, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT:
		l.mu.Unlock()
		s.stopTurn(l, nil, f, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	case sessionv1.SessionStatus_SESSION_STATUS_QUEUED: // not started: it never runs
		var dropped []message
		restarted := l.restarting
		if !restarted {
			dropped = append(dropped, l.pending)
		}
		dropped = append(dropped, l.followUps...)
		l.pending, l.followUps, l.resume, l.restarting = message{}, nil, false, false
		s.saveUnsent(l)
		l.mu.Unlock()
		s.dropQueuedMessages(l.id, dropped...)
		s.stopped(l, f, restarted)
	case sessionv1.SessionStatus_SESSION_STATUS_PREPARING: // prepare stops it
		l.stop = f
		if l.prepCancel != nil {
			l.prepCancel(&provider.FailureError{Failure: *f})
		}
		l.mu.Unlock()
	default:
		l.mu.Unlock()
	}
}

// InterruptByClient stops the turns of a revoked agent; its sessions stay
// for the owner.
func (s *Sessions) InterruptByClient(clientID, reason string) {
	s.mu.Lock()
	var ls []*live
	for _, l := range s.live {
		l.mu.Lock()
		if l.row.CreatedBy == clientID {
			ls = append(ls, l)
		}
		l.mu.Unlock()
	}
	s.mu.Unlock()
	for _, l := range ls {
		s.interrupt(l, reason)
	}
}

// Archive makes an idle session read-only and frees its worktree; the
// session's branch keeps every turn's work, and its events and diff stay
// readable. A worktree holding work the last turn's snapshot does not
// have (Workspace.Unsaved) is kept instead, and archived with it: the
// session says so (Session.workspace_kept), and Unarchive goes on in it.
func (s *Sessions) Archive(ctx context.Context, p *Principal, id string) (*sessionv1.Session, error) {
	return s.archive(ctx, p, id, "archived by "+p.ID())
}

// archive is Archive, with why the session's record says it was.
func (s *Sessions) archive(ctx context.Context, p *Principal, id, why string) (*sessionv1.Session, error) {
	l, r, err := s.findToControl(p, id)
	if err != nil {
		return nil, err
	}
	if l == nil { // already archived
		return s.toProto(r), nil
	}
	l.mu.Lock()
	if l.warming {
		l.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "turn_in_progress", fmt.Sprintf("session %s is warming its prompt cache; wait a moment", id))
	}
	if l.rollback != nil {
		l.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "turn_in_progress", fmt.Sprintf("session %s is being rolled back; wait a moment", id))
	}
	if st := l.row.Status; st != sessionv1.SessionStatus_SESSION_STATUS_IDLE && st != sessionv1.SessionStatus_SESSION_STATUS_CRASHED {
		l.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "turn_in_progress", fmt.Sprintf("session %s has a turn in progress (%s); interrupt it first", id, phaseOf(st)))
	}
	if len(l.asked) > 0 {
		l.mu.Unlock()
		return nil, cerr(connect.CodeFailedPrecondition, "session %s is starting the turn another agent's message waits for; interrupt it first", id)
	}
	var dropped []message
	if !l.restarting {
		dropped = append(dropped, l.pending)
	}
	dropped = append(dropped, l.followUps...)
	l.pending, l.followUps, l.resume, l.restarting = message{}, nil, false, false
	s.saveUnsent(l)
	ps := l.sess
	l.sess, l.row.Pgid = nil, 0
	inPlace := l.row.Workspace == identityv1.Workspace_WORKSPACE_IN_PLACE
	changed := s.setStatusLocked(l, sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED)
	row := snapshotRow(l.row)
	l.mu.Unlock()
	s.dropQueuedMessages(id, dropped...)
	if ps != nil {
		ps.Close()
	}
	// The agent's temporary files go with its process; its next start makes
	// the directory again. Attachments stay: they belong to the record.
	os.RemoveAll(filepath.Join(s.dataDir, "sessions", id, "tmp"))
	if err := s.st.ReleasePorts(id); err != nil {
		s.log.Warn("archive: ports not released", "session", id, "err", err)
	}
	kept := ""
	if !inPlace && s.ws.Exists(id) {
		if s.worktreeShared(id) {
			kept = "shared with a branched session"
			s.log.Info("archive: worktree kept", "session", id, "why", kept)
		} else if kept = s.unsavedWork(ctx, row.ProjectID, id); kept != "" {
			s.log.Info("archive: worktree kept", "session", id, "why", kept)
		} else {
			s.freeWorktree(ctx, row.ProjectID, id)
		}
	}
	s.archiveInAgent(ctx, row, true)
	if changed {
		s.controlledFor(l, p, r, "archive")
		if kept != "" {
			why += "; worktree kept: " + kept
		}
		s.statusChanged(l, sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED, why)
	}
	// Retire it now, and wait until the archive is stored, so an unarchive
	// that follows at once sees an archived session and numbers its events
	// after this one (delivery would retire it only later).
	s.mu.Lock()
	if s.live[id] == l {
		delete(s.live, id)
	}
	s.mu.Unlock()
	if s.gone != nil {
		s.gone(id)
	}
	if s.burnAck != nil {
		s.burnAck(id)
	}
	if err := s.w.sync(writeOp{}); err != nil {
		return nil, err
	}
	s.audit.Log(AuditRecord{Kind: "session.archive", Subject: p.ID(), Session: id, Decision: "allow", Detail: kept})
	if s.quotaResumeOff != nil {
		s.quotaResumeOff(id, true)
	}
	// Its review, made now and kept (docs/session-insights.md), off the
	// archive's own path.
	go func() {
		if _, err := s.insights(row); err != nil {
			s.log.Warn("archive: insights not made", "session", id, "err", err)
		}
	}()
	return s.toProto(row), nil
}

func (s *Sessions) worktreeShared(id string) bool {
	wt := s.ws.Path(id)
	s.mu.Lock()
	defer s.mu.Unlock()
	for oid, ol := range s.live {
		if oid == id {
			continue
		}
		ol.mu.Lock()
		same := ol.row.Worktree == wt
		ol.mu.Unlock()
		if same {
			return true
		}
	}
	return false
}

// unsavedWork says why the session's worktree must be kept, "" when it
// holds nothing the last turn's snapshot lacks and may go.
func (s *Sessions) unsavedWork(ctx context.Context, projectID, id string) string {
	if s.ws.none {
		return "" // no git, no snapshots: nothing it could keep apart
	}
	repo := s.ws.Path(id) // its project gone: the worktree shares the refs
	if proj, _ := s.st.Project(projectID); proj != nil {
		repo = proj.Path
	}
	paths, err := s.ws.Unsaved(ctx, repo, id)
	switch {
	case err != nil:
		return "its changes could not be checked: " + err.Error()
	case len(paths) == 0:
		return ""
	case len(paths) == 1:
		return "1 path not in the last turn's snapshot (" + paths[0] + ")"
	default:
		return fmt.Sprintf("%d paths not in the last turn's snapshot (%s, …)", len(paths), paths[0])
	}
}

// freeWorktree removes the session's worktree; its branch stays.
func (s *Sessions) freeWorktree(ctx context.Context, projectID, id string) {
	if proj, _ := s.st.Project(projectID); proj != nil {
		if err := s.ws.Remove(ctx, proj.Path, id); err != nil {
			s.log.Warn("worktree not removed", "session", id, "err", err)
		}
	} else {
		os.RemoveAll(s.ws.Path(id))
	}
}

// Unarchive checks the session's branch out again in its worktree and
// makes the session idle; the next message resumes its conversation. A
// worktree that archiving kept is still there, its changes too: the
// session goes on in it.
func (s *Sessions) Unarchive(ctx context.Context, p *Principal, id string) (*sessionv1.Session, error) {
	l, r, err := s.find(p, id, p.Kind != PrincipalOwner)
	if err != nil {
		return nil, err
	}
	if l != nil { // not archived
		l.mu.Lock()
		defer l.mu.Unlock()
		return s.toProto(l.row), nil
	}
	if r.Workspace != identityv1.Workspace_WORKSPACE_IN_PLACE && !s.ws.Exists(id) {
		proj, err := s.st.Project(r.ProjectID)
		if err != nil || proj == nil {
			return nil, reason.New(connect.CodeFailedPrecondition, "project_gone", fmt.Sprintf("project %q no longer exists", r.ProjectID), "project", r.ProjectID)
		}
		if err := s.ws.Restore(ctx, proj.Path, id); err != nil {
			return nil, fmt.Errorf("restore the worktree: %w", err)
		}
		if err := s.ws.CopyIncluded(ctx, proj.Path, id); err != nil {
			s.log.Warn("copying .worktreeinclude files", "session", id, "err", err)
		}
		if err := s.ws.CopyAntigravityIgnore(ctx, proj.Path, id); err != nil {
			s.log.Warn("copying .antigravityignore", "session", id, "err", err)
		}
	}
	s.archiveInAgent(ctx, r, false)
	r.meta = s.loadSessionMeta(id)
	r.metaLoaded = true
	if rc := r.meta.Receipt; rc != nil && !rc.Kept { // brought back: not put away again for the same turn (dshtidy.go)
		c := *rc
		c.Kept = true
		r.meta.Receipt = &c
		s.saveSessionMeta(id, r.meta)
	}
	seq, _ := s.st.MaxSeq(id)
	r.Status = sessionv1.SessionStatus_SESSION_STATUS_IDLE
	r.Progress.Phase = phaseOf(r.Status)
	r.Pgid = 0 // an archived row may keep the group of an agent long gone (工单 #239 S-01)
	l = &live{id: id, row: r, seq: seq, persistedSeq: seq, turn: r.Progress.GetTurnCount(), subs: map[chan *sessionv1.SessionEvent]bool{},
		tools: map[string]string{}, idleSince: time.Now(), lastUserAt: time.Now()}
	s.mu.Lock()
	if s.live[id] != nil { // unarchived meanwhile
		s.mu.Unlock()
		return s.Get(p, id)
	}
	s.live[id] = l
	s.mu.Unlock()
	s.count(r.Status, 1)
	s.statusChanged(l, r.Status, "unarchived by "+p.ID())
	s.audit.Log(AuditRecord{Kind: "session.unarchive", Subject: p.ID(), Session: id, Decision: "allow"})
	l.mu.Lock()
	defer l.mu.Unlock()
	return s.toProto(l.row), nil
}

// Rollback puts an idle worktree session back to the end of turn (0: its
// base): the worktree and branch are reset to that turn's snapshot, the
// later turns are forgotten (their events stay, followed by a RolledBack
// event), and the next turn starts a fresh agent conversation that is
// told what happened, as the agent's own conversation still holds the
// discarded turns. messageSeq, when set, names the turn by the message
// that began it instead (its event's seq, which no rollback renumbers, 工单
// #248): the session keeps the turns before that one.
//
// Files no snapshot of the session holds are kept, unless the owner says
// otherwise after a preview (工单 #310); with the preview's token, nothing
// is done when the worktree is not as the preview read it any more.
func (s *Sessions) Rollback(ctx context.Context, p *Principal, req *sessionv1.RollbackSessionRequest) (*sessionv1.Session, error) {
	id := req.SessionId
	if req.DeleteNewFiles && p.Kind != PrincipalOwner {
		return nil, cerr(connect.CodePermissionDenied, "only the owner may have files deleted that no snapshot holds")
	}
	if req.DeleteNewFiles && req.PreviewToken == "" {
		return nil, cerr(connect.CodeInvalidArgument, "deleting files that no snapshot holds needs the preview that listed them")
	}
	t, err := s.holdForRollback(ctx, p, id, req.Turn, req.MessageSeq)
	if err != nil {
		return nil, err
	}
	defer t.release()
	l, proj, turn, last, base := t.l, t.proj, t.turn, t.last, t.base
	// What the session shows of its last turn becomes the kept turn's.
	kept := s.turnEnd(id, turn)
	plan, err := s.rollbackPlan(ctx, t)
	if err != nil {
		return nil, err
	}
	if req.PreviewToken != "" && req.PreviewToken != plan.token {
		return nil, reason.New(connect.CodeFailedPrecondition, "rollback_preview_stale",
			fmt.Sprintf("the files of session %s changed since the preview: nothing was rolled back; look at a new preview first", id))
	}
	if files := plan.inTheWay(); len(files) > 0 && !req.DeleteNewFiles {
		more := ""
		if len(files) > 1 {
			more = fmt.Sprintf(" and %d more", len(files)-1)
		}
		return nil, reason.New(connect.CodeFailedPrecondition, "rollback_files_in_the_way",
			fmt.Sprintf("%q%s would be overwritten, and no snapshot of session %s holds it as it is: nothing was rolled back; move it out of the worktree first", files[0], more, id),
			"path", strings.ToValidUTF8(files[0], "\uFFFD"))
	}
	commit, was := plan.commit, plan.was
	if err := s.ws.Reset(ctx, proj.Path, id, plan, req.DeleteNewFiles); err != nil {
		return nil, t.readErr(ctx, commit, fmt.Errorf("roll back the worktree: %w", err))
	}
	if err := s.ws.DropCheckpointsAfter(ctx, proj.Path, id, turn); err != nil {
		s.log.Warn("drop checkpoints after rollback failed", "session", id, "turn", turn, "err", err)
	}
	st, stErr := diffStat(ctx, proj.Path, base, commit)
	l.mu.Lock()
	l.rollback = nil
	if stErr == nil {
		l.row.Progress.DiffStat = st
	}
	ps := l.sess
	l.sess, l.row.Pgid = nil, 0
	l.turn, l.lastCommit, l.repo = turn, commit, proj.Path
	l.row.Progress.TurnCount = turn
	if l.row.Seen != nil && l.row.Seen.Turns > turn { // turn+1 on are new again, unseen once they finish
		l.row.Seen = &sessionv1.SessionSeen{Turns: turn}
	}
	l.row.Result = kept.GetResult()
	l.row.Progress.LastFailure = kept.GetFailure()
	l.row.Progress.LastMessageExcerpt, _ = provider.Truncate(kept.GetResult(), 280)
	l.row.ProviderRef = ""
	if !l.row.metaLoaded {
		l.row.meta = s.loadSessionMeta(id)
		l.row.metaLoaded = true
	}
	l.row.meta.TurnEpoch++
	s.saveSessionMeta(id, l.row.meta)
	l.rollbackNotice = rollbackNotice(turn, last, !req.DeleteNewFiles && len(plan.fresh) > 0)
	s.saveStartNotes(l)
	changed := s.setStatusLocked(l, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	l.mu.Unlock()
	if ps != nil {
		ps.Close()
	}
	s.w.put(writeOp{dropTurns: &turnRec{sessionID: id, turn: turn}})
	s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_RolledBack{RolledBack: &sessionv1.RolledBack{
		Turn: turn, LastTurn: last, Commit: commit, DiscardedCommit: was, By: p.ID()}}})
	if changed {
		s.statusChanged(l, sessionv1.SessionStatus_SESSION_STATUS_IDLE, "rolled back by "+p.ID())
	}
	if err := s.w.sync(writeOp{}); err != nil {
		return nil, err
	}
	s.audit.Log(AuditRecord{Kind: "session.rollback", Subject: p.ID(), Session: id, Decision: "allow"})
	l.mu.Lock()
	defer l.mu.Unlock()
	return s.toProto(l.row), nil
}

// rollbackTarget is a session held (live.rollback) for a rollback to the end
// of turn.
type rollbackTarget struct {
	l          *live
	proj       *Project
	id, base   string
	turn, last uint32
	held       chan struct{}
}

func (t *rollbackTarget) release() {
	t.l.mu.Lock()
	if t.l.rollback == t.held {
		t.l.rollback = nil
	}
	t.l.mu.Unlock()
	close(t.held)
}

// readErr is err of reading or restoring the target's snapshot, commit.
func (t *rollbackTarget) readErr(ctx context.Context, commit string, err error) error {
	what := snapshotOf(t.turn)
	if t.turn == 0 {
		what = "the session's starting point"
	}
	return snapshotReadErr(ctx, t.proj.Path, what, err, commit)
}

// holdForRollback is a rollback's gate: the session p may roll back, idle
// and with snapshots, and the turn it goes back to. It holds the session so,
// its worktree there (made again if it is gone), until released.
func (s *Sessions) holdForRollback(ctx context.Context, p *Principal, id string, turn uint32, messageSeq uint64) (*rollbackTarget, error) {
	if messageSeq != 0 && turn != 0 {
		return nil, cerr(connect.CodeInvalidArgument, "give a turn or a message to roll back to, not both")
	}
	l, r, err := s.find(p, id, p.Kind != PrincipalOwner)
	if err != nil {
		return nil, err
	}
	if l == nil {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s is archived (read-only); unarchive it first", id)
	}
	if r.Workspace == identityv1.Workspace_WORKSPACE_IN_PLACE || s.ws.none {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s works in place, in the project's own directory: Aide takes no per-turn snapshots there (the directory and its git are the owner's), so it cannot be rolled back", id)
	}
	if ok, refused := s.canRollbackConversation(r); !ok {
		return nil, reason.New(connect.CodeFailedPrecondition, "conversation_rollback_unsupported", refused)
	}
	proj, err := s.st.Project(r.ProjectID)
	if err != nil || proj == nil {
		return nil, reason.New(connect.CodeFailedPrecondition, "project_gone", fmt.Sprintf("project %q no longer exists", r.ProjectID), "project", r.ProjectID)
	}
	if err := s.w.sync(writeOp{}); err != nil { // turnBegunBy reads the events
		return nil, err
	}
	l.mu.Lock()
	if l.rollback != nil {
		l.mu.Unlock()
		return nil, cerr(connect.CodeFailedPrecondition, "session %s is being rolled back already", id)
	}
	if l.warming { // its agent process runs a warmup in the worktree (工单 #239 S-L12)
		l.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "turn_in_progress", fmt.Sprintf("session %s is warming its prompt cache; wait a moment", id))
	}
	if st := l.row.Status; st != sessionv1.SessionStatus_SESSION_STATUS_IDLE && st != sessionv1.SessionStatus_SESSION_STATUS_CRASHED {
		l.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "turn_in_progress", fmt.Sprintf("session %s has a turn in progress (%s); interrupt it first", id, phaseOf(st)))
	}
	if len(l.asked) > 0 {
		l.mu.Unlock()
		return nil, cerr(connect.CodeFailedPrecondition, "session %s is starting the turn another agent's message waits for; interrupt it first", id)
	}
	last := l.turn
	if messageSeq != 0 {
		// Read while the session is idle and no other rollback runs: its turns stay as they are.
		begun, err := s.turnBegunBy(id, messageSeq)
		if err != nil {
			l.mu.Unlock()
			return nil, err
		}
		turn = begun - 1
	}
	if turn >= last {
		l.mu.Unlock()
		if last == 0 {
			return nil, cerr(connect.CodeFailedPrecondition, "session %s has no turns to roll back", id)
		}
		return nil, cerr(connect.CodeInvalidArgument, "session %s has %d turns: roll back to a turn from 0 to %d", id, last, last-1)
	}
	// No turn starts while the worktree is reset (take waits for it), and
	// the session's lock is not held over git (工单 #239 S-07).
	l.rollback = make(chan struct{})
	t := &rollbackTarget{l: l, proj: proj, id: id, base: l.row.BaseCommit, turn: turn, last: last, held: l.rollback}
	l.mu.Unlock()
	if !s.ws.Exists(id) {
		if err := s.ws.Restore(ctx, proj.Path, id); err != nil {
			t.release()
			return nil, fmt.Errorf("restore the worktree: %w", err)
		}
	}
	return t, nil
}

// rollbackPlan is what rolling the session back does to its files, as they
// are now.
func (s *Sessions) rollbackPlan(ctx context.Context, t *rollbackTarget) (*rollbackPlan, error) {
	commit, err := s.turnSnapshot(t.id, t.base, t.turn)
	if err != nil {
		return nil, err
	}
	snapshots, err := s.st.TurnCommits(t.id)
	if err != nil {
		return nil, err
	}
	plan, err := s.ws.planRollback(ctx, t.proj.Path, t.id, commit, append([]string{t.base}, snapshots...))
	if err != nil && reason.Of(err) == "" {
		return nil, t.readErr(ctx, commit, fmt.Errorf("read the worktree: %w", err))
	}
	return plan, err
}

// PreviewRollback says what Rollback to the same target would do to the
// session's files now (工单 #310). It does not hold the session while it
// reads them: what changes meanwhile, a turn's files too, makes its token
// stale.
func (s *Sessions) PreviewRollback(ctx context.Context, p *Principal, req *sessionv1.PreviewRollbackRequest) (*sessionv1.RollbackPreview, error) {
	t, err := s.holdForRollback(ctx, p, req.SessionId, req.Turn, req.MessageSeq)
	if err != nil {
		return nil, err
	}
	t.release()
	plan, err := s.rollbackPlan(ctx, t)
	if err != nil {
		return nil, err
	}
	return plan.proto(t.turn), nil
}

// turnBegunBy is the turn the message at seq began, while that turn still
// stands: a message that began none (one that joined a turn already running,
// or no message at all), or whose turn a rollback discarded, is no target.
func (s *Sessions) turnBegunBy(id string, seq uint64) (uint32, error) {
	missing := func(why string) error {
		return reason.New(connect.CodeFailedPrecondition, "target_missing", fmt.Sprintf("event %d of session %s %s", seq, id, why))
	}
	evs, _, _, err := s.st.EventPage(id, 0, seq+1, 500)
	if err != nil {
		return 0, err
	}
	if len(evs) == 0 || evs[len(evs)-1].Seq != seq || evs[len(evs)-1].GetUserMessage() == nil {
		return 0, missing("is not a message to it")
	}
	var turn uint32
	for i := len(evs) - 2; i >= 0 && turn == 0; i-- {
		if evs[i].GetUserMessage() != nil {
			break
		}
		if ts := evs[i].GetTurnStarted(); ts != nil {
			turn = ts.Turn
		}
	}
	if turn == 0 {
		return 0, missing("did not begin a turn")
	}
	for after := seq; ; {
		evs, err := s.st.Events(id, after, 500)
		if err != nil {
			return 0, err
		}
		if len(evs) == 0 {
			return turn, nil
		}
		for _, e := range evs {
			if rb := e.GetRolledBack(); rb != nil && rb.Turn < turn {
				return 0, missing(fmt.Sprintf("began turn %d, which a rollback discarded", turn))
			}
		}
		after = evs[len(evs)-1].Seq
	}
}

// turnSnapshot is the commit the session's files were at when turn ended:
// that turn's snapshot, else the latest earlier turn's (a turn without one
// left its files as the one before), else base (turn 0: the session's base).
func (s *Sessions) turnSnapshot(id, base string, turn uint32) (string, error) {
	for t := turn; t > 0; t-- {
		c, err := s.st.TurnCommit(id, t)
		if err != nil {
			return "", err
		}
		if c != "" {
			return c, nil
		}
	}
	return base, nil
}

// turnEnd is the TurnCompleted of turn: the latest one, as a rollback
// discards the turns after it and the next turn takes the number again.
func (s *Sessions) turnEnd(id string, turn uint32) *sessionv1.TurnCompleted {
	var before uint64
	for turn > 0 {
		evs, more, _, err := s.st.EventPage(id, 0, before, 500)
		if err != nil || len(evs) == 0 {
			return nil
		}
		for i := len(evs) - 1; i >= 0; i-- {
			if tc := evs[i].GetTurnCompleted(); tc != nil && tc.Turn == turn {
				return tc
			}
		}
		if !more {
			return nil
		}
		before = evs[0].Seq
	}
	return nil
}

// rollbackNotice tells the fresh agent conversation after a rollback where
// the session stands; kept: files no snapshot holds were left (工单 #310).
func rollbackNotice(turn, last uint32, kept bool) string {
	discarded := fmt.Sprintf("turns %d to %d were", turn+1, last)
	if turn+1 == last {
		discarded = fmt.Sprintf("turn %d was", last)
	}
	left := ""
	if kept {
		left = ", but for untracked files made since, which were kept (`git status` lists them)"
	}
	return fmt.Sprintf("[Aide] This session was rolled back to the end of turn %d: %s discarded, their conversation and their changes. "+
		"The earlier conversation could not be carried over. The worktree is as turn %d left it, committed once per turn%s; check `git log` and `git diff` to see what was done, "+
		"then continue with the request below.\n\n", turn, discarded, turn, left)
}

// archiveInAgent archives (or unarchives) the session's conversation in the
// agent's own apps, where it has one (Codex), so their lists keep to the
// sessions in use. A failure only leaves those lists as they were. A DSH
// session is archived in DSH Desktop's sidebar by the Aide plugin there,
// when it next answers (archiveDSHSessions): it is noted for it.
func (s *Sessions) archiveInAgent(ctx context.Context, r *sessionRow, archived bool) {
	if r.Agent == dshAgent {
		if r.ProviderRef != "" {
			if err := s.st.Set(dshArchiveKey(r.ProviderRef), dshArchiveValue(archived)); err != nil {
				s.log.Warn("archiving in DSH Desktop's sidebar", "session", r.ID, "archived", archived, "err", err)
			}
		}
		return
	}
	a, ok := s.provider(r.Agent).(provider.Archiver)
	if !ok || r.ProviderRef == "" {
		return
	}
	// In the account the session started with (工单 #191), as it resumes.
	var env []string
	if s.accountEnv != nil {
		var err error
		var release func()
		if env, release, err = s.accountEnv(r.Agent, r.Account); err != nil {
			s.log.Warn("archiving in the agent's apps", "session", r.ID, "archived", archived, "err", err)
			return
		}
		defer release() // its folder in use until the agent answered
	}
	ctx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()
	if err := a.Archive(ctx, r.ProviderRef, archived, env); err != nil {
		s.log.Warn("archiving in the agent's apps", "session", r.ID, "archived", archived, "err", err)
	}
}

// deleteWait bounds how long Delete waits for an interrupted turn to stop.
const deleteWait = 15 * time.Second

// Delete deletes a session for good (the owner only). A turn in progress is
// interrupted; the session is then archived, which frees its worktree (its
// branch keeps every turn's work), and its record, events, turns and
// attachments go. Its tokens stay in Usage.
func (s *Sessions) Delete(ctx context.Context, p *Principal, id string) error {
	if p.Kind != PrincipalOwner {
		return cerr(connect.CodePermissionDenied, "only the owner may delete a session")
	}
	if _, _, err := s.find(p, id, false); err != nil {
		return err
	}
	// Archiving needs the session settled: interrupt it until it is (a
	// stopped turn may hand over to a queued follow-up).
	deadline := time.Now().Add(deleteWait)
	for {
		_, err := s.Archive(ctx, p, id)
		if err == nil {
			break
		}
		if connect.CodeOf(err) != connect.CodeFailedPrecondition || time.Now().After(deadline) {
			return err
		}
		s.mu.Lock()
		l := s.live[id]
		s.mu.Unlock()
		if l != nil {
			s.interrupt(l, "deleted by "+p.ID())
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(50 * time.Millisecond):
		}
	}
	r, err := s.st.Session(id)
	if err != nil || r == nil {
		return err
	}
	// Deleting is for good: a worktree that archiving kept goes too, unless
	// a forked session shares that directory.
	if r.Workspace != identityv1.Workspace_WORKSPACE_IN_PLACE && s.ws.Exists(id) && !s.worktreeShared(id) {
		s.freeWorktree(ctx, r.ProjectID, id)
	}
	if r.Workspace != identityv1.Workspace_WORKSPACE_IN_PLACE && !s.ws.none {
		if proj, _ := s.st.Project(r.ProjectID); proj != nil {
			_, _, _ = s.ws.ClearCheckpoints(ctx, proj.Path, id, 0)
		}
	}
	if err := s.st.DeleteSession(r); err != nil {
		return err
	}
	os.RemoveAll(filepath.Dir(s.attachmentsDir(id)))
	if s.gone != nil {
		s.gone(id)
	}
	s.audit.Log(AuditRecord{Kind: "session.delete", Subject: p.ID(), Session: id, Decision: "allow"})
	s.changed(id)
	return nil
}

// Rename changes a session's title (the owner only). It is not activity:
// the session keeps its place in lists.
func (s *Sessions) Rename(ctx context.Context, p *Principal, id, title string) (*sessionv1.Session, error) {
	if p.Kind != PrincipalOwner {
		return nil, cerr(connect.CodePermissionDenied, "only the owner may rename a session")
	}
	title = provider.CleanTitle(title)
	if title == "" {
		return nil, cerr(connect.CodeInvalidArgument, "a session's title can't be empty")
	}
	l, r, err := s.find(p, id, false)
	if err != nil {
		return nil, err
	}
	var row *sessionRow
	var ps provider.Session
	if l != nil {
		var live bool
		row, live, err = s.changeRow(l, true, func(r *sessionRow) bool {
			r.Title, ps = title, l.sess
			return true
		})
		if err != nil {
			return nil, err
		}
		if !live { // archived meanwhile: its stored row is renamed
			if r, err = s.storedRow(id); err != nil {
				return nil, err
			}
			l = nil
		}
	}
	if l == nil {
		r.Title = title
		row = r
		row.seenOnly = true
		if err := s.w.sync(writeOp{row: row}); err != nil {
			return nil, err
		}
	}
	s.editMeta(id, func(m *sessionMeta) bool {
		changed := m.TitleBy != titleSet
		m.TitleBy = titleSet
		return changed
	})
	// A running agent takes the new name now; one started later, at its
	// start.
	if t, ok := ps.(provider.Titler); ok {
		if err := t.SetTitle(ctx, title); err != nil {
			s.log.Warn("renaming in the agent's apps", "session", id, "err", err)
		}
	}
	s.audit.Log(AuditRecord{Kind: "session.rename", Subject: p.ID(), Session: id, Decision: "allow"})
	return s.toProto(row), nil
}

// SetMode changes a session's mode while it lives (工单 #170): one running
// takes it now (provider.ModeSetter: where Aide's own gate enforces it, its
// next tool call is decided by it; a call already decided is not), one not
// running starts with it. An agent whose mode is set as its process starts
// (DSH's presets) refuses it. The owner may change it, or the client that
// started the session; it is audited, from what to what.
func (s *Sessions) SetMode(ctx context.Context, p *Principal, id, mode string) (*sessionv1.Session, error) {
	l, r, err := s.find(p, id, p.Kind != PrincipalOwner)
	if err != nil {
		return nil, err
	}
	if l == nil {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s is archived (read-only); unarchive it first", id)
	}
	if mode == "" {
		return nil, cerr(connect.CodeInvalidArgument, "name the mode to change to")
	}
	if fp, ok := s.provider(r.Agent).(provider.FixedModes); ok && fp.ModesFixed() {
		return nil, reason.New(connect.CodeFailedPrecondition, "mode_fixed", fmt.Sprintf("%s chooses a session's mode as its session starts, and keeps it: start a new session in the mode you want", r.Agent))
	}
	if err := checkMode(r.Agent, s.info(r.Agent), mode); err != nil {
		return nil, err
	}
	if proj, err := s.st.Project(r.ProjectID); err == nil {
		if err := checkCeiling(r.Agent, proj, mode); err != nil {
			return nil, err
		}
	}
	l.mu.Lock()
	ps, from := l.sess, l.row.Mode
	l.mu.Unlock()
	if ps != nil {
		m, ok := ps.(provider.ModeSetter)
		if !ok {
			return nil, reason.New(connect.CodeFailedPrecondition, "mode_fixed", fmt.Sprintf("%s can't change its mode while it runs", r.Agent))
		}
		if err := m.SetMode(ctx, mode); err != nil {
			if errors.Is(err, provider.ErrModeFixed) {
				return nil, reason.New(connect.CodeFailedPrecondition, "mode_fixed", err.Error())
			}
			return nil, cerr(connect.CodeFailedPrecondition, "%s did not take mode %q: %v", r.Agent, mode, err)
		}
	}
	row, live, err := s.changeRow(l, false, func(r *sessionRow) bool {
		r.Mode = mode
		return true
	})
	if err != nil {
		return nil, err
	}
	if !live {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s is archived (read-only); unarchive it first", id)
	}
	s.audit.Log(AuditRecord{Kind: "session.mode", Subject: p.ID(), Session: id, Decision: "allow", Detail: fmt.Sprintf("from=%s to=%s live=%v", cmp.Or(from, "default"), mode, ps != nil)})
	return s.toProto(row), nil
}

// SetModel changes a session's model and reasoning effort while it lives,
// in the same conversation (工单 #296): an ACP agent's running session
// takes them now (provider.ModelSetter), its next turn running with them;
// one not running starts or resumes with them. Claude Code and Codex take
// them as their process starts: they refuse it (model_fixed), and the next
// message with others starts a follow-on session, as before. The owner may
// change them, or the client that started the session; it is audited, from
// what to what.
func (s *Sessions) SetModel(ctx context.Context, p *Principal, id, model, effort string) (*sessionv1.Session, error) {
	l, r, err := s.find(p, id, p.Kind != PrincipalOwner)
	if err != nil {
		return nil, err
	}
	if l == nil {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s is archived (read-only); unarchive it first", id)
	}
	if model == "" && effort == "" {
		return nil, cerr(connect.CodeInvalidArgument, "name the model or the reasoning effort to change to")
	}
	fixed := reason.New(connect.CodeFailedPrecondition, "model_fixed", fmt.Sprintf("%s takes its model and reasoning effort as its session starts: send the next message with the new ones to go on in a follow-on session", r.Agent))
	if _, ok := s.provider(r.Agent).(*acp.Provider); !ok {
		return nil, fixed
	}
	if c := s.info(r.Agent).Capabilities; c != nil && !c.SwitchModelInSession {
		return nil, fixed
	}
	l.mu.Lock()
	ps := l.sess
	fromModel, fromEffort := cmp.Or(l.row.AgentModel, l.row.Model), cmp.Or(l.row.Effort, l.row.AgentEffort)
	l.mu.Unlock()
	newModel := model != "" && model != fromModel
	newEffort := effort != "" && (effort != fromEffort || newModel)
	if !newModel && !newEffort {
		return s.toProto(r), nil
	}
	if ps != nil {
		m, ok := ps.(provider.ModelSetter)
		if !ok {
			return nil, fixed
		}
		if newModel {
			efforts, err := m.SetModel(ctx, model)
			if err != nil {
				return nil, cerr(connect.CodeFailedPrecondition, "%s did not take model %q: %v", r.Agent, model, err)
			}
			if s.offeredEfforts != nil {
				s.offeredEfforts(r.Agent, model, efforts) // the owner's apps offer them next
			}
		}
		if newEffort {
			if err := m.SetEffort(ctx, effort); err != nil {
				return nil, cerr(connect.CodeFailedPrecondition, "%s did not take reasoning effort %q: %v", r.Agent, effort, err)
			}
		}
	}
	row, live, err := s.changeRow(l, false, func(r *sessionRow) bool {
		if newModel {
			// The agent's own effort for another model is not known
			// until it says it.
			r.Model, r.AgentModel, r.Effort, r.AgentEffort = model, model, "", ""
		}
		if newEffort {
			r.Effort = effort
		}
		return true
	})
	if err != nil {
		return nil, err
	}
	if !live {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s is archived (read-only); unarchive it first", id)
	}
	s.audit.Log(AuditRecord{Kind: "session.model", Subject: p.ID(), Session: id, Decision: "allow",
		Detail: fmt.Sprintf("from=%s/%s to=%s/%s live=%v", cmp.Or(fromModel, "default"), cmp.Or(fromEffort, "default"), cmp.Or(row.Model, "default"), cmp.Or(row.Effort, "default"), ps != nil)})
	return s.toProto(row), nil
}

// MarkSeen records what the owner has seen of a session (Session.seen):
// its finished turns once a device opened it, and its pending question
// once a desktop told of it, and whether the owner was there meanwhile.
// Nothing is written when nothing new is seen, nor of an archived session;
// what the owner saw is not activity, so updated_at stays.
func (s *Sessions) MarkSeen(ctx context.Context, p *Principal, req *sessionv1.MarkSessionSeenRequest) (*sessionv1.Session, error) {
	if p.Kind != PrincipalOwner {
		return nil, cerr(connect.CodePermissionDenied, "only the owner marks what the owner has seen")
	}
	l, r, err := s.find(p, req.SessionId, false)
	if err != nil {
		return nil, err
	}
	if req.GetOpened() && s.burnAck != nil {
		s.burnAck(req.SessionId)
	}
	if l != nil {
		row, live, err := s.changeRow(l, true, func(r *sessionRow) bool {
			seen, changed := seenNow(r, req)
			changed = changed && r.Status != sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED
			if changed {
				r.Seen = seen
			}
			return changed
		})
		if err != nil {
			return nil, err
		}
		if live {
			return s.toProto(row), nil
		}
		// Archived meanwhile: nothing is written of it.
		if r, err = s.storedRow(req.SessionId); err != nil {
			return nil, err
		}
	}
	if seen, changed := seenNow(r, req); changed && r.Status != sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED {
		r.Seen = seen
		row := cloneRow(r)
		row.seenOnly = true
		if err := s.w.sync(writeOp{row: row}); err != nil {
			return nil, err
		}
		return s.toProto(row), nil
	}
	return s.toProto(r), nil
}

// SetPinned pins a session to the top of the owner's lists, or unpins it
// (工单 #295): kept with its metadata, apart from what the owner has seen;
// not activity, so updated_at stays. Only the owner pins; an archived
// session is refused.
func (s *Sessions) SetPinned(_ context.Context, p *Principal, id string, pinned bool) (*sessionv1.Session, error) {
	if p.Kind != PrincipalOwner {
		return nil, cerr(connect.CodePermissionDenied, "only the owner pins sessions")
	}
	l, _, err := s.find(p, id, false)
	if err != nil {
		return nil, err
	}
	if l == nil {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s is archived (read-only); unarchive it first", id)
	}
	s.editMeta(id, func(m *sessionMeta) bool {
		changed := m.Pinned != pinned
		m.Pinned = pinned
		return changed
	})
	l.mu.Lock()
	row := cloneRow(l.row)
	l.mu.Unlock()
	return s.toProto(row), nil
}

// questionSeen is the question a session waits on ("" when none) and what
// the owner has seen of it.
func (s *Sessions) questionSeen(id string) (string, *sessionv1.SessionSeen) {
	s.mu.Lock()
	l := s.live[id]
	s.mu.Unlock()
	r := (*sessionRow)(nil)
	if l != nil {
		l.mu.Lock()
		defer l.mu.Unlock()
		r = l.row
	} else if r, _ = s.st.Session(id); r == nil {
		return "", nil
	}
	if r.Status != sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT {
		return "", r.Seen
	}
	return r.Progress.GetPendingQuestion().GetQuestionId(), r.Seen
}

// seenNow is what r's owner has seen once req is taken in, and whether
// that is more than before.
func seenNow(r *sessionRow, req *sessionv1.MarkSessionSeenRequest) (*sessionv1.SessionSeen, bool) {
	seen := &sessionv1.SessionSeen{}
	if r.Seen != nil {
		seen = proto.Clone(r.Seen).(*sessionv1.SessionSeen)
	}
	q := ""
	if r.Status == sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT {
		q = r.Progress.GetPendingQuestion().GetQuestionId()
	}
	if req.Opened {
		seen.Turns = max(seen.Turns, r.Progress.GetTurnCount())
		if q != "" {
			seen.QuestionId, seen.QuestionPresent = q, true
		}
	} else if req.Read && r.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && r.Progress.GetLastFailure() == nil {
		// Read from a list (工单 #242): what finished well, and that alone.
		seen.Turns = max(seen.Turns, r.Progress.GetTurnCount())
	}
	if q != "" && req.QuestionId == q {
		if seen.QuestionId != q {
			seen.QuestionId, seen.QuestionPresent = q, false
		}
		seen.QuestionPresent = seen.QuestionPresent || req.Present
	}
	return seen, !proto.Equal(seen, cmpOrEmpty(r.Seen))
}

func cmpOrEmpty(s *sessionv1.SessionSeen) *sessionv1.SessionSeen {
	if s == nil {
		return &sessionv1.SessionSeen{}
	}
	return s
}

// following reports whether who (a Principal.ID) follows the session's
// events at this moment: it has the news already.
func (s *Sessions) following(id, who string) bool {
	s.mu.Lock()
	l := s.live[id]
	s.mu.Unlock()
	if l == nil {
		return false
	}
	l.mu.Lock()
	defer l.mu.Unlock()
	for ch, f := range l.followers {
		if _, ok := l.subs[ch]; ok && f == who {
			return true
		}
	}
	return false
}

// Stream replays stored events after req.AfterSeq and then, if requested,
// follows live events until the session ends or ctx is done.
func (s *Sessions) Stream(ctx context.Context, p *Principal, req *sessionv1.StreamEventsRequest, send func(*sessionv1.SessionEvent) error) error {
	if req.View == sessionv1.EventView_EVENT_VIEW_BASIC {
		full := send
		send = func(e *sessionv1.SessionEvent) error { return full(BasicEvent(e)) }
	}
	l, _, err := s.find(p, req.SessionId, false)
	if err != nil {
		return err
	}
	var ch chan *sessionv1.SessionEvent
	var upTo uint64
	var draft string
	if req.Follow && l != nil {
		l.mu.Lock()
		if !l.ended { // else retired since it was found: what is stored is all (工单 #239 S-L07)
			ch = make(chan *sessionv1.SessionEvent, 256)
			l.subs[ch] = req.Partial
			if l.followers == nil {
				l.followers = map[chan *sessionv1.SessionEvent]string{}
			}
			l.followers[ch] = p.ID()
			upTo = l.persistedSeq
			if req.Partial {
				draft = l.draftShown
			}
		}
		l.mu.Unlock()
	}
	if ch != nil {
		defer func() {
			l.mu.Lock()
			delete(l.subs, ch)
			delete(l.followers, ch)
			l.mu.Unlock()
		}()
	}
	// Without what is live after them, the events already emitted are waited
	// for, as ListEvents does.
	if ch == nil {
		if err := s.w.sync(writeOp{}); err != nil {
			return err
		}
	}
	last := req.AfterSeq
	for {
		evs, err := s.st.Events(req.SessionId, last, 500)
		if err != nil {
			return err
		}
		for _, e := range evs {
			if ch != nil && e.Seq > upTo {
				break
			}
			if err := send(e); err != nil {
				return err
			}
			last = e.Seq
		}
		if len(evs) < 500 || (ch != nil && last >= upTo) {
			break
		}
	}
	if ch == nil {
		return nil
	}
	// A stream that starts mid-reply gets the draft so far, then its pieces.
	if draft != "" {
		if err := send(&sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_AgentDraft{AgentDraft: &sessionv1.AgentDraft{Text: draft, Whole: true}}}); err != nil {
			return err
		}
	}
	for {
		select {
		case <-ctx.Done():
			return nil
		case e, ok := <-ch:
			if !ok {
				return cerr(connect.CodeResourceExhausted, "event stream fell behind; resume with after_seq=%d", last)
			}
			if e.GetAgentDraft() != nil {
				if err := send(e); err != nil {
					return err
				}
				continue
			}
			if e.Seq <= last {
				continue
			}
			if err := send(e); err != nil {
				return err
			}
			last = e.Seq
			if st := e.GetStatus(); st != nil && isTerminal(st.Status) {
				return nil
			}
		}
	}
}

// ListEvents returns one page of a session's stored events, oldest first.
func (s *Sessions) ListEvents(p *Principal, req *sessionv1.ListEventsRequest) (*sessionv1.ListEventsResponse, error) {
	if _, _, err := s.find(p, req.SessionId, false); err != nil {
		return nil, err
	}
	if req.AfterSeq > 0 && req.BeforeSeq > 0 {
		return nil, cerr(connect.CodeInvalidArgument, "give after_seq or before_seq, not both")
	}
	limit := int(req.Limit)
	switch {
	case limit == 0:
		limit = 50
	case limit > 1000:
		return nil, cerr(connect.CodeInvalidArgument, "at most 1000 events per page")
	}
	// Events are stored in batches: wait for those already emitted, so a
	// caller that saw a turn end (session get) reads that turn's last events.
	if err := s.w.sync(writeOp{}); err != nil {
		return nil, err
	}
	evs, before, after, err := s.st.EventPage(req.SessionId, req.AfterSeq, req.BeforeSeq, limit)
	if err != nil {
		return nil, err
	}
	if req.View == sessionv1.EventView_EVENT_VIEW_BASIC {
		for i, e := range evs {
			evs[i] = BasicEvent(e)
		}
	}
	return &sessionv1.ListEventsResponse{Events: evs, HasMoreBefore: before, HasMoreAfter: after}, nil
}

const maxDiff = 10 << 20

func (s *Sessions) Diff(ctx context.Context, p *Principal, req *sessionv1.GetDiffRequest) (*sessionv1.GetDiffResponse, error) {
	l, r, err := s.find(p, req.SessionId, false)
	if err != nil {
		return nil, err
	}
	if l != nil {
		l.mu.Lock()
		r = cloneRow(l.row)
		l.mu.Unlock()
	}
	if r.Workspace == identityv1.Workspace_WORKSPACE_IN_PLACE && p.Kind != PrincipalOwner {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s works in place in its project directory, so it has no diff of its own; "+
			"the changes are in the directory (ask the agent, e.g. for `git status`)", r.ID)
	}
	proj, err := s.st.Project(r.ProjectID)
	if err != nil || proj == nil {
		return nil, reason.New(connect.CodeFailedPrecondition, "project_gone", fmt.Sprintf("project %q no longer exists", r.ProjectID), "project", r.ProjectID)
	}
	if r.Workspace == identityv1.Workspace_WORKSPACE_IN_PLACE {
		return s.inPlaceDiff(ctx, r, proj, req)
	}
	if r.BaseCommit == "" || len(r.BaseCommit) != 40 {
		return &sessionv1.GetDiffResponse{}, nil
	}
	from, to := r.BaseCommit, r.BaseCommit
	turns := r.Progress.GetTurnCount()
	if req.Turn > 0 {
		if req.Turn > turns {
			return nil, cerr(connect.CodeInvalidArgument, "session has %d turns", turns)
		}
		if to, err = s.st.TurnCommit(r.ID, req.Turn); err != nil || to == "" {
			return nil, cerr(connect.CodeNotFound, "turn %d has no snapshot", req.Turn)
		}
		if req.Turn > 1 {
			if prev, _ := s.st.TurnCommit(r.ID, req.Turn-1); prev != "" {
				from = prev
			}
		}
	} else {
		for t := turns; t >= 1; t-- {
			if c, _ := s.st.TurnCommit(r.ID, t); c != "" {
				to = c
				break
			}
		}
	}
	// Why, whatever it is, is said where the changes would show (工单 #314).
	unread := func(err error) error {
		if ctx.Err() == nil && repoOf(proj.Path) == "" {
			return reviewErr(proj.Path, nil)
		}
		return reviewErr(proj.Path, snapshotReadErr(ctx, proj.Path, snapshotOf(req.Turn), err, from, to))
	}
	stat, err := diffStat(ctx, proj.Path, from, to)
	if err != nil {
		return nil, unread(err)
	}
	resp := &sessionv1.GetDiffResponse{Stat: stat, BaseCommit: from, HeadCommit: to}
	if req.StatOnly {
		return resp, nil
	}
	cmds, err := diffCommands(ctx, proj.Path, from, to)
	if err != nil {
		return nil, unread(err)
	}
	d, more, err := gitPages(ctx, proj.Path, req.Offset, maxDiff, cmds...)
	if err != nil {
		return nil, unread(err)
	}
	if more {
		resp.Truncated, resp.NextOffset = true, req.Offset+uint64(len(d))
	}
	resp.Diff = d
	return resp, nil
}

// diffPage is d's first max bytes, ended before a character cut in two: a
// page is a proto string, which must be valid UTF-8, and the next page
// starts where this one ends.
func diffPage(d string, max int) string {
	cut := max
	for cut > 0 && !utf8.RuneStart(d[cut]) {
		cut--
	}
	return d[:cut]
}

// ---------------------------------------------------------------------------
// Lifecycle.

// dispatch moves queued sessions to PREPARING while slots are free. It is
// serialized so a session is never claimed twice.
func (s *Sessions) dispatch() {
	if s.counts[sessionv1.SessionStatus_SESSION_STATUS_QUEUED].Load() == 0 {
		return
	}
	s.dispatchMu.Lock()
	defer s.dispatchMu.Unlock()
	s.mu.Lock()
	var queued []*live
	running := 0
	for _, l := range s.live {
		l.mu.Lock()
		switch l.row.Status {
		case sessionv1.SessionStatus_SESSION_STATUS_QUEUED:
			queued = append(queued, l)
		case sessionv1.SessionStatus_SESSION_STATUS_PREPARING, sessionv1.SessionStatus_SESSION_STATUS_RUNNING, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT:
			running++
		}
		l.mu.Unlock()
	}
	s.mu.Unlock()
	limited := s.limits.MaxConcurrent > 0
	if len(queued) == 0 || limited && running >= s.limits.MaxConcurrent {
		return
	}
	slices.SortFunc(queued, func(a, b *live) int { return a.queuedAt.Compare(b.queuedAt) })
	if s.holdForMemory(queued) {
		return
	}
	if s.closing.Load() {
		return
	}
	// Out of power saving before anything starts (internal/resident).
	resident.Wake("a session starts")
	for _, l := range queued {
		if s.closing.Load() {
			return
		}
		if limited && running >= s.limits.MaxConcurrent {
			return
		}
		l.mu.Lock()
		if l.row.Status != sessionv1.SessionStatus_SESSION_STATUS_QUEUED {
			l.mu.Unlock()
			continue
		}
		mQueueWait.Since(l.queuedAt)
		if l.heldMemory {
			l.heldMemory = false
			s.log.Info("memory is back: the session starts", "session", l.id, "waited", time.Since(l.queuedAt).Round(time.Second))
		}
		// Preparing under the same lock as the check: an interrupt in
		// between would find it queued, drop what it was to run and end
		// the turn, and this start would go on over it, an empty turn
		// (TestSL03InterruptAsATurnIsRequeuedStopsIt's flake). Now the
		// interrupt finds it preparing, and prepare stops it.
		changed := s.setStatusLocked(l, sessionv1.SessionStatus_SESSION_STATUS_PREPARING)
		l.mu.Unlock()
		if s.preparing != nil {
			s.preparing(l.id)
		}
		if changed {
			s.statusChanged(l, sessionv1.SessionStatus_SESSION_STATUS_PREPARING, "")
		}
		running++
		s.prepWG.Add(1)
		go func(l *live) {
			defer s.prepWG.Done()
			s.prepare(l)
		}(l)
	}
}

// PhaseQueuedLowMemory is the progress phase of a session kept queued
// while the system is short of memory (docs/resident.md §3): its status
// stays QUEUED, and the screens say why.
const PhaseQueuedLowMemory = "queued_low_memory"

// memoryRecheck: how often memory is looked at again while sessions wait for it.
var memoryRecheck = 5 * time.Second

// holdForMemory keeps the queued sessions from starting while the system is
// short of memory, saying so on each, and looks again within
// memoryRecheck; it reports whether they are held. Callers hold dispatchMu.
func (s *Sessions) holdForMemory(queued []*live) bool {
	if s.memoryLow == nil {
		return false
	}
	low, why := s.memoryLow()
	if !low {
		return false
	}
	for _, l := range queued {
		l.mu.Lock()
		if l.row.Status != sessionv1.SessionStatus_SESSION_STATUS_QUEUED || l.heldMemory {
			l.mu.Unlock()
			continue
		}
		l.heldMemory = true
		l.row.Progress.Phase = PhaseQueuedLowMemory
		l.mu.Unlock()
		s.log.Warn("the system is short of memory: the session waits queued", "session", l.id, "memory", why)
		s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_Status{Status: &sessionv1.StatusChanged{
			Status: sessionv1.SessionStatus_SESSION_STATUS_QUEUED, Reason: "waiting for memory: " + why}}})
	}
	if s.memRetry == nil {
		s.memRetry = time.AfterFunc(memoryRecheck, func() {
			s.dispatchMu.Lock()
			s.memRetry = nil
			s.dispatchMu.Unlock()
			s.dispatch()
		})
	}
	return true
}

func (s *Sessions) prepare(l *live) {
	// ctx ends the start early, for an interrupt or the watchdog
	// (StartTimeout); nothing else limits it. It is not cancelled once
	// the agent is up: the agent's session keeps it.
	ctx, cancel := context.WithCancelCause(context.Background())
	l.mu.Lock()
	if s.closing.Load() {
		l.mu.Unlock()
		cancel(nil)
		return
	}
	l.prepCancel, l.prepStarted = cancel, time.Now()
	// An interrupt since dispatch made it preparing found nothing to
	// cancel yet; one from now on cancels ctx.
	stoppedEarly := l.stop != nil
	id, projectID, prompt, resume, restarting := l.row.ID, l.row.ProjectID, l.pending, l.resume, l.restarting
	worktree := l.row.Worktree
	needWorktree := l.row.Worktree == "" || !s.ws.Exists(id)
	inPlace := l.row.Workspace == identityv1.Workspace_WORKSPACE_IN_PLACE
	l.mu.Unlock()
	// failed ends a start that did not get the agent up: the session is
	// kept, crashed (idle when interrupted), and a later message retries.
	failed := func(f *provider.Failure) {
		cancel(nil)
		l.mu.Lock()
		l.prepCancel = nil
		if s.closing.Load() {
			l.mu.Unlock()
			return
		}
		stop := l.stop
		l.stop = nil
		var dropped []message
		restarted := l.restarting
		if stop != nil { // interrupted: what it was to run never runs
			if !restarted {
				dropped = append(dropped, l.pending)
			}
			dropped = append(dropped, l.followUps...)
			l.pending, l.followUps, l.resume, l.restarting = message{}, nil, false, false
			s.saveUnsent(l)
		}
		l.mu.Unlock()
		if stop != nil {
			s.dropQueuedMessages(id, dropped...)
			s.stopped(l, stop, restarted)
			return
		}
		s.interruptStart(l, f)
	}
	fail := func(err error) {
		if s.closing.Load() {
			cancel(nil)
			l.mu.Lock()
			l.prepCancel = nil
			l.mu.Unlock()
			return
		}
		if c := context.Cause(ctx); c != nil {
			err = c // why it was stopped
		}
		s.log.Warn("session failed to start", "session", id, "err", err)
		failed(provider.FailureOf(err, sessionv1.FailureKind_FAILURE_KIND_START_FAILED))
	}
	if stoppedEarly { // nothing is started for it
		failed(nil)
		return
	}
	proj, err := s.sessionProject(projectID, worktree)
	if err != nil || proj == nil {
		fail(fmt.Errorf("project %q no longer exists", projectID))
		return
	}
	l.mu.Lock()
	l.repo = proj.Path
	if inPlace {
		// The project directory itself, as it was when the session began.
		needWorktree = false
		if l.row.Worktree == "" {
			l.row.Worktree = proj.Path
		}
	}
	dir := l.row.Worktree
	l.mu.Unlock()
	if !needWorktree {
		if fi, err := os.Stat(dir); err != nil || !fi.IsDir() {
			fail(fmt.Errorf("the session's directory %s no longer exists", dir))
			return
		}
	}
	if needWorktree {
		l.mu.Lock()
		baseRef, branch := l.row.BaseCommit, l.row.Branch
		l.mu.Unlock()
		if baseRef == "" {
			baseRef = proj.DefaultBaseRef
		}
		wtStart := time.Now()
		base := baseRef
		if branch != "" {
			// The directory can disappear while the branch still holds earlier
			// turns. Restore that work without changing the session's base.
			err = s.ws.Restore(ctx, proj.Path, id)
		} else if err = s.fetchRepo(ctx, l, proj.Path); err == nil {
			// An earlier PREPARING start interrupted before Branch was persisted
			// may have left an unrecorded worktree/branch behind; clean it first.
			s.ws.CleanupStale(ctx, proj.Path, id)
			base, branch, err = s.ws.Create(ctx, proj.Path, baseRef, id)
			if errors.As(err, new(*baseRefError)) {
				// Missing here may only mean not fetched yet (a tag CI pushed, a
				// branch pushed from elsewhere): fetch that ref alone, start from it.
				fetchStart := time.Now()
				var local, remote string
				if local, remote, err = s.ws.FetchRef(ctx, proj.Path, baseRef); err == nil {
					s.log.Info("fetched the base ref", "session", id, "ref", baseRef, "remote", remote, "took", time.Since(fetchStart).Round(time.Millisecond))
					base, branch, err = s.ws.Create(ctx, proj.Path, local, id)
				}
			}
		}
		mWorktree.Since(wtStart)
		if err != nil {
			var baseErr *baseRefError
			if errors.As(err, &baseErr) {
				err = provider.Fail(sessionv1.FailureKind_FAILURE_KIND_BASE_REF_UNAVAILABLE,
					fmt.Sprintf("Cannot create the worktree for project %q: base ref %q does not resolve to a commit in local repository %q%s.", proj.ID, baseErr.ref, proj.Path, baseErr.upstream()))
			}
			fail(err)
			return
		}
		if err := s.ws.CopyIncluded(ctx, proj.Path, id); err != nil {
			s.log.Warn("copying .worktreeinclude files", "session", id, "err", err)
		}
		if err := s.ws.CopyAntigravityIgnore(ctx, proj.Path, id); err != nil {
			s.log.Warn("copying .antigravityignore", "session", id, "err", err)
		}
		l.mu.Lock()
		copyFrom := l.copyDirtyFrom
		l.copyDirtyFrom = ""
		s.saveStartNotes(l)
		l.row.BaseCommit, l.row.Branch, l.row.Worktree = base, branch, s.ws.Path(id)
		l.mu.Unlock()
		// Stored now: a start again after a restart (工单 #239 S-02) goes on
		// in this worktree instead of failing to make it again.
		s.storeQuietly(l)
		if copyFrom != "" {
			if err := copyWorkingTreeChanges(ctx, copyFrom, s.ws.Path(id)); err != nil {
				s.log.Warn("copying dirty workspace files", "session", id, "err", err)
			}
		}
	}
	tmp := filepath.Join(s.dataDir, "sessions", id, "tmp")
	os.MkdirAll(tmp, 0o700)
	files := s.attachmentsDir(id) // also for files sent later in the session
	os.MkdirAll(files, 0o700)
	gate := s.gate(l)
	env := append(shellenv.Env(tmp), brandenv.Both("SESSION", id)...)
	if base, err := s.st.SessionPorts(id); err != nil {
		s.log.Warn("no ports for the session", "session", id, "err", err)
	} else {
		env = append(env, brandenv.Prefix+"PORT_BASE="+strconv.Itoa(base), brandenv.Prefix+"PORT_COUNT="+strconv.Itoa(portBlock))
	}
	l.mu.Lock()
	if !l.row.metaLoaded {
		l.row.meta = s.loadSessionMeta(id)
		l.row.metaLoaded = true
	}
	env = append(env, brandenv.Prefix+"WORKTREE="+l.row.Worktree)
	spec := provider.StartSpec{WorkDir: l.row.Worktree, TempDir: tmp, Prompt: prompt.text, Images: prompt.input().Images, Files: prompt.input().Files, ReadDirs: []string{files}, Model: l.row.Model,
		ModelScope:   l.row.ProjectID + "/" + id,
		ACPAutoAllow: l.row.meta.AcpAutoAllow,
		Effort:       l.row.Effort, Speed: l.row.Speed, Mode: l.row.Mode, Title: l.row.Title, AutoTitle: l.row.meta.TitleBy == "", Env: env, Gate: gate}
	if s.mcp != nil {
		spec.MCPServers = append(spec.MCPServers, s.mcp(l.id)...)
	}
	if len(l.row.meta.MCPServers) > 0 {
		spec.MCPServers = append(spec.MCPServers, l.row.meta.MCPServers...)
	}
	spec.Instructions = combineInstructions(workspacePrompt(proj.Path), l.row.meta.SystemPrompt)
	spec.Project = proj.ID
	// Held to its project's preset as it is now (工单 #200), resumed too.
	spec.Ceiling = claudeCeiling(l.row.Agent, proj)
	if s.requester != nil {
		spec.Requester = s.requester(l.row.CreatedBy)
	}
	if resume && l.row.ProviderRef != "" {
		spec.ResumeRef = l.row.ProviderRef
	} else if !resume && l.forkRef != "" {
		spec.ForkRef = l.forkRef
		l.forkRef = ""
		s.saveStartNotes(l)
	} else {
		spec.NewRef = newUUID()
		if l.turn > 0 || l.rollbackNotice != "" { // an existing session (or a fork's first turn) in a fresh provider session
			notice := continuityNotice(l.lostContext, inPlace)
			if l.rollbackNotice != "" {
				notice = l.rollbackNotice
			}
			spec.Prompt = notice + prompt.text
		}
	}
	agent, account, worktree := l.row.Agent, l.row.Account, l.row.Worktree
	cachedKickoff := l.kickoffSnapshot
	l.mu.Unlock()

	ensureKickoff := func() string {
		if agent != "antigravity" || (s.kickoffEnabled != nil && !s.kickoffEnabled("antigravity")) {
			return ""
		}
		if cachedKickoff != "" {
			return cachedKickoff
		}
		snap := buildAntigravityKickoffPack(proj.Path, worktree)
		l.mu.Lock()
		if l.kickoffSnapshot == "" {
			l.kickoffSnapshot = snap
		} else {
			snap = l.kickoffSnapshot
		}
		l.mu.Unlock()
		cachedKickoff = snap
		return snap
	}
	if spec.ResumeRef == "" && spec.ForkRef == "" {
		if pack := ensureKickoff(); pack != "" {
			spec.Prompt = pack + "\n\n" + spec.Prompt
		}
	}

	prov := s.provider(agent)
	if prov == nil { // a custom agent removed since
		fail(provider.Fail(sessionv1.FailureKind_FAILURE_KIND_START_FAILED, fmt.Sprintf("the agent %q is no longer on this machine", agent)))
		return
	}
	// The account it started with, resumed or not (工单 #191): its folder,
	// whatever account is active now. Held while the agent starts with it,
	// to the end here, when its process is the session's (l.sess, which
	// releaseAccount sees) or did not start: never removed under it.
	if s.accountEnv != nil {
		extra, release, err := s.accountEnv(agent, account)
		if err != nil {
			fail(err)
			return
		}
		defer release()
		spec.Env = append(spec.Env, extra...)
	}
	startAt := time.Now()
	s.noteDSHShell(agent, dshnative.SessionID(spec.NewRef), spec.NewRef != "")
	ps, err := prov.Start(ctx, spec)
	mProviderStart.Since(startAt)
	if err != nil && spec.ResumeRef != "" && ctx.Err() == nil {
		f := provider.FailureOf(err, sessionv1.FailureKind_FAILURE_KIND_START_FAILED)
		if f.Kind != sessionv1.FailureKind_FAILURE_KIND_RESUME_REJECTED {
			// Not evidence that the conversation is gone (login, network,
			// ...): keep it for a later retry.
			s.log.Warn("resume failed; session kept", "session", id, "err", err)
			countResume(agent, "failed_kept")
			failed(f)
			return
		}
		s.log.Warn("resume refused, continuing in a fresh provider session", "session", id, "err", err)
		countResume(agent, "rejected_fresh")
		s.dropContext(l, nil, f, "the agent's session could not be resumed; continuing in a fresh one (the agent is told the earlier conversation is lost)")
		spec.ResumeRef, spec.NewRef = "", newUUID()
		spec.Prompt = continuityNotice(f.Message, inPlace) + prompt.text
		if pack := ensureKickoff(); pack != "" {
			spec.Prompt = pack + "\n\n" + spec.Prompt
		}
		s.noteDSHShell(agent, dshnative.SessionID(spec.NewRef), true)
		ps, err = prov.Start(ctx, spec)
	} else if err == nil && spec.ResumeRef != "" {
		countResume(agent, "resumed")
	}
	if err != nil { // the session is kept; a later message retries
		fail(err)
		return
	}
	pgStart := provider.ProcStart(ps.Pgid())
	l.mu.Lock()
	l.prepCancel = nil
	if s.closing.Load() {
		l.mu.Unlock()
		ps.Close()
		return
	}
	if f := l.stop; f != nil { // interrupted while preparing
		l.stop = nil
		var dropped []message
		restarted := l.restarting
		if !restarted {
			dropped = append(dropped, l.pending)
		}
		dropped = append(dropped, l.followUps...)
		l.pending, l.followUps, l.resume, l.restarting = message{}, nil, false, false
		s.saveUnsent(l)
		l.mu.Unlock()
		ps.Close()
		s.dropQueuedMessages(id, dropped...)
		s.stopped(l, f, restarted)
		return
	}
	if ctx.Err() != nil { // the watchdog stopped it as it came up
		l.mu.Unlock()
		ps.Close()
		fail(ctx.Err())
		return
	}
	l.sess = ps
	l.rollbackNotice = ""
	s.saveStartNotes(l)
	l.row.Pgid, l.row.PgidStart = ps.Pgid(), pgStart
	l.procStarted = time.Now()
	if !restarting {
		l.turn++
		l.retries = 0
	}
	l.turnStarted, l.lastEvent, l.awaitingFirst = time.Now(), time.Now(), true
	if !restarting || l.row.Progress.TurnStartedAt == nil { // a restarted turn is the same turn
		l.row.Progress.TurnStartedAt = timestamppb.Now()
	}
	l.lastProgress, l.lastErr = time.Now(), nil
	l.turnMsg, l.turnTools, l.resumedStart, l.finishing, l.restarting = prompt, 0, spec.ResumeRef != "", false, false
	if prompt.by != "" {
		l.asker, l.askerConv = prompt.by, prompt.conv
	}
	mProcs.Add(1)
	l.pending, l.resume = message{}, false
	s.saveUnsent(l)
	turn, took := l.turn, time.Since(l.prepStarted).Round(time.Millisecond)
	l.mu.Unlock()
	s.log.Info("agent started", "session", id, "agent", agent, "pid", ps.Pgid(), "resumed", spec.ResumeRef != "", "took", took)
	// No later message goes into the turn before those that came while the
	// agent was starting (below, 工单 #302).
	l.steerMu.Lock()
	s.setStatus(l, sessionv1.SessionStatus_SESSION_STATUS_RUNNING, "")
	if !restarting { // a restarted turn was already announced
		s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_TurnStarted{TurnStarted: &sessionv1.TurnStarted{Turn: turn, Asker: prompt.by}}})
		s.emitUser(l, prompt)
	}
	// Messages sent while the agent was starting: into this turn if it
	// takes them (before pumping, so the turn cannot have finished).
	l.mu.Lock()
	pending := l.followUps
	l.followUps = nil
	l.mu.Unlock()
	var left []message // the next turn's, before any that came for it meanwhile
	for _, m := range pending {
		if m.mode == sessionv1.SendMode_SEND_MODE_QUEUE || !s.steer(ctx, l, ps, m) {
			left = append(left, m.queued())
		}
	}
	l.steerMu.Unlock()
	l.mu.Lock()
	l.followUps = append(left, l.followUps...)
	s.saveUnsent(l)
	l.mu.Unlock()
	if len(left) > 0 {
		s.storeQuietly(l) // its queued messages changed
	}
	go s.pump(l, ps)
	// An interrupt that came after the check above, while the session was
	// still preparing, had nothing to cancel: it stops the turn now, and
	// leaves nothing to stop the next start (工单 #239 S-05).
	l.mu.Lock()
	f := l.stop
	l.stop = nil
	l.mu.Unlock()
	if f != nil {
		s.stopTurn(l, ps, f, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	}
}

func (s *Sessions) pump(l *live, ps provider.Session) {
	for e := range ps.Events() {
		s.onEvent(l, ps, e)
	}
	<-ps.Done()
	mProcs.Add(-1)
	s.backgroundStopped(l, ps)
	l.mu.Lock()
	mine := l.sess == ps
	if mine {
		l.sess = nil
		l.row.Pgid = 0
	}
	wc := l.warmTurn
	st := l.row.Status
	told := l.row.Progress.GetLastFailure().GetKind() == sessionv1.FailureKind_FAILURE_KIND_MEMORY_LIMIT // its turn said so
	l.mu.Unlock()
	guarded := ps.Err() != nil && provider.Classify(ps.Err().Error()) == sessionv1.FailureKind_FAILURE_KIND_MEMORY_LIMIT
	if mine && wc != nil {
		msg := "agent process exited during cache warmup"
		if err := ps.Err(); err != nil {
			msg += ": " + err.Error()
		}
		wc.setErrIfEmpty(msg)
		wc.finish()
		s.dispatch()
		return
	}
	if mine && turnActive(st) {
		msg := "agent process exited unexpectedly"
		if err := ps.Err(); err != nil {
			msg += ": " + err.Error()
		}
		s.log.Warn("agent process exited during a turn", "session", l.id, "pid", ps.Pgid(), "err", ps.Err())
		kind := sessionv1.FailureKind_FAILURE_KIND_AGENT_CRASHED
		if guarded {
			kind = sessionv1.FailureKind_FAILURE_KIND_MEMORY_LIMIT
		}
		s.interruptTurn(l, ps, &provider.Failure{Kind: kind, Message: msg})
	} else if mine {
		// Ended on its own between turns: the next message resumes it
		// ("agent started" resumed=true), said here so the log tells why
		// (工单 #201).
		s.log.Info("agent process ended while idle", "session", l.id, "pid", ps.Pgid(), "err", ps.Err())
		if guarded && !told {
			// Stopped by the memory guard between turns (what it left
			// running in the background): said in the session too, as
			// the guard stops no agent unseen (工单 #249).
			f := &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_MEMORY_LIMIT, Message: ps.Err().Error()}
			s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_Error{Error: &sessionv1.ErrorEvent{Message: f.Message, Failure: f.Proto()}}})
		}
		s.storeQuietly(l) // its group forgotten (工单 #239 S-01)
	}
	s.dispatch()
}

func (s *Sessions) onEvent(l *live, ps provider.Session, e provider.Event) {
	l.mu.Lock()
	l.lastEvent = time.Now()
	if e.Kind != provider.EventError && e.Kind != provider.EventTitle { // an error (a retry), or a name, is not progress
		l.lastProgress = l.lastEvent
	}
	stale := l.sess != ps
	wc := l.warmTurn
	if wc == nil && l.awaitingFirst && e.Kind != provider.EventRef && e.Kind != provider.EventTitle {
		l.awaitingFirst = false
		mFirstEvent.Since(l.turnStarted)
	}
	l.mu.Unlock()
	// What became of a call left running in the background is so even from
	// a process the session has let go (its end, as that process went).
	if stale && !(e.Kind == provider.EventToolResult && e.Background) {
		return
	}
	switch e.Kind {
	case provider.EventBackground:
		s.setBackground(l, ps, e.Tasks)
		return
	case provider.EventTitle:
		if wc == nil {
			s.agentTitle(l, e)
		}
		return
	case provider.EventCompacted:
		// Said in the conversation where it happened (工单 #292), as DSH's
		// own sessions say theirs: a StatusChanged with no status, which
		// changes none.
		if wc == nil {
			s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_Status{Status: &sessionv1.StatusChanged{Reason: "compacted"}}})
		}
		return
	case provider.EventWake:
		if wc == nil {
			s.wake(l, ps, e.Text)
		}
		return
	}
	if wc == nil && offTurnOutput(e) {
		l.mu.Lock()
		if !turnActive(l.row.Status) && l.row.Status != sessionv1.SessionStatus_SESSION_STATUS_QUEUED && l.row.Status != sessionv1.SessionStatus_SESSION_STATUS_PREPARING {
			l.noteOffTurnLocked(time.Now(), provider.Usage{})
		}
		l.mu.Unlock()
	}
	if wc != nil && e.Kind != provider.EventRef {
		var fmsg string
		if e.Failure != nil {
			fmsg = e.Failure.Message
		}
		switch e.Kind {
		case provider.EventError:
			wc.setErr(cmp.Or(e.Text, fmsg))
		case provider.EventTurnCompleted:
			wc.complete(e.Usage, e.IsError, cmp.Or(e.Text, fmsg, "warmup turn failed"))
		}
		return
	}
	switch e.Kind {
	case provider.EventRef:
		l.mu.Lock()
		s.noteDSHShell(l.row.Agent, e.Ref, e.Ref != l.row.ProviderRef)
		l.row.ProviderRef = e.Ref
		if e.Model != "" {
			l.row.AgentModel, l.row.AgentEffort = e.Model, e.Effort
		}
		// The mode the agent says it runs in is the session's (工单 #200):
		// what it says it runs with is what runs, never a choice it did not
		// take.
		from := l.row.Mode
		if e.Mode != "" {
			l.row.Mode = e.Mode
		}
		if e.ForkNative {
			if !l.row.metaLoaded {
				l.row.meta = s.loadSessionMeta(l.row.ID)
				l.row.metaLoaded = true
			}
			l.row.meta.ForkNative = true
			s.saveSessionMeta(l.row.ID, l.row.meta)
		}
		row := cloneRow(l.row)
		l.mu.Unlock()
		s.storeRow(l, false)
		if e.ForkNative {
			s.changed(row.ID)
		}
		if e.Mode != "" && e.Mode != from {
			s.audit.Log(AuditRecord{Kind: "session.mode", Subject: row.Agent, Session: row.ID, Decision: "allow", Detail: fmt.Sprintf("from=%s to=%s reported=true", cmp.Or(from, "default"), e.Mode)})
			s.log.Info("the agent runs in another mode", "session", row.ID, "from", from, "to", e.Mode)
		}
		if e.Offers != nil && s.offered != nil {
			s.offered(row.Agent, *e.Offers)
		}
	case provider.EventAgentDraft:
		s.addDraft(l, e.Text)
	case provider.EventAgentMessage:
		l.mu.Lock()
		l.clearDraft()
		l.mu.Unlock()
		s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_AgentMessage{AgentMessage: &sessionv1.AgentMessage{Text: e.Text}}})
	case provider.EventQuestion:
		if e.Question != nil {
			s.storeDraft(l)
			s.ask(l, ps, e.Question)
		}
	case provider.EventToolCall:
		s.storeDraft(l)
		tc := &sessionv1.ToolCall{CallId: e.CallID, Kind: string(e.ToolKind), Name: e.ToolName, Summary: e.Summary, Decision: "allow"}
		if e.Decision != nil {
			if !e.Decision.Allow {
				tc.Decision = "deny"
			}
			tc.Reason = e.Decision.Reason
		}
		l.mu.Lock()
		l.turnTools++
		l.tools[e.CallID] = e.ToolName + ": " + e.Summary
		switch e.ToolKind {
		case provider.ToolRead, provider.ToolSearch, provider.ToolNetwork:
		default:
			l.mayHaveEdits = true
		}
		l.mu.Unlock()
		s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_ToolCall{ToolCall: tc}})
	case provider.EventToolResult:
		l.mu.Lock()
		delete(l.tools, e.CallID)
		l.mu.Unlock()
		r := &sessionv1.ToolResult{CallId: e.CallID, Summary: e.Summary, IsError: e.IsError, Truncated: e.Truncated}
		var whole string
		if len(e.Summary) > inlineOutput { // kept whole beside its event, which holds its start
			whole = e.Summary
			r.Summary, _ = provider.Truncate(e.Summary, inlineOutput)
			r.Size, r.Truncated = uint64(len(e.Summary)), true
		}
		s.emitOutput(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_ToolResult{ToolResult: r}}, whole)
	case provider.EventError:
		f := e.Failure
		if f == nil {
			f = &provider.Failure{Kind: provider.Classify(e.Text), Message: e.Text}
		}
		l.mu.Lock()
		l.lastErr, l.lastErrAt = f, time.Now()
		l.mu.Unlock()
		s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_Error{Error: &sessionv1.ErrorEvent{Message: e.Text, Failure: f.Proto()}}})
	case provider.EventTurnCompleted:
		if e.IsError && e.Failure == nil { // as the turn reports it (finishTurn)
			e.Failure = &provider.Failure{Kind: provider.Classify(e.Text), Message: e.Text}
		}
		switch e.Failure.GetKind() {
		case sessionv1.FailureKind_FAILURE_KIND_RATE_LIMIT, sessionv1.FailureKind_FAILURE_KIND_NETWORK:
			if s.retryLater(l, ps, e.Failure) {
				return
			}
			// Out of retries: the process goes, the conversation stays (工单 #182).
			s.recycleProcess(l, ps)
		case sessionv1.FailureKind_FAILURE_KIND_AGENT_CRASHED, sessionv1.FailureKind_FAILURE_KIND_MEMORY_LIMIT:
			s.recycleProcess(l, ps)
		case sessionv1.FailureKind_FAILURE_KIND_PROVIDER_ERROR:
			l.mu.Lock()
			isAgy := l.row.Agent == "antigravity"
			l.mu.Unlock()
			if isAgy {
				s.recycleProcess(l, ps)
			}
		case sessionv1.FailureKind_FAILURE_KIND_RESUME_REJECTED:
			l.mu.Lock()
			retry := l.resumedStart && l.turnTools == 0
			agent := l.row.Agent
			l.mu.Unlock()
			if retry {
				countResume(agent, "rejected_fresh")
				s.restartFresh(l, ps, e.Failure)
				return
			}
			s.dropContext(l, ps, e.Failure, "")
		case sessionv1.FailureKind_FAILURE_KIND_CONTEXT_OVERFLOW:
			s.dropContext(l, ps, e.Failure, "")
		}
		s.completeTurn(l, e, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	}
}

// interruptTurn ends a running turn the agent did not finish (crash,
// stall, timeout). The session stays resumable (INTERRUPTED) when its
// provider session is known; otherwise it fails.
// interruptTurn stops a turn that went wrong (stalled, crashed): the
// session is crashed, and the next message retries.
func (s *Sessions) interruptTurn(l *live, ps provider.Session, f *provider.Failure) {
	s.stopTurn(l, ps, f, sessionv1.SessionStatus_SESSION_STATUS_CRASHED)
}

// stopTurn ends the turn in progress with failure f and moves the session
// to status; the agent process goes, its conversation is resumed next time.
func (s *Sessions) stopTurn(l *live, ps provider.Session, f *provider.Failure, status sessionv1.SessionStatus) {
	l.mu.Lock()
	if !turnActive(l.row.Status) || l.finishing {
		l.mu.Unlock()
		return
	}
	l.finishing = true
	if ps == nil {
		ps = l.sess
	}
	if l.sess == ps {
		l.sess, l.row.Pgid = nil, 0
	}
	l.mu.Unlock()
	go func() {
		if ps != nil {
			ps.Close()
		}
		s.finishTurn(l, provider.Event{Kind: provider.EventTurnCompleted, IsError: true, Text: f.Message, Failure: f}, status)
	}()
}

// interruptStart reports a turn whose agent could not be started, keeping
// the session (and its provider session) and the turn's prompt for a
// later message.
func (s *Sessions) interruptStart(l *live, f *provider.Failure) {
	pf := s.failureProto(l.agent(), f)
	l.mu.Lock()
	if l.restarting {
		// A restarted turn (after a rate limit, or in a fresh agent
		// session) had started, its prompt recorded in it: it ends, failed,
		// with its TurnCompleted, as when its agent crashes; what came
		// meanwhile goes with it (工单 #239 S-04).
		l.pending, l.resume, l.restarting, l.finishing = message{}, false, false, true
		s.saveUnsent(l)
		agent, account := l.row.Agent, l.row.Account
		l.mu.Unlock()
		s.sawSignIn(agent, account, pf)
		s.finishTurn(l, provider.Event{Kind: provider.EventTurnCompleted, IsError: true, Text: f.Message, Failure: f}, sessionv1.SessionStatus_SESSION_STATUS_CRASHED)
		return
	}
	l.row.Error = pf.Message
	l.row.Progress.LastFailure = pf
	// The agent never got the prompt, nor what came while it was starting:
	// kept for the next turn, which the next message starts.
	for _, m := range l.followUps {
		l.pending = l.pending.join(m)
	}
	l.followUps, l.resume, l.restarting = nil, false, false
	s.saveUnsent(l)
	l.idleSince = time.Now()
	agent, account := l.row.Agent, l.row.Account
	l.mu.Unlock()
	countFailure(agent, pf.Kind)
	s.sawSignIn(agent, account, pf)
	s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_Error{Error: &sessionv1.ErrorEvent{Message: pf.Message, Failure: pf}}})
	s.setStatus(l, sessionv1.SessionStatus_SESSION_STATUS_CRASHED, pf.Message)
	s.dispatch()
}

// dropContext forgets a provider conversation that cannot continue; the
// next turn starts a fresh provider session and is told why.
func (s *Sessions) dropContext(l *live, ps provider.Session, f *provider.Failure, note string) {
	l.mu.Lock()
	l.row.ProviderRef = ""
	l.lostContext = f.Message
	if ps != nil && l.sess == ps {
		l.sess, l.row.Pgid = nil, 0
	}
	l.mu.Unlock()
	s.storeRow(l, false)
	if ps != nil {
		go ps.Close()
	}
	if note != "" {
		s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_Error{Error: &sessionv1.ErrorEvent{Message: note, Failure: f.Proto()}}})
	}
}

// restartFresh re-runs the current turn in a fresh provider session after
// the resume was refused before the turn did anything.
func (s *Sessions) restartFresh(l *live, ps provider.Session, f *provider.Failure) {
	s.dropContext(l, ps, f, "the agent's session could not be resumed; retrying this turn in a fresh one (the agent is told the earlier conversation is lost)")
	l.mu.Lock()
	l.clearDraft()
	l.pending, l.resume, l.restarting, l.queuedAt = l.turnMsg, false, true, time.Now()
	l.restartJoined = nil
	// Queued under the same lock: an interrupt in between would stop the
	// turn, and the re-run start over it (工单 #239 S-L03).
	changed := s.setStatusLocked(l, sessionv1.SessionStatus_SESSION_STATUS_QUEUED)
	l.mu.Unlock()
	if s.queued != nil {
		s.queued()
	}
	if changed {
		s.queuedChanged(l, "restarting in a fresh agent session")
	}
	s.dispatch()
}

// retryFactors scale Limits.RetryDelay, one per automatic retry of a turn.
var retryFactors = []time.Duration{1, 4, 10}

// retryNote is what the agent is told when its turn goes on by itself
// (the fake provider knows it by "automatic retry").
const retryNote = "[Aide] Your last reply was stopped by a rate limit or capacity error from the model provider. This is an automatic retry: continue from where you stopped."

// networkRetryNote is retryNote after a dropped connection (工单 #182).
const networkRetryNote = "[Aide] Your last reply was stopped by a network error reaching the model provider. This is an automatic retry: continue from where you stopped."

// networkRetryBase caps the first wait after a network failure (工单 #182,
// after upstream hermesh c59679c2): a dropped connection is usually back at
// once, unlike a rate limit; the waits then grow as retryFactors say.
const networkRetryBase = 5 * time.Second

// networkLongAttempt: a network failure after an attempt that ran this long
// is retried once only — it had done much, and a second loss is likely the
// network's, not a blip (upstream's rule).
const networkLongAttempt = 2 * time.Minute

// retryPlan is the wait before retry n (from 0) after f, and how many
// retries a turn has for it; started is when the failed attempt's process
// started.
func (s *Sessions) retryPlan(f *provider.Failure, n int, started time.Time) (wait time.Duration, budget int) {
	base, budget := s.limits.RetryDelay, len(retryFactors)
	if f.GetKind() == sessionv1.FailureKind_FAILURE_KIND_NETWORK {
		base = min(base, networkRetryBase)
		if !started.IsZero() && time.Since(started) >= networkLongAttempt {
			budget = 1
		}
	}
	if n < len(retryFactors) {
		wait = base * retryFactors[n]
	}
	return wait, budget
}

// recycleProcess lets the agent's process go after a turn failed in a way
// that may have left it broken (a lost connection, a crash): the next turn
// starts a fresh one that resumes the same conversation (ProviderRef kept).
func (s *Sessions) recycleProcess(l *live, ps provider.Session) {
	if ps == nil {
		return
	}
	l.mu.Lock()
	mine := l.sess == ps
	if mine {
		l.sess, l.row.Pgid = nil, 0
	}
	l.mu.Unlock()
	if mine {
		go ps.Close()
	}
}

// retryLater keeps a turn that failed on a rate limit going: some agents
// give up on one at once (Codex on a model at capacity). The agent process
// goes; after a wait the conversation is resumed and told to continue,
// still in this turn, so nobody hears of the failure unless the retries
// run out. false: the turn fails now.
func (s *Sessions) retryLater(l *live, ps provider.Session, f *provider.Failure) bool {
	s.storeDraft(l) // a reply cut short stays as far as it got
	l.mu.Lock()
	n := l.retries
	wait, budget := s.retryPlan(f, n, l.procStarted)
	if s.limits.RetryDelay <= 0 || n >= budget || l.finishing || l.sess != ps || l.row.ProviderRef == "" {
		l.mu.Unlock()
		return false
	}
	l.retries++
	l.lastErr, l.lastErrAt = f, time.Now() // what the retry's note and status say
	retryAt := l.lastErrAt.Add(wait)
	l.sess, l.row.Pgid = nil, 0
	l.tools = map[string]string{}
	var t *time.Timer
	t = time.AfterFunc(wait, func() {
		l.mu.Lock()
		// Nor while it is being finished (工单 #239 S-L01).
		if l.retryTimer != t || l.finishing { // the turn ended, or a message started the retry
			l.mu.Unlock()
			return
		}
		s.startRetry(l, message{}, false)
	})
	l.retryTimer = t
	l.mu.Unlock()
	go ps.Close()
	in := strings.TrimSuffix(wait.String(), "m0s")
	if in != wait.String() {
		in += "m"
	}
	msg := fmt.Sprintf("%s (retrying in %s, %d of %d)", strings.TrimSpace(f.Message), in, n+1, budget)
	// Its process goes and the retry resumes it ("agent started" resumed=true):
	// said here, so the log tells why it started again (工单 #201).
	s.log.Warn("turn retries by itself", "session", l.id, "kind", f.Kind.String(), "wait", wait, "retry", n+1, "of", budget, "err", strings.TrimSpace(f.Message))
	pf := f.Proto()
	pf.Hint = "the machine retries the turn by itself; wait for the turn to end instead of sending the message again"
	pf.ResetsAt, pf.ResetSource = timestamppb.New(retryAt), sessionv1.ResetSource_RESET_SOURCE_RETRY // 工单 #293
	s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_Error{Error: &sessionv1.ErrorEvent{Message: msg, Failure: pf}}})
	return true
}

// startRetry resumes the turn waiting to retry, with m when a message came
// meanwhile. It is called with l.mu held, and l.emitMu before it when
// ordered (take), and releases them.
func (s *Sessions) startRetry(l *live, m message, ordered bool) {
	l.retryTimer.Stop()
	l.retryTimer = nil
	// The note records no message of its own, even if a failed start keeps
	// it for the next turn.
	note, why := retryNote, "retrying after a rate limit"
	if l.lastErr.GetKind() == sessionv1.FailureKind_FAILURE_KIND_NETWORK {
		note, why = networkRetryNote, "retrying after a network error"
	}
	p := message{text: note, quiet: true}
	withM := m.text != "" || len(m.files) > 0
	l.restartJoined = nil
	if withM {
		p = p.join(m)
		l.restartJoined = []message{m}
	}
	l.pending, l.resume, l.restarting, l.queuedAt = p, true, true, time.Now()
	s.saveUnsent(l)
	// Queued under the same lock: an interrupt in between would stop the
	// turn, and the retry start over it (工单 #239 S-L03).
	changed := s.setStatusLocked(l, sessionv1.SessionStatus_SESSION_STATUS_QUEUED)
	l.mu.Unlock()
	if withM { // a restarted turn records no prompt of its own
		// In order: an interrupt now records the turn's end after m (工单
		// #239 7.1).
		s.emitUserOrdered(l, m)
	}
	if ordered {
		l.emitMu.Unlock()
	}
	if s.queued != nil {
		s.queued()
	}
	if changed {
		s.queuedChanged(l, why)
	}
	s.dispatch()
}

// completeTurn finishes the turn with the agent's result.
func (s *Sessions) completeTurn(l *live, e provider.Event, status sessionv1.SessionStatus) {
	l.mu.Lock()
	if l.finishing {
		l.mu.Unlock()
		return
	}
	l.finishing = true
	l.mu.Unlock()
	s.finishTurn(l, e, status)
}

// finishTurn snapshots the worktree, records the turn and moves the
// session to status (IDLE, or INTERRUPTED when the turn was cut short).
func (s *Sessions) finishTurn(l *live, e provider.Event, status sessionv1.SessionStatus) {
	ctx := context.Background()
	s.storeDraft(l) // a reply cut short stays as far as it got
	s.dropQuestions(l)
	l.mu.Lock()
	l.resumedStart = false
	if l.retryTimer != nil { // ended (interrupted) while waiting to retry
		l.retryTimer.Stop()
		l.retryTimer = nil
	}
	id, turn, repo := l.row.ID, l.turn, l.repo
	agent, account, model, agentModel := l.row.Agent, l.row.Account, l.row.Model, l.row.AgentModel
	shown, workDir := l.shown, l.row.Worktree
	l.shown = nil
	// In place: no snapshots, the directory and its git are the owner's.
	inPlace := l.row.Workspace == identityv1.Workspace_WORKSPACE_IN_PLACE
	edits := l.mayHaveEdits && !s.ws.none && !inPlace
	l.mayHaveEdits = false
	l.tools = map[string]string{}
	mTurn.Since(l.turnStarted)
	l.mu.Unlock()
	costUSD := e.Usage.CostUSD
	costEstimated := false
	effModel := cmp.Or(agentModel, model)
	if costUSD == 0 && (e.Usage.InputTokens > 0 || e.Usage.OutputTokens > 0) {
		if agent == "antigravity" {
			cached := e.Usage.CacheReadTokens + e.Usage.CacheWriteTokens
			var uncached uint64
			if e.Usage.InputTokens > cached {
				uncached = e.Usage.InputTokens - cached
			}
			if est, ok := agyapp.EstimateReferenceCost(effModel, uncached, e.Usage.CacheReadTokens, e.Usage.CacheWriteTokens, e.Usage.OutputTokens); ok {
				costUSD = est
				costEstimated = true
			}
		}
		if costUSD == 0 && s.estimateCost != nil {
			if est, ok := s.estimateCost(agent, effModel, e.Usage.InputTokens, e.Usage.OutputTokens); ok {
				costUSD = est
				costEstimated = true
			}
		}
	}
	tc := &sessionv1.TurnCompleted{Turn: turn, Result: e.Text, IsError: e.IsError,
		Usage: &sessionv1.Usage{
			InputTokens:      e.Usage.InputTokens,
			OutputTokens:     e.Usage.OutputTokens,
			CostUsd:          costUSD,
			CostEstimated:    costEstimated,
			ContextTokens:    e.Usage.ContextTokens,
			ContextWindow:    e.Usage.ContextWindow,
			CacheReadTokens:  e.Usage.CacheReadTokens,
			CacheWriteTokens: e.Usage.CacheWriteTokens,
			ThinkingTokens:   e.Usage.ThinkingTokens,
			TtftMs:           e.Usage.TtftMs,
			StreamingMs:      e.Usage.StreamingMs,
		},
		Shown: s.keepShown(id, workDir, shown)}
	if e.IsError {
		f := e.Failure
		if f == nil {
			f = &provider.Failure{Kind: provider.Classify(e.Text), Message: e.Text}
		}
		tc.Failure = s.failureProto(agent, f)
		countFailure(agent, tc.Failure.Kind)
		if tc.Failure.Kind != sessionv1.FailureKind_FAILURE_KIND_INTERRUPTED {
			s.log.Warn("turn failed", "session", id, "turn", turn, "kind", tc.Failure.Kind.String(), "message", tc.Failure.Message)
		}
	}
	s.sawSignIn(agent, account, tc.Failure)
	var commit string
	var turnStat *sessionv1.DiffStat
	var err error
	if edits {
		snapStart := time.Now()
		commit, turnStat, err = s.ws.Snapshot(ctx, repo, id, turn)
		mSnapshot.Since(snapStart)
	} else {
		// Nothing could have changed files: reuse the previous commit.
		mSnapshotSkipped.Inc()
		l.mu.Lock()
		commit = l.lastCommit
		base := l.row.BaseCommit
		l.mu.Unlock()
		// After a restart or unarchive, the in-memory last commit is empty.
		// A reply without edits must still keep the earlier turns' snapshot.
		if commit == "" && !inPlace && !s.ws.none {
			for prev := turn - 1; prev > 0; prev-- {
				commit, err = s.st.TurnCommit(id, prev)
				if err != nil || commit != "" {
					break
				}
			}
		}
		if commit == "" && err == nil {
			commit = base
		}
		turnStat = &sessionv1.DiffStat{}
	}
	switch {
	case inPlace:
	case err != nil:
		s.log.Warn("snapshot failed", "session", id, "err", err)
	default:
		tc.Commit, tc.DiffStat = commit, turnStat
		// Committed with (or before) the TurnCompleted event that follows.
		s.w.put(writeOp{turn: &turnRec{id, turn, commit}})
		if err := s.ws.WriteCheckpoint(ctx, repo, id, turn, commit); err != nil {
			s.log.Warn("checkpoint ref write failed", "session", id, "turn", turn, "err", err)
		} else if _, err := s.ws.PruneCheckpoints(ctx, repo, id, s.checkpointRetention(), time.Now()); err != nil {
			s.log.Warn("checkpoint ref prune failed", "session", id, "turn", turn, "err", err)
		}
	}
	ownerFollowing := s.following(id, "owner")
	now := time.Now()
	l.mu.Lock()
	p := l.row.Progress
	p.TurnCount = turn
	p.TurnStartedAt = nil
	if commit != "" {
		l.lastCommit = commit
	}
	if p.Usage == nil {
		p.Usage = &sessionv1.Usage{}
	}
	p.Usage.InputTokens += tc.Usage.InputTokens
	p.Usage.OutputTokens += tc.Usage.OutputTokens
	p.Usage.CacheReadTokens += tc.Usage.CacheReadTokens
	p.Usage.CacheWriteTokens += tc.Usage.CacheWriteTokens
	p.Usage.ThinkingTokens += tc.Usage.ThinkingTokens
	p.Usage.StreamingMs += tc.Usage.StreamingMs
	if tc.Usage.TtftMs > 0 {
		p.Usage.TtftMs = tc.Usage.TtftMs
	}
	p.Usage.CostUsd += tc.Usage.CostUsd
	if tc.Usage.CostEstimated {
		p.Usage.CostEstimated = true
	}
	if tc.Usage.ContextTokens > 0 { // the latest, not a sum; a turn that says none leaves the context as it was
		p.Usage.ContextTokens = tc.Usage.ContextTokens
	}
	if tc.Usage.ContextWindow > 0 { // likewise the latest the agent said (工单 #287)
		p.Usage.ContextWindow = tc.Usage.ContextWindow
	}
	p.LastFailure = tc.Failure
	l.row.Result = e.Text
	if e.Text != "" {
		p.LastMessageExcerpt, _ = provider.Truncate(e.Text, 280)
	}
	saveMeta := false
	if l.row.Agent == "antigravity" {
		s.noteAntigravityTurnCacheLocked(l, tc, now)
		saveMeta = l.row.metaLoaded
		if ownerFollowing {
			l.unattendedSince = time.Time{}
			l.unattendedTurns = 0
			l.unattendedInTokens = 0
			l.unattendedOutTokens = 0
			l.unattendedCostUSD = 0
		} else {
			if l.unattendedSince.IsZero() {
				if !l.turnStarted.IsZero() {
					l.unattendedSince = l.turnStarted
				} else {
					l.unattendedSince = now
				}
			}
			l.unattendedTurns++
			l.unattendedInTokens += tc.Usage.InputTokens
			l.unattendedOutTokens += tc.Usage.OutputTokens
			l.unattendedCostUSD += tc.Usage.CostUsd
		}
	}
	l.idleSince = now
	if saveMeta && !l.row.meta.isZero() {
		s.saveSessionMeta(id, l.row.meta)
	}
	l.mu.Unlock()
	s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_TurnCompleted{TurnCompleted: tc}})
	reason := ""
	if status != sessionv1.SessionStatus_SESSION_STATUS_IDLE && tc.Failure != nil {
		reason = tc.Failure.Message
	}
	// Messages that arrived too late for this turn: the next one, without
	// an idle in between (callers waiting for idle wait for them too). A
	// failed turn takes them with it, like the messages steered into it.
	l.mu.Lock()
	next := l.followUps
	var droppedMsgs []message
	l.followUps = nil
	s.saveUnsent(l) // next is the next turn's prompt, or dropped
	if isTerminal(l.row.Status) {
		droppedMsgs, next = next, nil
	} else if status != sessionv1.SessionStatus_SESSION_STATUS_IDLE || tc.IsError {
		droppedMsgs, next = next, nil
	}
	if len(next) > 0 {
		m := next[0]
		for _, o := range next[1:] {
			m = m.join(o)
		}
		if err := s.nextTurn(ctx, l, m); err != nil {
			s.interruptTurn(l, nil, &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_AGENT_CRASHED, Message: "could not send the next message: " + err.Error()})
		}
	} else {
		changed := s.setStatusLocked(l, status)
		l.mu.Unlock()
		if len(droppedMsgs) > 0 {
			s.dropQueuedMessages(l.id, droppedMsgs...)
			if !isTerminal(status) {
				msg := fmt.Sprintf("%d message(s) sent during the turn were not delivered because it failed; send them again", len(droppedMsgs))
				s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_Error{Error: &sessionv1.ErrorEvent{Message: msg}}})
			}
		}
		if changed {
			s.statusChanged(l, status, reason)
		}
	}
	s.dispatch()
	if tc.IsError && tc.Failure != nil && tc.Failure.Kind == sessionv1.FailureKind_FAILURE_KIND_QUOTA && s.onQuotaFailure != nil {
		l.mu.Lock()
		ag := l.row.Agent
		l.mu.Unlock()
		s.onQuotaFailure(l.id, ag)
	} else if !tc.IsError && s.quotaResumeOff != nil { // it went through: auto-resumes count again from none
		s.quotaResumeOff(l.id, true)
	}
	switch {
	case tc.DiffStat == nil || tc.DiffStat.FilesChanged == 0:
	case turn == 1:
		// The cumulative stat of a one-turn session is the turn's stat.
		l.mu.Lock()
		l.row.Progress.DiffStat = tc.DiffStat
		l.mu.Unlock()
		s.storeRow(l, false)
	default:
		s.refreshDiffStat(l)
	}
}

// refreshDiffStat recomputes the cumulative diff stat off the turn's
// critical path, coalescing requests that arrive while one is running.
func (s *Sessions) refreshDiffStat(l *live) {
	l.mu.Lock()
	if l.statRunning {
		l.statPending = true
		l.mu.Unlock()
		return
	}
	l.statRunning = true
	l.mu.Unlock()
	go func() {
		for {
			l.mu.Lock()
			repo, base, head := l.repo, l.row.BaseCommit, l.lastCommit
			l.statPending = false
			l.mu.Unlock()
			st, err := diffStat(context.Background(), repo, base, head)
			l.mu.Lock()
			if err == nil && head == l.lastCommit { // a rollback meanwhile set its own
				l.row.Progress.DiffStat = st
			}
			again := l.statPending
			if !again {
				l.statRunning = false
			}
			l.mu.Unlock()
			s.storeRow(l, false)
			if !again {
				return
			}
		}
	}()
}

// storeQuietly stores the session's row as it is now, in order with its
// events, as no activity (updated_at stays, and lists keep their order);
// not once the session is retired.
func (s *Sessions) storeQuietly(l *live) { s.storeRow(l, true) }

// storeRow stores the session's row as it is now, in order with its
// events: a copy taken before an event changed the row is never stored
// after it, nor one of a session retired (archived, then perhaps deleted)
// meanwhile (工单 #239 S-L06). quiet: not activity (see storeQuietly).
func (s *Sessions) storeRow(l *live, quiet bool) {
	l.emitMu.Lock()
	defer l.emitMu.Unlock()
	s.mu.Lock()
	cur := s.live[l.id] == l
	s.mu.Unlock()
	if !cur {
		return
	}
	l.mu.Lock()
	row := cloneRow(l.row)
	if !quiet {
		row = snapshotRow(l.row)
	}
	l.mu.Unlock()
	row.seenOnly = quiet
	s.w.put(writeOp{row: row})
}

// changeRow applies change to a live session's row and stores the row if
// change reports a change, in order with its events (a row taken before an
// archive is never stored after it), waiting until it is stored (工单
// #239 S-L06). live is false when the session was retired meanwhile:
// nothing is changed then. quiet: not activity (see storeQuietly).
func (s *Sessions) changeRow(l *live, quiet bool, change func(r *sessionRow) bool) (row *sessionRow, live bool, err error) {
	if s.storing != nil {
		s.storing()
	}
	l.emitMu.Lock()
	s.mu.Lock()
	cur := s.live[l.id] == l
	s.mu.Unlock()
	if !cur {
		l.emitMu.Unlock()
		return nil, false, nil
	}
	l.mu.Lock()
	store := change(l.row)
	if store && !quiet {
		row = snapshotRow(l.row)
	} else {
		row = cloneRow(l.row)
	}
	l.mu.Unlock()
	if !store {
		l.emitMu.Unlock()
		return row, true, nil
	}
	row.seenOnly = quiet
	done := make(chan error, 1)
	s.w.put(writeOp{row: row, done: done})
	l.emitMu.Unlock()
	return row, true, <-done
}

// storedRow is the session's row as stored once what was queued before is
// (a session retired meanwhile: its archived row).
func (s *Sessions) storedRow(id string) (*sessionRow, error) {
	if err := s.w.sync(writeOp{}); err != nil {
		return nil, err
	}
	r, err := s.st.Session(id)
	if err == nil && r == nil {
		err = cerr(connect.CodeNotFound, "session %s not found", id)
	}
	return r, err
}

// stopped ends a start an interrupt stopped: a turn that never ran is
// settled; a restarted one (after a rate limit, or in a fresh agent
// session), which had started, ends as an interrupted turn does, with its
// TurnCompleted (工单 #239 S-04).
func (s *Sessions) stopped(l *live, f *provider.Failure, restarted bool) {
	if !restarted {
		s.settle(l, f, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
		return
	}
	l.mu.Lock()
	l.finishing = true
	l.mu.Unlock()
	s.finishTurn(l, provider.Event{Kind: provider.EventTurnCompleted, IsError: true, Text: f.Message, Failure: f}, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
}

// settle records f for a turn that never ran and moves the session to
// status.
func (s *Sessions) settle(l *live, f *provider.Failure, status sessionv1.SessionStatus) {
	pf := s.failureProto(l.agent(), f)
	l.mu.Lock()
	l.row.Progress.LastFailure = pf
	l.mu.Unlock()
	s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_Error{Error: &sessionv1.ErrorEvent{Message: pf.Message, Failure: pf}}})
	s.setStatus(l, status, pf.Message)
	s.dispatch()
}

// queuedChanged reports the QUEUED status a caller set under the session's
// lock, after letting it go, unless the session moved on meanwhile (an
// interrupt stopped the turn, or dispatch started it): those reported
// their own status, which a late QUEUED would contradict (工单 #239 S-L03).
func (s *Sessions) queuedChanged(l *live, reason string) {
	l.mu.Lock()
	still := l.row.Status == sessionv1.SessionStatus_SESSION_STATUS_QUEUED
	l.mu.Unlock()
	if still {
		s.statusChanged(l, sessionv1.SessionStatus_SESSION_STATUS_QUEUED, reason)
	}
}

func (s *Sessions) setStatus(l *live, st sessionv1.SessionStatus, reason string) {
	l.mu.Lock()
	changed := s.setStatusLocked(l, st)
	l.mu.Unlock()
	if changed {
		s.statusChanged(l, st, reason)
	}
}

// setStatusLocked changes the status (l.mu held); the caller then calls
// statusChanged when it reports a change.
func (s *Sessions) setStatusLocked(l *live, st sessionv1.SessionStatus) bool {
	if l.row.Status == st || isTerminal(l.row.Status) {
		return false
	}
	s.count(l.row.Status, -1)
	if isTerminal(st) {
		mArchived.Inc()
	} else {
		s.count(st, 1)
	}
	l.row.Status = st
	l.row.Progress.Phase = phaseOf(st)
	l.row.Steer = sessionv1.SteerSupport_STEER_SUPPORT_UNSPECIFIED
	if st == sessionv1.SessionStatus_SESSION_STATUS_RUNNING {
		l.row.Steer = l.steerSupport()
	}
	if turnBusy(st) { // it works again: what the owner put away is over (工单 #306)
		s.setDismissedLocked(l, false)
	}
	if st == sessionv1.SessionStatus_SESSION_STATUS_IDLE || st == sessionv1.SessionStatus_SESSION_STATUS_CRASHED {
		l.idleSince = time.Now()
	}
	return true
}

func (s *Sessions) statusChanged(l *live, st sessionv1.SessionStatus, reason string) {
	s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_Status{Status: &sessionv1.StatusChanged{Status: st, Reason: reason}}})
	if st == sessionv1.SessionStatus_SESSION_STATUS_IDLE || st == sessionv1.SessionStatus_SESSION_STATUS_CRASHED {
		go s.startAsked(l)
	}
}

// deliver runs after an event is committed: fan out to subscribers and,
// for a terminal status, retire the session.
func (s *Sessions) deliver(l *live, e *sessionv1.SessionEvent) {
	if d := e.GetAgentDraft(); d != nil {
		l.mu.Lock()
		if d.Whole {
			l.draftShown = d.Text
		} else {
			l.draftShown += d.Text
		}
		for ch, partial := range l.subs {
			if !partial {
				continue
			}
			select {
			case ch <- e:
			default:
				close(ch) // too slow: the client resumes by seq
				delete(l.subs, ch)
			}
		}
		l.mu.Unlock()
		return
	}
	terminal := false
	if st := e.GetStatus(); st != nil && isTerminal(st.Status) {
		terminal = true
	}
	l.mu.Lock()
	l.persistedSeq = e.Seq
	l.draftShown = "" // a stored event ends the draft on every screen
	for ch := range l.subs {
		select {
		case ch <- e:
		default:
			close(ch) // too slow: the client resumes by seq
			delete(l.subs, ch)
		}
	}
	if terminal {
		for ch := range l.subs {
			close(ch)
			delete(l.subs, ch)
		}
		l.ended = true
	}
	l.mu.Unlock()
	if terminal {
		s.mu.Lock()
		if s.live[l.id] == l {
			delete(s.live, l.id)
		}
		s.mu.Unlock()
	}
	s.changed(l.id)
}

func phaseOf(st sessionv1.SessionStatus) string {
	return strings.ToLower(strings.TrimPrefix(st.String(), "SESSION_STATUS_"))
}

// emit assigns the next sequence number, updates progress and queues the
// event for persistence; subscribers get it once it is committed.
func (s *Sessions) emit(l *live, e *sessionv1.SessionEvent) { s.emitOutput(l, e, "") }

// emitOutput is emit for a tool result whose whole output, longer than its
// event holds, is kept beside it.
func (s *Sessions) emitOutput(l *live, e *sessionv1.SessionEvent, output string) {
	l.emitMu.Lock()
	defer l.emitMu.Unlock()
	s.emitHeld(l, e, output)
}

// emitHeld is emitOutput with l.emitMu held.
func (s *Sessions) emitHeld(l *live, e *sessionv1.SessionEvent, output string) {
	l.mu.Lock()
	l.seq++
	e.Seq, e.Ts = l.seq, timestamppb.Now()
	if l.draft.Len() > 0 { // the reply goes on after this event: send it whole again
		l.draftQueued = 0
		s.scheduleDraft(l)
	}
	if epoch := l.row.meta.TurnEpoch; epoch > 0 {
		e.TurnId = fmt.Sprintf("%d.%d", l.turn, epoch)
	} else {
		e.TurnId = strconv.FormatUint(uint64(l.turn), 10)
	}
	p := l.row.Progress
	p.LastEventSeq, p.LastEventAt = l.seq, e.Ts
	var row *sessionRow
	switch k := e.Kind.(type) {
	case *sessionv1.SessionEvent_UserMessage:
		l.lastUserAt = time.Now()
	case *sessionv1.SessionEvent_TurnStarted:
		p.LastMessageExcerpt = "" // what the agent said last turn is not this turn's progress
	case *sessionv1.SessionEvent_AgentMessage:
		p.LastMessageExcerpt, _ = provider.Truncate(k.AgentMessage.Text, 280)
		l.shown = append(l.shown, shownPictures(k.AgentMessage.Text)...)
	case *sessionv1.SessionEvent_ToolCall:
		p.CurrentTool = k.ToolCall.Name + ": " + k.ToolCall.Summary
		switch k.ToolCall.Kind {
		case "edit":
			p.Phase = "editing"
		case "shell":
			p.Phase = "running_shell"
		default:
			p.Phase = "running"
		}
	case *sessionv1.SessionEvent_ToolResult:
		p.CurrentTool = ""
	case *sessionv1.SessionEvent_TurnCompleted:
		p.CurrentTool = "" // a cut-short turn has no result for its last tool
		row = snapshotRow(l.row)
	case *sessionv1.SessionEvent_Status, *sessionv1.SessionEvent_RolledBack, *sessionv1.SessionEvent_SessionRescued, *sessionv1.SessionEvent_CacheWarmup:
		row = snapshotRow(l.row)
	}
	var who *workWho
	switch e.Kind.(type) {
	case *sessionv1.SessionEvent_TurnStarted, *sessionv1.SessionEvent_TurnCompleted:
		who = &workWho{l.row.CreatedBy, l.row.Agent, l.row.ProjectID}
	}
	var ns *noticeSession
	switch k := e.Kind.(type) {
	case *sessionv1.SessionEvent_QuestionAsked, *sessionv1.SessionEvent_QuestionResolved, *sessionv1.SessionEvent_TurnCompleted:
		ns = &noticeSession{l.id, l.row.Title, l.row.CreatedBy, l.row.ProjectID, l.row.Agent, l.asker, l.askerConv, l.row.Conversation, nil, nil}
		if tc := e.GetTurnCompleted(); tc != nil {
			l.turnFailed = tc.Failure != nil
			ns.background = slices.Clone(l.row.Background) // left running as it ended (工单 #277)
		}
	case *sessionv1.SessionEvent_BackgroundStopped:
		// Its work stopped and will not wake it: whoever asked for its last
		// turn is told (工单 #277).
		ns = &noticeSession{l.id, l.row.Title, l.row.CreatedBy, l.row.ProjectID, l.row.Agent, l.asker, l.askerConv, l.row.Conversation, nil, slices.Clone(k.BackgroundStopped.Tasks)}
	case *sessionv1.SessionEvent_Status:
		// A crash that ends a failed turn was told with the turn. Any
		// other is told here: an agent that could not start says why.
		if k.Status.Status == sessionv1.SessionStatus_SESSION_STATUS_CRASHED && !l.turnFailed {
			f := p.LastFailure
			if f == nil || f.Message != k.Status.Reason { // an earlier turn's
				f = &sessionv1.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_AGENT_CRASHED, Message: k.Status.Reason}
			}
			ns = &noticeSession{l.id, l.row.Title, l.row.CreatedBy, l.row.ProjectID, l.row.Agent, l.asker, l.askerConv, l.row.Conversation, f, nil}
		}
		l.turnFailed = false
	}
	l.mu.Unlock()
	mEvents.Inc()
	s.w.put(writeOp{l: l, ev: e, row: row, output: output, who: who})
	if ns != nil && s.notice != nil {
		go s.notice(*ns, e)
	}
}

// draftEvery paces drafts: subscribers get new reply text at most this often.
const draftEvery = 100 * time.Millisecond

// addDraft adds reply text the agent is still writing.
func (s *Sessions) addDraft(l *live, text string) {
	l.mu.Lock()
	l.draft.WriteString(text)
	s.scheduleDraft(l)
	l.mu.Unlock()
}

// scheduleDraft sends the draft's new text soon (caller holds l.mu).
func (s *Sessions) scheduleDraft(l *live) {
	if l.draftTimer == nil {
		l.draftTimer = time.AfterFunc(draftEvery, func() { s.sendDraft(l) })
	}
}

// sendDraft queues the draft's text not yet queued, behind the events
// before it, for the subscribers that take drafts. It is never stored.
func (s *Sessions) sendDraft(l *live) {
	l.emitMu.Lock()
	defer l.emitMu.Unlock()
	l.mu.Lock()
	l.draftTimer = nil
	d := &sessionv1.AgentDraft{Text: l.draft.String()[l.draftQueued:], Whole: l.draftQueued == 0}
	l.draftQueued = l.draft.Len()
	l.mu.Unlock()
	if d.Text != "" {
		s.w.put(writeOp{l: l, draft: &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_AgentDraft{AgentDraft: d}}})
	}
}

// clearDraft forgets the draft: its final message is stored, or the turn
// is retried (caller holds l.mu).
func (l *live) clearDraft() {
	l.draft.Reset()
	l.draftQueued = 0
}

// storeDraft stores a draft the agent never finished as its message, so
// what the owner saw stays (the turn ends, or the agent moved on).
func (s *Sessions) storeDraft(l *live) {
	l.mu.Lock()
	text := l.draft.String()
	l.clearDraft()
	l.mu.Unlock()
	if strings.TrimSpace(text) != "" {
		s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_AgentMessage{AgentMessage: &sessionv1.AgentMessage{Text: text}}})
	}
}

func (s *Sessions) toProto(r *sessionRow) *sessionv1.Session {
	meta := s.metaOfRow(r)
	var cacheStatus *sessionv1.SessionCacheStatus
	if r.Agent == "antigravity" {
		cacheStatus = buildLiveCacheStatus(r.Progress.GetUsage().GetContextTokens(), meta, time.Now())
	}
	return &sessionv1.Session{SessionId: r.ID, MachineId: s.machineID, ProjectId: r.ProjectID, Agent: r.Agent,
		Status: r.Status, CreatedBy: r.CreatedBy, Progress: proto.Clone(r.Progress).(*sessionv1.SessionProgress),
		ProviderSessionRef: r.ProviderRef, CreatedAt: shownAt(r.CreatedAt), UpdatedAt: shownAt(r.UpdatedAt),
		Error: r.Error, Branch: r.Branch, Workspace: r.Workspace, Result: r.Result, Title: r.Title, CreatedAs: r.Conversation,
		Model: cmp.Or(r.AgentModel, r.Model), Effort: cmp.Or(r.Effort, r.AgentEffort), Repo: r.Repo, RepoBranch: r.RepoBranch,
		Seen: proto.Clone(cmpOrEmpty(r.Seen)).(*sessionv1.SessionSeen), WorkspaceKept: s.workspaceKept(r), Mode: r.Mode,
		ForkedFromSessionId: meta.ForkedFromSessionID, ForkedFromTurn: meta.ForkedFromTurn, ForkNative: meta.ForkNative,
		RescuedFromSessionId: meta.RescuedFromSessionID, AcpAutoAllow: meta.AcpAutoAllow, CacheStatus: cacheStatus,
		ContinuedFromSessionId: meta.ContinuedFromSessionID, ContinuedFromMachineId: meta.ContinuedFromMachineID,
		ContinuedToSessionId: meta.ContinuedToSessionID, ContinuedToMachineId: meta.ContinuedToMachineID,
		HandedOffFromSessionId: meta.HandedOffFromSessionID, HandedOffFromAgent: meta.HandedOffFromAgent,
		HandedOffToSessionId: meta.HandedOffToSessionID, HandedOffToAgent: meta.HandedOffToAgent,
		SavedAgentId: meta.SavedAgentID, ExpectedOutputs: slices.Clone(meta.ExpectedOutputs),
		OutputCheck: outputCheckProto(meta.ExpectedOutputs, meta.OutputCheck), BackgroundTasks: slices.Clone(r.Background),
		ExpectPullRequest: meta.ExpectPullRequest, Unfinished: unfinishedProto(r.Status, meta.Unfinished), Receipt: meta.Receipt.proto(),
		RequestedModel: meta.RequestedModel, RequestedEffort: meta.RequestedEffort, RequestedMode: meta.RequestedMode,
		Pinned: meta.Pinned, QuotaResumeAt: s.quotaResumeAtOf(r.ID), Draft: meta.Draft.proto(),
		Steer: r.Steer, QueuedMessages: r.Queued, InterruptionDismissed: meta.InterruptionDismissed}
}

// quotaResumeAtOf is when session id is resumed after its quota resets,
// nil when no such resume is scheduled (工单 #293).
func (s *Sessions) quotaResumeAtOf(id string) *timestamppb.Timestamp {
	if s.quotaResumeAt == nil {
		return nil
	}
	if at := s.quotaResumeAt(id); !at.IsZero() {
		return timestamppb.New(at)
	}
	return nil
}

// failureProto is f for the API, with when it can be tried again, as far
// as the machine knows it now (工单 #293).
func (s *Sessions) failureProto(agent string, f *provider.Failure) *sessionv1.Failure {
	pf := f.Proto()
	if pf != nil && s.quotaReset != nil {
		s.quotaReset(agent, pf, time.Now())
	}
	return pf
}

// shownAt is a session's time as it is shown: in whole seconds, as the
// store keeps it (工单 #285). Shown finer, every session read back after a
// restart would be an earlier state than the one its owner's devices held
// (they keep the later of two states, by last event, then by updated_at),
// and they would keep that one, dropping each change after it that is no
// event, such as what the owner has seen of it: a finished turn opened on
// the device stayed "new" there. The store's second is never before the
// one shown (it is taken as the row is written). created_at likewise, so
// that it reads the same before and after a restart, and never after
// updated_at.
func shownAt(t time.Time) *timestamppb.Timestamp {
	return timestamppb.New(t.Truncate(time.Second))
}

// workspaceKept: an archived session whose worktree is still on disk, as
// Archive keeps one holding unsaved work. The directory itself says so;
// nothing else records it.
func (s *Sessions) workspaceKept(r *sessionRow) bool {
	return r.Status == sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED && r.Workspace != identityv1.Workspace_WORKSPACE_IN_PLACE &&
		!s.ws.none && s.ws.Exists(r.ID)
}

// Janitor enforces timeouts and stops idle agent processes (their sessions
// stay; the next message resumes them).
func (s *Sessions) Janitor(ctx context.Context) {
	every := s.janitorEvery
	if every == 0 {
		every = 10 * time.Second
	}
	tick := time.NewTicker(every)
	defer tick.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-tick.C:
		}
		now := time.Now()
		s.mu.Lock()
		ls := make([]*live, 0, len(s.live))
		for _, l := range s.live {
			ls = append(ls, l)
		}
		s.mu.Unlock()
		for _, l := range ls {
			l.mu.Lock()
			st, ps := l.row.Status, l.sess
			idleSince, background := l.idleSince, len(l.row.Background) > 0
			stopStart, prepStarted := l.prepCancel, l.prepStarted
			autoWarm := l.continuing == "" && s.maybeAutoWarmLocked(l, now)
			warming := l.warming
			l.mu.Unlock()
			if autoWarm {
				go s.runAutoWarm(ctx, l)
				continue
			}
			switch st {
			case sessionv1.SessionStatus_SESSION_STATUS_PREPARING:
				if lim := s.limits.StartTimeout; lim > 0 && stopStart != nil && now.Sub(prepStarted) > lim {
					s.log.Warn("stopping a stalled start", "session", l.id)
					mWatchdog.Inc()
					stopStart(provider.Fail(sessionv1.FailureKind_FAILURE_KIND_STALLED, fmt.Sprintf("the session did not finish starting in %s", lim)))
				}
			case sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT: // not stalled: waiting for an answer
				s.expireQuestions(l, now)
			case sessionv1.SessionStatus_SESSION_STATUS_RUNNING:
				if f := s.stalled(l, ps, now); f != nil {
					// What it was doing goes with the failure, or nobody can tell
					// once the process is gone.
					var d provider.Diagnosis
					reason := f.Message
					if ps != nil {
						d = ps.Diagnose()
						if what := d.String(); what != "" {
							f.Message += "; " + what
						}
					}
					s.log.Warn("stopping a stalled turn", "session", l.id, "reason", reason, "running", strings.Join(d.Running, ", "), "stderr", d.Stderr)
					mWatchdog.Inc()
					s.interruptTurn(l, ps, f)
				}
			case sessionv1.SessionStatus_SESSION_STATUS_IDLE, sessionv1.SessionStatus_SESSION_STATUS_CRASHED:
				// The session never ends by itself; only its idle agent
				// process goes, and the next message resumes it. One with
				// work running in the background is kept longer: the work
				// would stop with it. The session's own record counts too,
				// as the agent can say its work ended a moment before the
				// session hears of it and of the turn it begins for it.
				ttl := s.limits.IdleProcessTTL
				if b, ok := ps.(provider.Backgrounder); background || ok && b.Background() {
					ttl = max(ttl, s.limits.BackgroundProcessTTL)
				}
				if !warming && ps != nil && now.Sub(idleSince) > ttl {
					l.mu.Lock()
					// Still idle since then: not woken meanwhile (工单 #299).
					reap := !l.warming && l.sess == ps && l.row.Status == st && l.idleSince.Equal(idleSince)
					if reap {
						l.sess, l.row.Pgid = nil, 0
						if l.bgProc == ps {
							l.bgStop = "idle"
						}
					}
					l.mu.Unlock()
					if reap {
						s.log.Info("idle agent process let go", "session", l.id, "pid", ps.Pgid(), "idle", now.Sub(idleSince).Round(time.Second))
						s.storeQuietly(l) // its group forgotten (工单 #239 S-01)
						go ps.Close()
					}
				}
			}
		}
		s.sweepContinues(ctx, now)
	}
}

// closeProcesses stops all live agent processes when the machine closes so
// child processes do not outlive the machine or hold worktree folders open on
// Windows; detaching l.sess first leaves stored session state untouched.
func (s *Sessions) closeProcesses() {
	if s == nil {
		return
	}
	s.dispatchMu.Lock()
	s.closing.Store(true)
	s.dispatchMu.Unlock()
	s.mu.Lock()
	ls := make([]*live, 0, len(s.live))
	for _, l := range s.live {
		ls = append(ls, l)
	}
	s.mu.Unlock()
	var wg sync.WaitGroup
	var stopped []*live
	for _, l := range ls {
		l.mu.Lock()
		stopStart := l.prepCancel
		ps := l.sess
		l.sess = nil
		if l.row.Pgid != 0 {
			l.row.Pgid = 0
			stopped = append(stopped, l)
		}
		if l.retryTimer != nil {
			l.retryTimer.Stop()
			l.retryTimer = nil
		}
		l.mu.Unlock()
		if stopStart != nil {
			stopStart(context.Canceled)
		}
		if ps != nil {
			wg.Add(1)
			go func(ps provider.Session) {
				defer wg.Done()
				_ = ps.Close()
			}(ps)
		}
	}
	wg.Wait()
	s.prepWG.Wait()
	// Stored forgotten before the store closes: the next start kills
	// nothing by the numbers of these ended agents (工单 #239 S-01).
	for _, l := range stopped {
		s.storeQuietly(l)
	}
}

// stalled decides whether a running turn has stopped making progress.
// Progress is any agent output (ps.LastActivity) or event; a running tool
// gets the tool window, since many tools are silent while they work.
func (s *Sessions) stalled(l *live, ps provider.Session, now time.Time) *provider.Failure {
	l.mu.Lock()
	if l.finishing || l.retryTimer != nil { // waiting to retry is not a stall
		l.mu.Unlock()
		return nil
	}
	last, turnStarted, procStarted := l.lastProgress, l.turnStarted, l.procStarted
	lastErr, lastErrAt := l.lastErr, l.lastErrAt
	var tool string
	for _, t := range l.tools {
		tool = t
		break
	}
	l.mu.Unlock()
	var out time.Time
	if ps != nil {
		out = ps.LastActivity()
		if out.After(last) {
			last = out
		}
	}
	lim := s.limits
	stall := func(format string, a ...any) *provider.Failure {
		msg := fmt.Sprintf(format, a...)
		if lastErr != nil && lastErrAt.After(last) && lastErr.Kind != sessionv1.FailureKind_FAILURE_KIND_UNKNOWN {
			// It was stuck on this (e.g. retrying a connection): say so.
			return &provider.Failure{Kind: lastErr.Kind, Message: msg + "; last error: " + lastErr.Message, HTTPStatus: lastErr.HTTPStatus}
		}
		return &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_STALLED, Message: msg}
	}
	switch {
	case lim.TurnTimeout > 0 && now.Sub(turnStarted) > lim.TurnTimeout:
		return &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_TIMEOUT, Message: fmt.Sprintf("the turn exceeded the %s limit", lim.TurnTimeout)}
	case ps != nil && out.Before(procStarted) && lim.FirstOutputTimeout > 0 && now.Sub(procStarted) > lim.FirstOutputTimeout:
		return stall("the agent produced no output for %s after starting", lim.FirstOutputTimeout)
	case tool != "":
		if lim.ToolTimeout > 0 && now.Sub(last) > lim.ToolTimeout {
			t, _ := provider.Truncate(tool, 200)
			return stall("no output for %s while running %s", lim.ToolTimeout, t)
		}
	case lim.IdleTimeout > 0 && now.Sub(last) > lim.IdleTimeout:
		return stall("no output from the agent for %s", lim.IdleTimeout)
	}
	return nil
}

// attachmentsDir holds a session's attached files, outside its worktree;
// it is removed with the worktree.
func (s *Sessions) attachmentsDir(id string) string {
	return filepath.Join(s.dataDir, "sessions", id, "attachments")
}

var (
	mQueueWait       = metrics.Default.Histogram("aide_machine_queue_wait_seconds")
	mWorktree        = metrics.Default.Histogram("aide_machine_worktree_create_seconds")
	mProviderStart   = metrics.Default.Histogram("aide_machine_provider_start_seconds")
	mFirstEvent      = metrics.Default.Histogram("aide_machine_first_event_seconds")
	mTurn            = metrics.Default.Histogram("aide_machine_turn_seconds")
	mSnapshot        = metrics.Default.Histogram("aide_machine_snapshot_seconds")
	mSnapshotSkipped = metrics.Default.Counter("aide_machine_snapshot_skipped_total")
	mEvents          = metrics.Default.Counter("aide_machine_events_total")
	mProcs           = metrics.Default.Gauge("aide_machine_provider_processes")
	mStartCommit     = metrics.Default.Histogram("aide_machine_start_commit_seconds")
	mWatchdog        = metrics.Default.Counter("aide_machine_watchdog_stops_total")
)

var mArchived = metrics.Default.Counter("aide_machine_sessions_archived_total")

// countResume counts resume attempts by outcome.
func countResume(agent, outcome string) {
	metrics.Default.Counter(`aide_machine_resume_total{agent="` + agent + `",outcome="` + outcome + `"}`).Inc()
}

// countFailure counts a turn or session failure by agent and kind.
// sawSignIn tells the machine what a turn that ended (k: its failure, or
// unspecified when it did not fail) showed of the agent's sign-in.
func (s *Sessions) sawSignIn(agent, account string, f *sessionv1.Failure) {
	if s.signedIn == nil {
		return
	}
	switch f.GetKind() {
	case sessionv1.FailureKind_FAILURE_KIND_AUTH:
		s.signedIn(agent, account, false, f.GetMessage())
	case sessionv1.FailureKind_FAILURE_KIND_UNSPECIFIED:
		s.signedIn(agent, account, true, "")
	}
}

func countFailure(agent string, k sessionv1.FailureKind) {
	kind := strings.ToLower(strings.TrimPrefix(k.String(), "FAILURE_KIND_"))
	metrics.Default.Counter(`aide_machine_turn_failures_total{agent="` + agent + `",kind="` + kind + `"}`).Inc()
}

// registerMetrics exposes live session counts per status.
func (s *Sessions) registerMetrics() {
	for v := range s.counts {
		st := sessionv1.SessionStatus(v)
		if v == 0 || isTerminal(st) {
			continue
		}
		metrics.Default.GaugeFunc(`aide_machine_sessions{status="`+phaseOf(st)+`"}`, func() int64 { return s.counts[v].Load() })
	}
}

// auditPluginCommand records a message that is a plugin command (工单 #182:
// claude-agent-acp ≥ 0.113 runs `/plugin`, `/plugins` and `/marketplace`
// itself, installing plugins — hooks, MCP servers — outside Aide's gate).
// The owner's ruling (2026-11-30): anyone may send one; each is audited,
// with who sent it and the command line.
func (s *Sessions) auditPluginCommand(p *Principal, id, text string) {
	cmd, ok := pluginCommand(text)
	if !ok {
		return
	}
	s.audit.Log(AuditRecord{Kind: "agent.plugin", Subject: p.ID(), Session: id, Action: cmd, Decision: "allow"})
}

// pluginCommand is a message's plugin command line, when it is one: its first
// word /plugin, /plugins or /marketplace (at most 200 bytes of its line).
func pluginCommand(text string) (string, bool) {
	t := strings.TrimSpace(text)
	first, _, _ := strings.Cut(t, "\n")
	word, _, _ := strings.Cut(first, " ")
	switch word {
	case "/plugin", "/plugins", "/marketplace":
	default:
		return "", false
	}
	if len(first) > 200 {
		first = first[:200]
	}
	return strings.TrimSpace(first), true
}
