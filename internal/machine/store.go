package machine

import (
	"bytes"
	"compress/flate"
	"database/sql"
	"errors"
	"io"
	"math"
	"os"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"google.golang.org/protobuf/proto"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/sqlitedb"
	"github.com/samir2015dzh/aide/pkg/metrics"
)

var migrations = []string{`
CREATE TABLE kv (key TEXT PRIMARY KEY, value BLOB NOT NULL);
CREATE TABLE projects (
  project_id TEXT PRIMARY KEY,
  path TEXT NOT NULL,
  default_base_ref TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE TABLE sessions (
  session_id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  agent TEXT NOT NULL,
  preset INTEGER NOT NULL,
  status INTEGER NOT NULL,
  created_by TEXT NOT NULL,
  grant_id TEXT NOT NULL,
  model TEXT NOT NULL,
  provider_ref TEXT NOT NULL,
  base_commit TEXT NOT NULL,
  branch TEXT NOT NULL,
  worktree TEXT NOT NULL,
  pgid INTEGER NOT NULL,
  progress BLOB,
  error TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE TABLE session_events (
  session_id TEXT NOT NULL,
  seq INTEGER NOT NULL,
  payload BLOB NOT NULL,
  PRIMARY KEY (session_id, seq)
);
CREATE TABLE turns (
  session_id TEXT NOT NULL,
  turn INTEGER NOT NULL,
  commit_sha TEXT NOT NULL,
  PRIMARY KEY (session_id, turn)
);
CREATE TABLE idempotency (
  client_id TEXT NOT NULL,
  key TEXT NOT NULL,
  session_id TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (client_id, key)
);
CREATE TABLE grants_seen (grant_id TEXT PRIMARY KEY, version INTEGER NOT NULL);
`, `
ALTER TABLE projects ADD COLUMN workspace INTEGER NOT NULL DEFAULT 1;
ALTER TABLE sessions ADD COLUMN workspace INTEGER NOT NULL DEFAULT 1;
`, `
ALTER TABLE sessions ADD COLUMN question_timeout INTEGER NOT NULL DEFAULT -1;
`, `
ALTER TABLE projects ADD COLUMN description TEXT NOT NULL DEFAULT '';
`, `
ALTER TABLE sessions ADD COLUMN result TEXT NOT NULL DEFAULT '';
`, `
ALTER TABLE sessions DROP COLUMN preset;
`, `
ALTER TABLE sessions ADD COLUMN title TEXT NOT NULL DEFAULT '';
`, `
CREATE INDEX sessions_by_update ON sessions(updated_at, session_id);
`, `
ALTER TABLE projects ADD COLUMN agents TEXT NOT NULL DEFAULT '';
`, `
CREATE TABLE turn_usage (
  session_id TEXT NOT NULL,
  turn INTEGER NOT NULL,
  ended_at INTEGER NOT NULL,
  input_tokens INTEGER NOT NULL,
  output_tokens INTEGER NOT NULL,
  PRIMARY KEY (session_id, turn)
);
CREATE INDEX turn_usage_by_end ON turn_usage(ended_at);
`, `
CREATE TABLE deleted_sessions (
  session_id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  agent TEXT NOT NULL,
  created_by TEXT NOT NULL,
  grant_id TEXT NOT NULL,
  deleted_at INTEGER NOT NULL
);
`, `
CREATE TABLE tool_outputs (
  session_id TEXT NOT NULL,
  call_id TEXT NOT NULL,
  size INTEGER NOT NULL,
  data BLOB NOT NULL,
  PRIMARY KEY (session_id, call_id)
);
`, `
ALTER TABLE sessions ADD COLUMN effort TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN speed INTEGER NOT NULL DEFAULT 0;
`, `
ALTER TABLE turn_usage ADD COLUMN started_at INTEGER NOT NULL DEFAULT 0;
`, `
ALTER TABLE sessions ADD COLUMN conversation TEXT NOT NULL DEFAULT '';
`, `
ALTER TABLE sessions ADD COLUMN agent_model TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN agent_effort TEXT NOT NULL DEFAULT '';
`, `
DROP INDEX turn_usage_by_end;
DROP TABLE turn_usage;
DELETE FROM kv WHERE key = 'turn_usage_backfilled';
CREATE TABLE work_keys (
  k INTEGER PRIMARY KEY,
  client TEXT NOT NULL,
  agent TEXT NOT NULL,
  project_id TEXT NOT NULL,
  seq INTEGER NOT NULL,
  UNIQUE (client, agent, project_id)
);
CREATE TABLE work_sessions (
  n INTEGER PRIMARY KEY,
  session_id TEXT NOT NULL UNIQUE,
  k INTEGER NOT NULL,
  status INTEGER NOT NULL,
  failed INTEGER NOT NULL DEFAULT 0,
  turns INTEGER NOT NULL DEFAULT 0,
  turn_start INTEGER NOT NULL DEFAULT 0,
  turn_k INTEGER NOT NULL DEFAULT 0,
  seq INTEGER NOT NULL
);
CREATE INDEX work_sessions_by_seq ON work_sessions(seq);
CREATE TABLE work_quarters (
  q INTEGER NOT NULL,
  k INTEGER NOT NULL,
  n INTEGER NOT NULL,
  PRIMARY KEY (q, k, n)
) WITHOUT ROWID;
CREATE TABLE work_measures (
  q INTEGER NOT NULL,
  k INTEGER NOT NULL,
  turns INTEGER NOT NULL DEFAULT 0,
  failed_turns INTEGER NOT NULL DEFAULT 0,
  input_tokens INTEGER NOT NULL DEFAULT 0,
  output_tokens INTEGER NOT NULL DEFAULT 0,
  busy_seconds INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (q, k)
) WITHOUT ROWID;
CREATE TABLE work_hours (
  h INTEGER PRIMARY KEY,
  seq INTEGER NOT NULL
);
CREATE INDEX work_hours_by_seq ON work_hours(seq);
`, `
ALTER TABLE sessions ADD COLUMN repo TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN repo_url TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN repo_branch TEXT NOT NULL DEFAULT '';
`, `
ALTER TABLE sessions ADD COLUMN mode TEXT NOT NULL DEFAULT '';
`, `
CREATE TABLE session_ports (
  session_id TEXT PRIMARY KEY,
  base INTEGER NOT NULL UNIQUE
);
`, `
ALTER TABLE sessions ADD COLUMN seen_turns INTEGER NOT NULL DEFAULT -1;
ALTER TABLE sessions ADD COLUMN seen_question TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN seen_present INTEGER NOT NULL DEFAULT 0;
`, `
ALTER TABLE projects ADD COLUMN name TEXT NOT NULL DEFAULT '';
`, `
ALTER TABLE projects ADD COLUMN dsh_preset TEXT NOT NULL DEFAULT '';
`, `
CREATE TABLE IF NOT EXISTS sent_messages (
  client_id TEXT NOT NULL,
  session_id TEXT NOT NULL,
  client_message_id TEXT NOT NULL,
  client_seq INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (client_id, session_id, client_message_id)
);
`,
	// 工单 #198: 0.2.20 put the column below before the table above, which up to 0.2.19 was the 24th migration; a
	// database those had brought to 24 then ran the table again and failed. The table is the 24th again, as 0.2.19 and
	// before released it, made not to fail where 0.2.20 had made it the 25th; the column comes after it, added where
	// missing. Append new migrations only (TestMigrationsOnlyAppended).
	sqlitedb.AddColumn("sessions", "account", "TEXT NOT NULL DEFAULT ''"),
	// And the table, for a database 0.2.20 stopped between its two (the column, then the table): the 24th, past.
	`
CREATE TABLE IF NOT EXISTS sent_messages (
  client_id TEXT NOT NULL,
  session_id TEXT NOT NULL,
  client_message_id TEXT NOT NULL,
  client_seq INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (client_id, session_id, client_message_id)
);
`,
	// 工单 #239 S-01: when the agent's process group leader started, so that
	// recovery tells it from a process that got its number since.
	sqlitedb.AddColumn("sessions", "pgid_start", "INTEGER NOT NULL DEFAULT 0"),
	// 工单 #298: the projects MergeProjects folded into another, and which.
	`
CREATE TABLE IF NOT EXISTS project_merges (
  from_id TEXT PRIMARY KEY,
  to_id TEXT NOT NULL,
  merged_at INTEGER NOT NULL
);
`,
}

