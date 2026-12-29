// Command goagy answers, for aide-agy's tests (tests/goagy.rs), what Go's
// internal/agyignore and internal/agytools give for each case it reads:
// one JSON case a line on stdin, one JSON answer a line on stdout.
package main

import (
	"bufio"
	"context"
	"encoding/json"
	"os"

	"github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/samir2015dzh/aide/internal/agyignore"
	"github.com/samir2015dzh/aide/internal/agytools"
)

type path struct {
	Rel string `json:"rel"`
	Dir bool   `json:"dir"`
}

type kase struct {
	Fn     string `json:"fn"`
	In     string `json:"in"`
	Paths  []path `json:"paths"`
	Max    int    `json:"max"`
	Err    bool   `json:"err"`
	Tool   string `json:"tool"`
	Work   string `json:"work"`
	Proj   string `json:"proj"`
	Verify bool   `json:"verify"`
}

func errText(err error) string {
	if err == nil {
		return ""
	}
	return err.Error()
}

func call(c kase) any {
	var traces []string
	env := agytools.Env{
		WorkDir:     c.Work,
		ProjectDir:  c.Proj,
		AllowVerify: c.Verify,
		OnExplicitIgnore: func(rel, tool string) {
			traces = append(traces, tool+":"+rel)
		},
	}
	ctx := context.Background()
	args := []byte(c.In)
	var out string
	var err error
	switch c.Tool {
	case "batch_search":
		var in agytools.BatchSearchInput
		if err = json.Unmarshal(args, &in); err == nil {
			out, err = agytools.BatchSearch(ctx, env, in)
		}
	case "apply_edits":
		var in agytools.ApplyEditsInput
		if err = json.Unmarshal(args, &in); err == nil {
			out, err = agytools.ApplyEdits(ctx, env, in)
		}
	case "quick_outline":
		var in agytools.QuickOutlineInput
		if err = json.Unmarshal(args, &in); err == nil {
			out, err = agytools.QuickOutline(ctx, env, in)
		}
	}
	return map[string]any{"text": out, "err": errText(err), "traces": traces}
}

// tools lists the tools as an MCP client sees them.
func tools() any {
	ctx := context.Background()
	srv := mcp.NewServer(&mcp.Implementation{Name: "goagy", Version: "1"}, nil)
	agytools.RegisterMCPTools(srv, agytools.Env{})
	t1, t2 := mcp.NewInMemoryTransports()
	ss, err := srv.Connect(ctx, t1, nil)
	if err != nil {
		return map[string]any{"err": err.Error()}
	}
	defer ss.Close()
	cs, err := mcp.NewClient(&mcp.Implementation{Name: "goagy-client", Version: "1"}, nil).Connect(ctx, t2, nil)
	if err != nil {
		return map[string]any{"err": err.Error()}
	}
	defer cs.Close()
	res, err := cs.ListTools(ctx, nil)
	if err != nil {
		return map[string]any{"err": err.Error()}
	}
	return res.Tools
}

func answer(c kase) any {
	switch c.Fn {
	case "ignore":
		rules := agyignore.Parse(c.In)
		out := make([]bool, len(c.Paths))
		for i, p := range c.Paths {
			out[i] = rules.Ignored(p.Rel, p.Dir)
		}
		return map[string]any{"empty": rules.Empty(), "ignored": out}
	case "slim":
		r := agytools.SlimToolOutput(c.In, agytools.SlimOptions{MaxBytes: c.Max, ToolName: c.Tool, IsError: c.Err})
		return map[string]any{"text": r.Text, "slimmed": r.Slimmed, "raw": r.RawBytes, "kept": r.KeptBytes, "noise": r.RemovedNoiseLines}
	case "call":
		return call(c)
	case "tools":
		return tools()
	}
	return map[string]any{"err": "unknown fn " + c.Fn}
}

func main() {
	in := bufio.NewScanner(os.Stdin)
	in.Buffer(make([]byte, 64<<20), 64<<20)
	out := json.NewEncoder(os.Stdout)
	for in.Scan() {
		var c kase
		if err := json.Unmarshal(in.Bytes(), &c); err != nil {
			panic(err)
		}
		if err := out.Encode(answer(c)); err != nil {
			panic(err)
		}
	}
	if err := in.Err(); err != nil {
		panic(err)
	}
}
