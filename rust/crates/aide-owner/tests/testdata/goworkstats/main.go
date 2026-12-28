// Command goworkstats answers, for aide-owner's tests (tests/workstats.rs),
// what Go's internal/workstats makes of a range and a database: one JSON
// case a line on stdin, one JSON answer a line on stdout.
//
// Cases ({"op": ...}):
//
//   - buckets {tz, first_day, days, hourly}: workstats.Buckets, as
//     {buckets: [[from, to]...], whole: [from, to]}, or {err}.
//   - count {db, with_machine, buckets, whole}: workstats.Count over the
//     database at db (an owner.db with the work tables), as {sessions,
//     turns}: rows [bucket, m, k, sessions, done, turns, failed_turns,
//     input_tokens, output_tokens, busy_seconds], or {err}.
package main

import (
	"bufio"
	"context"
	"database/sql"
	"encoding/json"
	"os"

	_ "modernc.org/sqlite"

	"github.com/samir2015dzh/aide/internal/workstats"
)

type request struct {
	Op          string     `json:"op"`
	TZ          string     `json:"tz"`
	FirstDay    string     `json:"first_day"`
	Days        int        `json:"days"`
	Hourly      bool       `json:"hourly"`
	DB          string     `json:"db"`
	WithMachine bool       `json:"with_machine"`
	Buckets     [][2]int64 `json:"buckets"`
	Whole       [2]int64   `json:"whole"`
}

func rows(rs []workstats.Row) [][10]int64 {
	out := [][10]int64{}
	for _, r := range rs {
		out = append(out, [10]int64{int64(r.Bucket), r.M, r.K, int64(r.Sessions), int64(r.Done),
			int64(r.Turns), int64(r.FailedTurns), int64(r.InputTokens), int64(r.OutputTokens), int64(r.BusySeconds)})
	}
	return out
}

func answer(req request) any {
	switch req.Op {
	case "buckets":
		bs, whole, err := workstats.Buckets(req.TZ, req.FirstDay, req.Days, req.Hourly)
		if err != nil {
			return map[string]string{"err": err.Error()}
		}
		out := [][2]int64{}
		for _, b := range bs {
			out = append(out, [2]int64{b.From, b.To})
		}
		return map[string]any{"buckets": out, "whole": [2]int64{whole.From, whole.To}}
	case "count":
		db, err := sql.Open("sqlite", req.DB)
		if err != nil {
			return map[string]string{"err": err.Error()}
		}
		defer db.Close()
		var bs []workstats.Bound
		for _, b := range req.Buckets {
			bs = append(bs, workstats.Bound{From: b[0], To: b[1]})
		}
		sessions, turns, err := workstats.Count(context.Background(), db, req.WithMachine, bs, workstats.Bound{From: req.Whole[0], To: req.Whole[1]})
		if err != nil {
			return map[string]string{"err": err.Error()}
		}
		return map[string]any{"sessions": rows(sessions), "turns": rows(turns)}
	}
	return map[string]string{"err": "unknown op " + req.Op}
}

func main() {
	in := bufio.NewScanner(os.Stdin)
	in.Buffer(make([]byte, 1<<20), 1<<24)
	enc := json.NewEncoder(os.Stdout)
	for in.Scan() {
		var req request
		if err := json.Unmarshal(in.Bytes(), &req); err != nil {
			enc.Encode(map[string]string{"err": err.Error()})
			continue
		}
		enc.Encode(answer(req))
	}
}