// Store uses one writer connection (db) and a pool of readers (rdb), so
// lookups on the request path don't wait behind batched event writes.
type Store struct {
	db, rdb *sql.DB
	ckpt    *sqlitedb.Checkpointer

	// The work counts (work.go): their store and where they are. workSeq and
	// workKeys belong to the writer; workSeqNow is read by watchers.
	workStore  []byte
	workSeq    int64
	workSeqNow atomic.Int64
	workKeys   map[workWho]int64
	// workMerged: the projects merged into another (project_merges), for
	// counts still named by the one merged (work.go mergeWork).
	workMerged map[string]string
}

func OpenStore(path string) (*Store, error) {
	db, err := sqlitedb.Open(path, migrations)
	if err != nil {
		return nil, err
	}
	rdb, err := sqlitedb.OpenReader(path)
	if err != nil {
		db.Close()
		return nil, err
	}
	ckpt, err := sqlitedb.StartCheckpointer(path, db, 200*time.Millisecond, mCheckpoint.Observe)
	if err != nil {
		rdb.Close()
		db.Close()
		return nil, err
	}
	walOnce.Do(func() {
		metrics.Default.GaugeFunc("aide_machine_wal_bytes", func() int64 {
			st, err := os.Stat(path + "-wal")
			if err != nil {
				return 0
			}
			return st.Size()
		})
	})
	st := &Store{db: db, rdb: rdb, ckpt: ckpt}
	if err := st.openWork(); err != nil {
		st.Close()
		return nil, err
	}
	if err := st.nameByFolder(); err != nil {
		st.Close()
		return nil, err
	}
	return st, nil
}

var walOnce sync.Once

var mCheckpoint = metrics.Default.Histogram("aide_machine_wal_checkpoint_seconds")

func (s *Store) Close() error {
	s.ckpt.Close()
	s.rdb.Close()
	return s.db.Close()
}

func (s *Store) Get(key string) ([]byte, error) {
	var v []byte
	err := s.rdb.QueryRow(`SELECT value FROM kv WHERE key=?`, key).Scan(&v)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, nil
	}
	return v, err
}

