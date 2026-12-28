// Command gostore is aide-machine's Go side of tests/gostore.rs: "write
// <db>" makes a machine database with internal/machine's store, every
// table filled (through the store's own calls where it has them, else
// with the rows its code writes: all 17 of them, turn_usage having gone
// in migration 12); "read <db>" reads one, written by the
// Rust store, back through internal/machine's store and prints what it
// found as JSON.
package main

import (
	"bytes"
	"compress/flate"
	"context"
	"database/sql"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"time"

	"google.golang.org/protobuf/encoding/protojson"
	"google.golang.org/protobuf/proto"
	_ "modernc.org/sqlite"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/internal/provider"
)

// keptOffers is internal/machine's keptOffers (agent_offers/), as its
// JSON is.
type keptOffers struct {
	provider.Offers
	Format int       `json:",omitempty"`
	At     time.Time `json:",omitzero"`
}

const sessionCols = `session_id, project_id, agent, status, created_by, grant_id, model, provider_ref, base_commit, branch, worktree, workspace, question_timeout, pgid, progress, error, result, title, created_at, updated_at, effort, speed, conversation, agent_model, agent_effort, repo, repo_url, repo_branch, mode, seen_turns, seen_question, seen_present, account, pgid_start`

func must(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func main() {
	if len(os.Args) != 3 {
		must(fmt.Errorf("usage: gostore write|read <db>"))
	}
	switch os.Args[1] {
	case "write":
		write(os.Args[2])
	case "read":
		read(os.Args[2])
	default:
		must(fmt.Errorf("unknown command %q", os.Args[1]))
	}
}

func write(path string) {
	st, err := machine.OpenStore(path)
	must(err)
	// kv: a proto, Go's JSON, and plain bytes.
	must(st.SetProto("agent_defaults/deepseek", &identityv1.AgentDefaults{Agent: "deepseek", Model: `["d","pro"]`, Effort: "high", Project: "go-app"}))
	at := time.Date(2026, 3, 4, 8, 0, 0, 5000, time.FixedZone("CST", 8*3600))
	offers, err := json.Marshal(keptOffers{Offers: provider.Offers{
		Models: []provider.Model{{ID: `["d","pro"]`, Name: "Pro <d>", Efforts: []string{"high", "max"}, Source: "d", InputCostPerMillion: 0.25}, {ID: `["d","flash"]`, Name: "Flash"}},
		Modes:  []provider.Mode{{ID: "ask", Name: "Ask"}}, Own: provider.Settings{Model: `["d","pro"]`, Mode: "ask"}}, Format: 4, At: at})
	must(err)
	must(st.Set("agent_offers/deepseek", offers))
	utc, err := json.Marshal(keptOffers{Offers: provider.Offers{
		Models: []provider.Model{{ID: "m&1", Name: "<M>", Efforts: []string{}, ContextWindow: 200000, OutputCostPerMillion: 15}},
		Own:    provider.Settings{Model: "m&1", Effort: "high"}}, Format: 4, At: at.UTC()})
	must(err)
	must(st.Set("agent_offers/claude", utc))
	must(st.SetProto("workspace_roots", &identityv1.SetWorkspaceRoots{Roots: []string{"/srv/code"}}))
	must(st.Set("go-empty", []byte{}))
	// projects.
	must(st.PutProject(machine.Project{ID: "go-app", Path: "/srv/code/app", DefaultBaseRef: "HEAD", Workspace: identityv1.Workspace_WORKSPACE_WORKTREE,
		Description: "the Go app", Agents: []string{"claude", "deepseek"}}))
	must(st.PutProject(machine.Project{ID: "go-old", Path: "/srv/code/old", Workspace: identityv1.Workspace_WORKSPACE_IN_PLACE}))
	_, err = st.SetProjectName("go-app", "应用")
	must(err)
	_, err = st.SetProjectDSHPreset("go-app", "read-only")
	must(err)
	// session_events, turns, sent_messages, grants_seen, session_ports.
	for i, k := range []*sessionv1.SessionEvent{
		{Kind: &sessionv1.SessionEvent_UserMessage{UserMessage: &sessionv1.UserMessage{Text: "hi from Go"}}},
		{Kind: &sessionv1.SessionEvent_ToolResult{ToolResult: &sessionv1.ToolResult{CallId: "go-call", Summary: "first lines"}}},
	} {
		k.Seq = uint64(i + 1)
		must(st.AppendEvent("s_go", k))
	}
	must(st.PutTurn("s_go", 1, "c0ffee"))
	_, err = st.ReserveSentMessage("c_go", "s_go", "m_go", 7)
	must(err)
	_, err = st.SeeGrantVersion("g_go", 4)
	must(err)
	_, err = st.SessionPorts("s_go")
	must(err)
	must(st.Close())

	// The rows the store writes in its batches (writeBatch), as its code
	// writes them.
	db, err := sql.Open("sqlite", path)
	must(err)
	prog, _ := proto.Marshal(&sessionv1.SessionProgress{TurnCount: 3, LastMessageExcerpt: "done", DiffStat: &sessionv1.DiffStat{FilesChanged: 2, Insertions: 5, Deletions: 1},
		Usage: &sessionv1.Usage{InputTokens: 100, OutputTokens: 20, CostUsd: 0.5}})
	row := func(id, title string) []any {
		return []any{id, "go-app", "claude", int(sessionv1.SessionStatus_SESSION_STATUS_IDLE), "c_go", "g_go", "opus", "conv-" + id,
			"base", "aide/" + id, "/wt/" + id, int(identityv1.Workspace_WORKSPACE_WORKTREE), int64(600), int64(4242), prog, "", "the result", title,
			int64(1772582400), int64(1772586000), "high", int(identityv1.AgentSpeed_AGENT_SPEED_UNSPECIFIED), "conv", "claude-opus-5-5", "xhigh",
			"acme/widget", "https://github.com/acme/widget.git", "main", "plan", int64(2), "q_1", 1, "acct-1", int64(99)}
	}
	for _, r := range [][]any{row("s_go", "修复登录"), row("s_gone", "to delete")} {
		_, err = db.Exec(`INSERT INTO sessions(`+sessionCols+`) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`, r...)
		must(err)
	}
	var b bytes.Buffer
	z, _ := flate.NewWriter(&b, flate.DefaultCompression)
	whole := ""
	for i := range 2000 {
		whole += fmt.Sprintf("line %d\n", i)
	}
	z.Write([]byte(whole))
	z.Close()
	for _, q := range []struct {
		sql  string
		args []any
	}{
		{`INSERT INTO tool_outputs(session_id, call_id, size, data) VALUES(?,?,?,?)`, []any{"s_go", "go-call", len(whole), b.Bytes()}},
		{`INSERT INTO idempotency(client_id,key,session_id,created_at) VALUES(?,?,?,?)`, []any{"c_go", "k_go", "s_go", time.Now().Unix()}},
		{`INSERT INTO project_merges(from_id, to_id, merged_at) VALUES(?,?,?)`, []any{"go-merged", "go-app", 1772582400}},
		{`INSERT INTO work_keys(k, client, agent, project_id, seq) VALUES(?,?,?,?,?)`, []any{1, "c_go", "claude", "go-app", 1}},
		{`INSERT INTO work_sessions(n, session_id, k, status, failed, turns, turn_start, turn_k, seq) VALUES(?,?,?,?,?,?,?,?,?)`, []any{1, "s_go", 1, int(sessionv1.SessionStatus_SESSION_STATUS_IDLE), 0, 3, 0, 0, 1}},
		{`INSERT INTO work_quarters(q, k, n) VALUES(?,?,?)`, []any{1968, 1, 1}},
		{`INSERT INTO work_measures(q, k, turns, failed_turns, input_tokens, output_tokens, busy_seconds) VALUES(?,?,?,?,?,?,?)`, []any{1968, 1, 3, 0, 100, 20, 900}},
		{`INSERT INTO work_hours(h, seq) VALUES(?,?)`, []any{492, 1}},
		{`INSERT INTO kv(key, value) VALUES('work_seq', '1') ON CONFLICT(key) DO UPDATE SET value=excluded.value`, nil},
	} {
		_, err = db.Exec(q.sql, q.args...)
		must(err)
	}
	must(db.Close())

	// deleted_sessions, by the store's own DeleteSession.
	st, err = machine.OpenStore(path)
	must(err)
	gone, err := st.Session("s_gone")
	must(err)
	must(st.DeleteSession(gone))
	must(st.Close())
}

func read(path string) {
	st, err := machine.OpenStore(path)
	must(err)
	defer st.Close()
	out := map[string]any{}
	p, err := st.Project("rs-app")
	must(err)
	out["project"] = p
	projects, err := st.Projects()
	must(err)
	out["projects"] = len(projects)
	r, err := st.Session("s_rs")
	must(err)
	if r != nil {
		out["session"] = map[string]any{"title": r.Title, "status": r.Status.String(), "agent": r.Agent, "model": r.Model, "effort": r.Effort,
			"created": r.CreatedAt.Unix(), "turns": r.Progress.GetTurnCount(), "files": r.Progress.GetDiffStat().GetFilesChanged(),
			"seen_turns": r.Seen.GetTurns(), "seen_question": r.Seen.GetQuestionId(), "repo": r.Repo, "account": r.Account, "pgid_start": r.PgidStart,
			"workspace": r.Workspace.String(), "question_timeout": r.QuestionTimeout}
	}
	if g, err := st.Session("s_go"); err == nil {
		out["go_session_left"] = g != nil
	}
	evs, err := st.Events("s_rs", 0, 100)
	must(err)
	var texts []string
	for _, e := range evs {
		texts = append(texts, fmt.Sprintf("%d:%T", e.Seq, e.Kind))
	}
	out["events"] = texts
	size, rd, ok, err := st.ToolOutput("s_rs", "rs-call")
	must(err)
	if ok {
		whole, err := io.ReadAll(rd)
		must(err)
		out["tool_output"] = map[string]any{"size": size, "len": len(whole), "tail": string(whole[len(whole)-10:])}
	}
	commits, err := st.TurnCommits("s_rs")
	must(err)
	out["commits"] = commits
	out["idem"], err = st.Idempotent("c_rs", "k_rs")
	must(err)
	dup, err := st.ReserveSentMessage("c_rs", "s_rs", "m_rs", 1)
	must(err)
	out["sent_duplicate"] = dup
	v, err := st.SeeGrantVersion("g_rs", 1)
	must(err)
	out["grant_version"] = v
	port, err := st.SessionPorts("s_rs")
	must(err)
	out["port"] = port
	into, err := st.MergedInto("rs-merged")
	must(err)
	out["merged_into"] = into
	deleted, err := st.DeletedSessions()
	must(err)
	var ids []string
	for _, d := range deleted {
		ids = append(ids, d.ID)
	}
	out["deleted"] = ids
	// kv: Rust's JSON, as Go reads it.
	var kept keptOffers
	if b, err := st.Get("agent_offers/rs-agent"); err == nil && b != nil {
		must(json.Unmarshal(b, &kept))
		out["offers"] = map[string]any{"models": len(kept.Models), "efforts": kept.Models[0].Efforts, "efforts_nil": kept.Models[1].Efforts == nil,
			"name": kept.Models[0].Name, "cost": kept.Models[0].InputCostPerMillion, "modes": len(kept.Modes), "own_mode": kept.Own.Mode,
			"format": kept.Format, "at": kept.At.UTC().Format(time.RFC3339Nano)}
	}
	d := &identityv1.AgentDefaults{}
	ok, err = st.GetProto("agent_defaults/rs-agent", d)
	must(err)
	out["defaults"] = map[string]any{"ok": ok, "model": d.Model, "speed": d.Speed.String()}
	// Work: the counts Rust wrote, as Go's PullWork gives them.
	w, err := st.PullWork(context.Background(), &machinev1.PullWorkRequest{}, func(string, string) bool { return true })
	must(err)
	wj, err := protojson.Marshal(w)
	must(err)
	out["work"] = json.RawMessage(wj)
	enc := json.NewEncoder(os.Stdout)
	must(enc.Encode(out))
}
