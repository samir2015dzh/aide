// Command goagyapp answers, for aide-agy's tests (tests/goagyapp.rs), what
// Go's internal/agyapp gives for each case it reads: one JSON case a line on
// stdin, one JSON answer a line on stdout, messages as deterministic proto
// bytes in hex.
package main

import (
	"bufio"
	"encoding/hex"
	"encoding/json"
	"os"
	"time"

	"google.golang.org/protobuf/proto"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/agyapp"
)

type kase struct {
	Op      string   `json:"op"`
	Folder  string   `json:"folder"`
	Folders []string `json:"folders"`
	ID      string   `json:"id"`
	Now     int64    `json:"now"`
	Query   string   `json:"query"`
	Scope   string   `json:"scope"`
	Limit   int      `json:"limit"`
	Exclude []string `json:"exclude"`
	Session string   `json:"session"`
	Events  []string `json:"events"`
	Model   string   `json:"model"`
	Ref     string   `json:"ref"`
	Auto    bool     `json:"auto"`
	Tokens  []uint64 `json:"tokens"`
	Env     []string `json:"env"`
}

type answer struct {
	Err       string   `json:"err,omitempty"`
	Session   string   `json:"session,omitempty"`
	Events    []string `json:"events,omitempty"`
	Stats     string   `json:"stats,omitempty"`
	Sessions  []string `json:"sessions,omitempty"`
	Hits      []string `json:"hits,omitempty"`
	Texts     []string `json:"texts,omitempty"`
	Cost      float64  `json:"cost"`
	OK        bool     `json:"ok"`
	Window    uint64   `json:"window"`
	FolderFor string   `json:"folderFor,omitempty"`
}

func b64(m proto.Message) string {
	b, err := proto.MarshalOptions{Deterministic: true}.Marshal(m)
	if err != nil {
		panic(err)
	}
	return hex.EncodeToString(b)
}

func all[M proto.Message](ms []M) []string {
	out := make([]string, 0, len(ms))
	for _, m := range ms {
		out = append(out, b64(m))
	}
	return out
}

func unb64(s string, m proto.Message) {
	b, err := hex.DecodeString(s)
	if err == nil {
		err = proto.Unmarshal(b, m)
	}
	if err != nil {
		panic(err)
	}
}

func run(k kase) answer {
	var a answer
	now := time.Unix(0, k.Now)
	switch k.Op {
	case "list":
		a.Sessions = all(agyapp.List(k.Folder))
	case "listFolders":
		a.Sessions = all(agyapp.ListFolders(k.Folders))
	case "read", "readFolders":
		sess, evs, st, err := agyapp.ReadDetailed(k.Folder, k.ID, now)
		if k.Op == "readFolders" {
			sess, evs, st, err = agyapp.ReadFolders(k.Folders, k.ID, now)
		}
		if err != nil {
			a.Err = err.Error()
			break
		}
		a.Session, a.Events, a.Stats = b64(sess), all(evs), b64(st)
	case "search":
		ex := map[string]bool{}
		for _, id := range k.Exclude {
			ex[id] = true
		}
		a.Hits = all(agyapp.SearchArchive(k.Folders, k.Query, k.Scope, k.Limit, ex))
	case "searchEvents":
		s := &sessionv1.Session{}
		unb64(k.Session, s)
		a.Hits = all(agyapp.SearchSessionEvents(s, events(k.Events), k.Query, k.Scope, k.Limit))
	case "stats":
		a.Stats = b64(agyapp.ComputeStatsFromEvents(k.ID, k.Model, events(k.Events), k.Folders, k.Ref, k.Auto, now))
	case "artifacts":
		t, p, w := agyapp.ReadBrainArtifacts(k.Folder, k.ID)
		a.Texts = []string{t, p, w}
	case "cost":
		a.Cost, a.OK = agyapp.EstimateReferenceCost(k.Model, k.Tokens[0], k.Tokens[1], k.Tokens[2], k.Tokens[3])
		a.Window = agyapp.EstimateModelContextWindow(k.Model)
	case "folders":
		a.Texts = agyapp.FoldersFor(k.Env)
		a.FolderFor = agyapp.FolderFor(k.Env)
	default:
		a.Err = "unknown op " + k.Op
	}
	return a
}

func events(in []string) []*sessionv1.SessionEvent {
	out := make([]*sessionv1.SessionEvent, 0, len(in))
	for _, s := range in {
		ev := &sessionv1.SessionEvent{}
		unb64(s, ev)
		out = append(out, ev)
	}
	return out
}

func main() {
	in := bufio.NewScanner(os.Stdin)
	in.Buffer(make([]byte, 1<<20), 64<<20)
	out := json.NewEncoder(os.Stdout)
	for in.Scan() {
		var k kase
		if err := json.Unmarshal(in.Bytes(), &k); err != nil {
			panic(err)
		}
		if err := out.Encode(run(k)); err != nil {
			panic(err)
		}
	}
}