func (s *Store) Set(key string, v []byte) error {
	_, err := s.db.Exec(`INSERT INTO kv(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value`, key, v)
	return err
}

// Delete removes key (none is no error).
func (s *Store) Delete(key string) error {
	_, err := s.db.Exec(`DELETE FROM kv WHERE key=?`, key)
	return err
}

// deleteIf removes key while it still holds v, so a value set meanwhile stays.
func (s *Store) deleteIf(key string, v []byte) error {
	_, err := s.db.Exec(`DELETE FROM kv WHERE key=? AND value=?`, key, v)
	return err
}

// WithPrefix is every key that starts with prefix, and its value.
func (s *Store) WithPrefix(prefix string) (map[string][]byte, error) {
	rows, err := s.rdb.Query(`SELECT key, value FROM kv WHERE substr(key, 1, length(?)) = ?`, prefix, prefix)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	kv := map[string][]byte{}
	for rows.Next() {
		var k string
		var v []byte
		if err := rows.Scan(&k, &v); err != nil {
			return nil, err
		}
		kv[k] = v
	}
	return kv, rows.Err()
}

func (s *Store) GetProto(key string, m proto.Message) (bool, error) {
	b, err := s.Get(key)
	if err != nil || b == nil {
		return false, err
	}
	return true, proto.Unmarshal(b, m)
}

func (s *Store) SetProto(key string, m proto.Message) error {
	b, err := proto.Marshal(m)
	if err != nil {
		return err
	}
	return s.Set(key, b)
}

type Project struct {
	ID             string
	Path           string
	DefaultBaseRef string
	Workspace      identityv1.Workspace
	Description    string
	// Agents are the coding agents that may work in it; empty: all.
	Agents []string
	// Name is what the owner calls it (SetProjectName); empty: its ID.
	Name string
	// DSHPreset is the DSH permission preset its DSH sessions start with
	// when none is chosen for the session (SetProjectPermission); empty:
	// DSH's own configuration. Antigravity's sessions take it too where
	// Antigravity has a mode of that name.
	DSHPreset string
	// Created is when it was added (Unix seconds): of two projects that are
	// one folder, the older is kept (工单 #297).
	Created int64
}

// InPlace: sessions work directly in the project directory.
func (p *Project) InPlace() bool { return p.Workspace == identityv1.Workspace_WORKSPACE_IN_PLACE }

// AllowsAgent: the coding agent may work in the project.
func (p *Project) AllowsAgent(agent string) bool {
	return len(p.Agents) == 0 || slices.Contains(p.Agents, agent)
}

// The agents column: names joined by commas ("" for all).
func joinAgents(a []string) string { return strings.Join(a, ",") }

func splitAgents(s string) []string {
	if s == "" {
		return nil
	}
	return strings.Split(s, ",")
}

func (s *Store) Projects() ([]Project, error) {
	rows, err := s.rdb.Query(`SELECT project_id, path, default_base_ref, workspace, description, agents, name, dsh_preset, created_at FROM projects ORDER BY project_id`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []Project
	for rows.Next() {
		var p Project
		var agents string
		if err := rows.Scan(&p.ID, &p.Path, &p.DefaultBaseRef, &p.Workspace, &p.Description, &agents, &p.Name, &p.DSHPreset, &p.Created); err != nil {
			return nil, err
		}
		p.Agents = splitAgents(agents)
		out = append(out, p)
	}
	return out, rows.Err()
}

func (s *Store) Project(id string) (*Project, error) {
	p := &Project{}
	var agents string
	err := s.rdb.QueryRow(`SELECT project_id, path, default_base_ref, workspace, description, agents, name, dsh_preset FROM projects WHERE project_id=?`, id).Scan(&p.ID, &p.Path, &p.DefaultBaseRef, &p.Workspace, &p.Description, &agents, &p.Name, &p.DSHPreset)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, nil
	}
	p.Agents = splitAgents(agents)
	return p, err
}

func (s *Store) PutProject(p Project) error {
	// Its name is set when it is added; adding it again keeps the name it has.
	_, err := s.db.Exec(`INSERT INTO projects(project_id,path,default_base_ref,workspace,description,agents,name,created_at) VALUES(?,?,?,?,?,?,?,?)
		ON CONFLICT(project_id) DO UPDATE SET path=excluded.path, default_base_ref=excluded.default_base_ref, workspace=excluded.workspace, description=excluded.description, agents=excluded.agents`,
		p.ID, p.Path, p.DefaultBaseRef, int(p.Workspace), p.Description, joinAgents(p.Agents), p.Name, time.Now().Unix())
	return err
}

// SetProjectName names a project as the owner knows it; false: no such project.
func (s *Store) SetProjectName(id, name string) (bool, error) {
	r, err := s.db.Exec(`UPDATE projects SET name=? WHERE project_id=?`, name, id)
	if err != nil {
		return false, err
	}
	n, err := r.RowsAffected()
	return n > 0, err
}

// SetProjectDSHPreset sets the DSH permission preset a project's DSH
// sessions start with; false: no such project.
func (s *Store) SetProjectDSHPreset(id, preset string) (bool, error) {
	r, err := s.db.Exec(`UPDATE projects SET dsh_preset=? WHERE project_id=?`, preset, id)
	if err != nil {
		return false, err
	}
	n, err := r.RowsAffected()
	return n > 0, err
}

func (s *Store) DeleteProject(id string) error {
	if _, err := s.db.Exec(`DELETE FROM kv WHERE key=?`, projectAutoAllowKey(id)); err != nil {
		return err
	}
	_, err := s.db.Exec(`DELETE FROM projects WHERE project_id=?`, id)
	return err
}

// sessionRow is the persisted part of a session.
type sessionRow struct {
	ID, ProjectID, Agent string
	Status               sessionv1.SessionStatus
	CreatedBy, GrantID   string
	Model, ProviderRef   string
	// Effort, Speed and Mode (ACP agents) are fixed when the session
	// starts, like Model.
	Effort             string
	Speed              identityv1.AgentSpeed
	Mode               string
	BaseCommit, Branch string
	// Worktree is the directory the agent works in: its own worktree, or
	// the project directory itself for an in-place session.
	Worktree  string
	Workspace identityv1.Workspace
	// QuestionTimeout is in seconds; -1: the default, 0: nobody answers.
	QuestionTimeout int
	Pgid            int
	Progress        *sessionv1.SessionProgress
	Error           string
	// PgidStart is when the leader of Pgid, the agent's process group, started
	// (provider.ProcStart; 0: unknown), so that recovery kills only that
	// agent (工单 #239 S-01).
	PgidStart int64
	// Result is the agent's full reply in the last turn that finished.
	Result string
	// Background is the work its agent process leaves running in the
	// background now (工单 #276): while that process runs, never stored.
	Background []string
	// Steer and Queued are the running turn's steer and the messages waiting
	// for the next one (Session.steer, queued_messages; 工单 #302): kept with
	// the live session, never stored here.
	Steer  sessionv1.SteerSupport
	Queued []*sessionv1.QueuedMessage
	// Title is for lists: the one it was started with, else the first line
	// of the starting prompt, until it is renamed or its agent names it
	// (titles.go).
	Title                string
	CreatedAt, UpdatedAt time.Time

	// Conversation is the creator's own conversation, where its news and
	// the session's messages to it go (docs/agent-messages.md §7.3).
	Conversation string

	// AgentModel and AgentEffort are what the agent said it runs with when
	// it last started, as far as it says.
	AgentModel, AgentEffort string

	// Repo is the GitHub repository ("owner/repo") the session was started
	// in, RepoURL what its clone fetches, and RepoBranch the branch its
	// worktree starts from (repo.go); "" for a project's session.
	Repo, RepoURL, RepoBranch string

	// Seen is what the owner has seen of it (MarkSessionSeen). A session
	// from before seen was kept reads as seen up to its turns then.
	Seen *sessionv1.SessionSeen

	// Account is the agent's account it runs with, fixed when it starts
	// (工单 #191): "" the system default.
	Account string

	// meta is auxiliary per-session state persisted in kv ("session_meta/<id>").
	metaLoaded bool
	meta       sessionMeta

	// seenOnly: this write records only what the owner saw, which is not
	// activity: updated_at stays, so lists keep their order (MarkSeen).
	seenOnly bool
}

const sessionCols = `session_id, project_id, agent, status, created_by, grant_id, model, provider_ref, base_commit, branch, worktree, workspace, question_timeout, pgid, progress, error, result, title, created_at, updated_at, effort, speed, conversation, agent_model, agent_effort, repo, repo_url, repo_branch, mode, seen_turns, seen_question, seen_present, account, pgid_start`

type execer interface {
	Exec(query string, args ...any) (sql.Result, error)
}

func putSession(db execer, r *sessionRow) error {
	prog, _ := proto.Marshal(r.Progress)
	if !r.seenOnly {
		r.UpdatedAt = time.Now()
	}
	_, err := db.Exec(`INSERT INTO sessions(`+sessionCols+`) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
		ON CONFLICT(session_id) DO UPDATE SET status=excluded.status, model=excluded.model, provider_ref=excluded.provider_ref,
		base_commit=excluded.base_commit, branch=excluded.branch, worktree=excluded.worktree, pgid=excluded.pgid, pgid_start=excluded.pgid_start,
		progress=excluded.progress, error=excluded.error, result=excluded.result, title=excluded.title, updated_at=excluded.updated_at,
		effort=excluded.effort, speed=excluded.speed, mode=excluded.mode, account=excluded.account,
		agent_model=excluded.agent_model, agent_effort=excluded.agent_effort,
		seen_turns=excluded.seen_turns, seen_question=excluded.seen_question, seen_present=excluded.seen_present`,
		r.ID, r.ProjectID, r.Agent, int(r.Status), r.CreatedBy, r.GrantID, r.Model, r.ProviderRef,
		r.BaseCommit, r.Branch, r.Worktree, int(r.Workspace), r.QuestionTimeout, r.Pgid, prog, r.Error, r.Result, r.Title, r.CreatedAt.Unix(), r.UpdatedAt.Unix(), r.Effort, int(r.Speed), r.Conversation, r.AgentModel, r.AgentEffort, r.Repo, r.RepoURL, r.RepoBranch, r.Mode,
		int64(r.Seen.GetTurns()), r.Seen.GetQuestionId(), r.Seen.GetQuestionPresent(), r.Account, r.PgidStart)
	return err
}

func scanSession(sc interface{ Scan(...any) error }) (*sessionRow, error) {
	r := &sessionRow{Progress: &sessionv1.SessionProgress{}}
	var status, workspace, speed int
	var prog []byte
	var c, u, seenTurns int64
	seen := &sessionv1.SessionSeen{}
	if err := sc.Scan(&r.ID, &r.ProjectID, &r.Agent, &status, &r.CreatedBy, &r.GrantID, &r.Model, &r.ProviderRef,
		&r.BaseCommit, &r.Branch, &r.Worktree, &workspace, &r.QuestionTimeout, &r.Pgid, &prog, &r.Error, &r.Result, &r.Title, &c, &u, &r.Effort, &speed, &r.Conversation, &r.AgentModel, &r.AgentEffort, &r.Repo, &r.RepoURL, &r.RepoBranch, &r.Mode, &seenTurns, &seen.QuestionId, &seen.QuestionPresent, &r.Account, &r.PgidStart); err != nil {
		return nil, err
	}
	r.Status, r.Workspace, r.Speed = sessionv1.SessionStatus(status), identityv1.Workspace(workspace), identityv1.AgentSpeed(speed)
	r.CreatedAt, r.UpdatedAt = time.Unix(c, 0), time.Unix(u, 0)
	proto.Unmarshal(prog, r.Progress)
	if seenTurns < 0 { // stored before seen was kept
		seenTurns = int64(r.Progress.GetTurnCount())
	}
	seen.Turns = uint32(seenTurns)
	r.Seen = seen
	return r, nil
}

func (s *Store) Session(id string) (*sessionRow, error) {
	r, err := scanSession(s.rdb.QueryRow(`SELECT `+sessionCols+` FROM sessions WHERE session_id=?`, id))
	if errors.Is(err, sql.ErrNoRows) {
		return nil, nil
	}
	return r, err
}

func (s *Store) Sessions(where string, args ...any) ([]*sessionRow, error) {
	q := `SELECT ` + sessionCols + ` FROM sessions`
	if where != "" {
		q += ` WHERE ` + where
	}
	rows, err := s.rdb.Query(q+` ORDER BY created_at DESC`, args...)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []*sessionRow
	for rows.Next() {
		r, err := scanSession(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, r)
	}
	return out, rows.Err()
}

// ProviderRefs is the agents' own ids of the stored sessions (an ACP
// agent's session id, a Codex thread...).
// SessionByProviderRef is the session of agent with the agent's own id ref
// (its provider_ref); "" when none.
func (s *Store) SessionByProviderRef(agent, ref string) (string, error) {
	var id string
	err := s.rdb.QueryRow(`SELECT session_id FROM sessions WHERE agent=? AND provider_ref=? ORDER BY created_at DESC LIMIT 1`, agent, ref).Scan(&id)
	if errors.Is(err, sql.ErrNoRows) {
		return "", nil
	}
	return id, err
}

func (s *Store) ProviderRefs() (map[string]bool, error) {
	rows, err := s.rdb.Query(`SELECT provider_ref FROM sessions WHERE provider_ref != ''`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := map[string]bool{}
	for rows.Next() {
		var ref string
		if err := rows.Scan(&ref); err != nil {
			return nil, err
		}
		out[ref] = true
	}
	return out, rows.Err()
}

// DeleteSession removes a session's record, events, turns and idempotency
// keys, and keeps who started it, where and with which agent in
// deleted_sessions (for the watchers that held it). Its work stays counted.
func (s *Store) DeleteSession(r *sessionRow) error {
	tx, err := s.db.Begin()
	if err != nil {
		return err
	}
	defer tx.Rollback()
	if _, err := tx.Exec(`INSERT OR REPLACE INTO deleted_sessions(session_id, project_id, agent, created_by, grant_id, deleted_at) VALUES(?,?,?,?,?,?)`,
		r.ID, r.ProjectID, r.Agent, r.CreatedBy, r.GrantID, time.Now().Unix()); err != nil {
		return err
	}
	for _, table := range []string{"sessions", "session_events", "turns", "idempotency", "tool_outputs", "sent_messages"} {
		if _, err := tx.Exec(`DELETE FROM `+table+` WHERE session_id=?`, r.ID); err != nil {
			return err
		}
	}
	if _, err := tx.Exec(`DELETE FROM kv WHERE key=?`, insightsKey(r.ID)); err != nil {
		return err
	}
	if _, err := tx.Exec(`DELETE FROM kv WHERE key=?`, sessionMetaKey(r.ID)); err != nil {
		return err
	}
	if _, err := tx.Exec(`DELETE FROM kv WHERE key=?`, unsentKey(r.ID)); err != nil {
		return err
	}
	if _, err := tx.Exec(`DELETE FROM kv WHERE key=?`, askedKey(r.ID)); err != nil { // 工单 #239 S-L10
		return err
	}
	if _, err := tx.Exec(`DELETE FROM kv WHERE key=?`, fyiKey(r.ID)); err != nil {
		return err
	}
	if _, err := tx.Exec(`DELETE FROM kv WHERE key=?`, startNotesKey(r.ID)); err != nil {
		return err
	}
	return tx.Commit()
}

// A session's ports (docs/cli.md "Ports for dev servers"): portBlocks
// blocks of portBlock ports from portFirst, that is 20000-26999, above the
// usual development ports (3000, 5173, 8080...) and below every system's
// ephemeral range (Linux 32768+, macOS and Windows 49152+).
const (
	portFirst  = 20000
	portBlock  = 10
	portBlocks = 700
)

var errNoPorts = errors.New("every port block is taken")

// SessionPorts is the first port of the session's block, the one it was
// given before or else the lowest free one, kept until ReleasePorts.
func (s *Store) SessionPorts(id string) (int, error) {
	tx, err := s.db.Begin()
	if err != nil {
		return 0, err
	}
	defer tx.Rollback()
	var base int
	err = tx.QueryRow(`SELECT base FROM session_ports WHERE session_id=?`, id).Scan(&base)
	if err == nil || !errors.Is(err, sql.ErrNoRows) {
		return base, err
	}
	rows, err := tx.Query(`SELECT base FROM session_ports ORDER BY base`)
	if err != nil {
		return 0, err
	}
	base = portFirst
	for rows.Next() {
		var b int
		if err := rows.Scan(&b); err != nil {
			rows.Close()
			return 0, err
		}
		if b != base {
			break
		}
		base += portBlock
	}
	rows.Close()
	if base >= portFirst+portBlock*portBlocks {
		return 0, errNoPorts
	}
	if _, err := tx.Exec(`INSERT INTO session_ports(session_id, base) VALUES(?,?)`, id, base); err != nil {
		return 0, err
	}
	return base, tx.Commit()
}

// ReleasePorts frees the session's port block for another session.
func (s *Store) ReleasePorts(id string) error {
	_, err := s.db.Exec(`DELETE FROM session_ports WHERE session_id=?`, id)
	return err
}

// DeletedSessionsSince is what is kept of the sessions deleted at or after t
// (to the second).
func (s *Store) DeletedSessionsSince(t time.Time) ([]*sessionRow, error) {
	rows, err := s.rdb.Query(`SELECT session_id, project_id, agent, created_by, grant_id FROM deleted_sessions WHERE deleted_at >= ?`, t.Unix())
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []*sessionRow
	for rows.Next() {
		r := &sessionRow{}
		if err := rows.Scan(&r.ID, &r.ProjectID, &r.Agent, &r.CreatedBy, &r.GrantID); err != nil {
			return nil, err
		}
		out = append(out, r)
	}
	return out, rows.Err()
}

// DeletedSessions returns what is kept of the deleted sessions (see DeleteSession).
func (s *Store) DeletedSessions() ([]*sessionRow, error) {
	rows, err := s.rdb.Query(`SELECT session_id, project_id, agent, created_by, grant_id FROM deleted_sessions`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []*sessionRow
	for rows.Next() {
		r := &sessionRow{}
		if err := rows.Scan(&r.ID, &r.ProjectID, &r.Agent, &r.CreatedBy, &r.GrantID); err != nil {
			return nil, err
		}
		out = append(out, r)
	}
	return out, rows.Err()
}

// EachSession calls f with each stored session that matches where (which
// may end with ORDER BY), until f returns false.
func (s *Store) EachSession(where string, args []any, f func(*sessionRow) bool) error {
	rows, err := s.rdb.Query(`SELECT `+sessionCols+` FROM sessions WHERE `+where, args...)
	if err != nil {
		return err
	}
	defer rows.Close()
	for rows.Next() {
		r, err := scanSession(rows)
		if err != nil {
			return err
		}
		if !f(r) {
			break
		}
	}
	return rows.Err()
}

// WriteBatch persists events and the latest version of each session row in
// one transaction.
func (s *Store) WriteBatch(ops []writeOp) error {
	t0 := time.Now()
	tx, err := s.db.Begin()
	if err != nil {
		return err
	}
	mBatchBegin.Since(t0)
	defer tx.Rollback()
	ins, err := tx.Prepare(`INSERT OR REPLACE INTO session_events(session_id, seq, payload) VALUES(?,?,?)`)
	if err != nil {
		return err
	}
	defer ins.Close()
	rows := map[string]*sessionRow{}
	now := time.Now().Unix()
	work := s.workTx(tx)
	for _, op := range ops {
		if op.merge != nil {
			if err := recordMerge(tx, op.merge); err != nil {
				return err
			}
			if err := work.merge(op.merge); err != nil {
				return err
			}
		}
		if op.workTick != 0 {
			if err := work.tick(op.workTick); err != nil {
				return err
			}
		}
		if op.turn != nil {
			if _, err := tx.Exec(`INSERT OR REPLACE INTO turns(session_id, turn, commit_sha) VALUES(?,?,?)`,
				op.turn.sessionID, op.turn.turn, op.turn.commit); err != nil {
				return err
			}
		}
		if op.dropTurns != nil {
			if _, err := tx.Exec(`DELETE FROM turns WHERE session_id=? AND turn>?`, op.dropTurns.sessionID, op.dropTurns.turn); err != nil {
				return err
			}
		}
		if op.idem != nil {
			if _, err := tx.Exec(`INSERT OR REPLACE INTO idempotency(client_id,key,session_id,created_at) VALUES(?,?,?,?)`,
				op.idem.clientID, op.idem.key, op.idem.sessionID, now); err != nil {
				return err
			}
		}
		if op.ev != nil {
			b, err := proto.Marshal(op.ev)
			if err != nil {
				return err
			}
			if _, err := ins.Exec(op.l.id, op.ev.Seq, b); err != nil {
				return err
			}
			if err := work.event(op.l.id, op.who, op.ev); err != nil {
				return err
			}
			if op.output != "" {
				if err := putToolOutput(tx, op.l.id, op.ev.GetToolResult().GetCallId(), op.output); err != nil {
					return err
				}
			}
		}
		if op.row != nil {
			rows[op.row.ID] = op.row
			if err := work.state(op.row); err != nil {
				return err
			}
		}
	}
	for _, r := range rows {
		if err := putSession(tx, r); err != nil {
			return err
		}
	}
	if err := work.finish(); err != nil {
		return err
	}
	t1 := time.Now()
	err = tx.Commit()
	mBatchCommit.Since(t1)
	if err == nil {
		work.done()
	}
	return err
}

func (s *Store) AppendEvent(sessionID string, e *sessionv1.SessionEvent) error {
	b, err := proto.Marshal(e)
	if err != nil {
		return err
	}
	_, err = s.db.Exec(`INSERT INTO session_events(session_id, seq, payload) VALUES(?,?,?)`, sessionID, e.Seq, b)
	return err
}

func (s *Store) Events(sessionID string, afterSeq uint64, limit int) ([]*sessionv1.SessionEvent, error) {
	rows, err := s.rdb.Query(`SELECT payload FROM session_events WHERE session_id=? AND seq>? ORDER BY seq LIMIT ?`, sessionID, afterSeq, limit)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []*sessionv1.SessionEvent
	for rows.Next() {
		var b []byte
		if err := rows.Scan(&b); err != nil {
			return nil, err
		}
		e := &sessionv1.SessionEvent{}
		if err := proto.Unmarshal(b, e); err != nil {
			return nil, err
		}
		out = append(out, e)
	}
	return out, rows.Err()
}

// EventPage returns up to limit events, oldest first: those right after
// afterSeq when it is set, else those right before beforeSeq (0: the
// latest). It also says whether there are more on either side.
func (s *Store) EventPage(sessionID string, afterSeq, beforeSeq uint64, limit int) (evs []*sessionv1.SessionEvent, moreBefore, moreAfter bool, err error) {
	exists := func(cond string, seq uint64) (bool, error) {
		var one int
		err := s.rdb.QueryRow(`SELECT 1 FROM session_events WHERE session_id=? AND `+cond+` LIMIT 1`, sessionID, seq).Scan(&one)
		if errors.Is(err, sql.ErrNoRows) {
			return false, nil
		}
		return err == nil, err
	}
	if afterSeq > 0 {
		if evs, err = s.Events(sessionID, afterSeq, limit+1); err != nil {
			return nil, false, false, err
		}
		if moreAfter = len(evs) > limit; moreAfter {
			evs = evs[:limit]
		}
		moreBefore, err = exists("seq<=?", afterSeq)
		return evs, moreBefore, moreAfter, err
	}
	upper := beforeSeq
	if upper == 0 {
		upper = math.MaxInt64
	}
	rows, err := s.rdb.Query(`SELECT payload FROM session_events WHERE session_id=? AND seq<? ORDER BY seq DESC LIMIT ?`, sessionID, upper, limit+1)
	if err != nil {
		return nil, false, false, err
	}
	defer rows.Close()
	for rows.Next() {
		var b []byte
		if err := rows.Scan(&b); err != nil {
			return nil, false, false, err
		}
		e := &sessionv1.SessionEvent{}
		if err := proto.Unmarshal(b, e); err != nil {
			return nil, false, false, err
		}
		evs = append(evs, e)
	}
	if err := rows.Err(); err != nil {
		return nil, false, false, err
	}
	if moreBefore = len(evs) > limit; moreBefore {
		evs = evs[:limit]
	}
	slices.Reverse(evs)
	if beforeSeq > 0 {
		moreAfter, err = exists("seq>=?", beforeSeq)
	}
	return evs, moreBefore, moreAfter, err
}

func (s *Store) MaxSeq(sessionID string) (uint64, error) {
	var n sql.NullInt64
	err := s.rdb.QueryRow(`SELECT max(seq) FROM session_events WHERE session_id=?`, sessionID).Scan(&n)
	return uint64(n.Int64), err
}

func (s *Store) TurnCommit(sessionID string, turn uint32) (string, error) {
	var c string
	err := s.rdb.QueryRow(`SELECT commit_sha FROM turns WHERE session_id=? AND turn=?`, sessionID, turn).Scan(&c)
	if errors.Is(err, sql.ErrNoRows) {
		return "", nil
	}
	return c, err
}

// TurnCommits is the snapshots recorded for the session's turns, in order.
func (s *Store) TurnCommits(sessionID string) ([]string, error) {
	rows, err := s.rdb.Query(`SELECT commit_sha FROM turns WHERE session_id=? AND commit_sha<>'' ORDER BY turn`, sessionID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []string
	for rows.Next() {
		var c string
		if err := rows.Scan(&c); err != nil {
			return nil, err
		}
		out = append(out, c)
	}
	return out, rows.Err()
}

func (s *Store) Idempotent(clientID, key string) (string, error) {
	var id string
	err := s.rdb.QueryRow(`SELECT session_id FROM idempotency WHERE client_id=? AND key=? AND created_at>?`,
		clientID, key, time.Now().Add(-24*time.Hour).Unix()).Scan(&id)
	if errors.Is(err, sql.ErrNoRows) {
		return "", nil
	}
	return id, err
}

// ReserveSentMessage atomically records a client_message_id for weak-network
// resend deduplication (工单 #115). It returns duplicate=true if the same
// client already delivered this message to the session.
func (s *Store) ReserveSentMessage(clientID, sessionID, clientMsgID string, clientSeq uint64) (bool, error) {
	if clientMsgID == "" {
		return false, nil
	}
	res, err := s.db.Exec(
		`INSERT OR IGNORE INTO sent_messages(client_id, session_id, client_message_id, client_seq, created_at) VALUES(?,?,?,?,?)`,
		clientID, sessionID, clientMsgID, int64(clientSeq), time.Now().UTC().Unix(),
	)
	if err != nil {
		return false, err
	}
	n, err := res.RowsAffected()
	if err != nil {
		return false, err
	}
	return n == 0, nil
}

// ForgetSentMessage removes a reserved client_message_id if delivery failed
// before the session accepted the message, so a later retry can succeed.
func (s *Store) ForgetSentMessage(clientID, sessionID, clientMsgID string) {
	if clientMsgID == "" {
		return
	}
	_, _ = s.db.Exec(
		`DELETE FROM sent_messages WHERE client_id=? AND session_id=? AND client_message_id=?`,
		clientID, sessionID, clientMsgID,
	)
}

// SeeGrantVersion records v and returns the highest version seen.
func (s *Store) SeeGrantVersion(grantID string, v uint64) (uint64, error) {
	if _, err := s.db.Exec(`INSERT INTO grants_seen(grant_id,version) VALUES(?,?)
		ON CONFLICT(grant_id) DO UPDATE SET version=max(version, excluded.version)`, grantID, v); err != nil {
		return 0, err
	}
	var max uint64
	err := s.db.QueryRow(`SELECT version FROM grants_seen WHERE grant_id=?`, grantID).Scan(&max)
	return max, err
}

// putToolOutput keeps a tool's whole output, compressed, beside its event
// (docs/state-sync.md §3.5).
func putToolOutput(tx *sql.Tx, sessionID, callID, output string) error {
	var b bytes.Buffer
	z, _ := flate.NewWriter(&b, flate.DefaultCompression)
	z.Write([]byte(output))
	z.Close()
	_, err := tx.Exec(`INSERT OR REPLACE INTO tool_outputs(session_id, call_id, size, data) VALUES(?,?,?,?)`, sessionID, callID, len(output), b.Bytes())
	return err
}

// ToolOutput is a tool's whole output as kept beside its event, and its
// size, decompressed as it is read; ok is false when none is (its event
// holds it whole).
func (s *Store) ToolOutput(sessionID, callID string) (size uint64, output io.Reader, ok bool, err error) {
	var data []byte
	switch err := s.rdb.QueryRow(`SELECT size, data FROM tool_outputs WHERE session_id=? AND call_id=?`, sessionID, callID).Scan(&size, &data); {
	case errors.Is(err, sql.ErrNoRows):
		return 0, nil, false, nil
	case err != nil:
		return 0, nil, false, err
	}
	return size, flate.NewReader(bytes.NewReader(data)), true, nil
}

// ImportEvents stores events another machine sent of a session (Continue
// On, 工单 #250) under id, numbered as they came.
func (s *Store) ImportEvents(id string, evs []*sessionv1.SessionEvent) error {
	tx, err := s.db.Begin()
	if err != nil {
		return err
	}
	defer tx.Rollback()
	for _, e := range evs {
		b, err := proto.Marshal(e)
		if err != nil {
			return err
		}
		if _, err := tx.Exec(`INSERT OR REPLACE INTO session_events(session_id, seq, payload) VALUES(?,?,?)`, id, e.Seq, b); err != nil {
			return err
		}
	}
	return tx.Commit()
}

// DropEvents forgets what ImportEvents stored of a session never made.
func (s *Store) DropEvents(id string) error {
	_, err := s.db.Exec(`DELETE FROM session_events WHERE session_id=?`, id)
	return err
}

// CountEvents is how many events the session has up to seq.
func (s *Store) CountEvents(id string, upTo uint64) (uint64, error) {
	var n uint64
	err := s.rdb.QueryRow(`SELECT COUNT(*) FROM session_events WHERE session_id=? AND seq<=?`, id, upTo).Scan(&n)
	return n, err
}

// PutTurn records the snapshot commit of a session's turn.
func (s *Store) PutTurn(id string, turn uint32, commit string) error {
	_, err := s.db.Exec(`INSERT OR REPLACE INTO turns(session_id, turn, commit_sha) VALUES(?,?,?)`, id, turn, commit)
	return err
}
