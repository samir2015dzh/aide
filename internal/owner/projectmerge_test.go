package owner

import (
	"context"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/local/v1/localv1connect"
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/internal/provider"
)

// TestLocalAPIOneFolderOneProject (工单 #297), as an owner device and as a
// machine alone: a folder added for one agent, then for another under
// another id, is one project for both, and AddProject says which; two
// projects made one folder are listed as such, and MergeProjects folds them.
func TestLocalAPIOneFolderOneProject(t *testing.T) {
	for _, only := range []bool{false, true} {
		t.Run(map[bool]string{false: "owner", true: "machine-only"}[only], func(t *testing.T) {
			lim := machine.DefaultLimits()
			lim.IdleProcessTTL = time.Hour
			m, err := machine.Open(machine.Config{DataDir: t.TempDir(), Limits: lim, Providers: map[string]provider.Provider{"codex": &probeCounterProvider{}}})
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = m.Close() })
			dev, err := Open(Config{DataDir: t.TempDir()})
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(dev.Close)
			o := dev.owner()
			if only {
				if err := o.st.set(kMachineOnly, []byte("1")); err != nil {
					t.Fatal(err)
				}
			} else {
				o.mu.Lock()
				o.ownerID = "ow_test_owner"
				o.mu.Unlock()
				ctx, cancel := context.WithCancel(context.Background())
				t.Cleanup(cancel)
				settled := make(chan struct{})
				close(settled)
				o.rep.mu.Lock()
				o.rep.src = &sources{ctx: ctx, cancel: cancel, who: "ow_test_owner", settled: settled, isSettled: true, listed: settled,
					feeds: map[string]*feed{}, rewatch: make(chan chan struct{})}
				o.rep.mu.Unlock()
			}
			o.mu.Lock()
			o.localMachine = m
			o.mu.Unlock()
			srv := httptest.NewServer(dev.LocalHandler())
			t.Cleanup(srv.Close)
			cli := localv1connect.NewLocalServiceClient(srv.Client(), srv.URL)
			exerciseOneFolderOneProject(t, cli, m.Local().MachineID())
		})
	}
}

func exerciseOneFolderOneProject(t *testing.T, cli localv1connect.LocalServiceClient, machineID string) {
	ctx := context.Background()
	dir, other := t.TempDir(), t.TempDir()
	add := func(id, path, agent string) string {
		t.Helper()
		res, err := cli.AddProject(ctx, &localv1.AddProjectRequest{MachineId: machineID, ProjectId: id, Path: path, Agents: []string{agent}})
		if err != nil {
			t.Fatal(err)
		}
		return res.ProjectId
	}
	list := func() map[string]*localv1.Project {
		t.Helper()
		res, err := cli.ListProjects(ctx, &localv1.ListProjectsRequest{MachineId: machineID})
		if err != nil {
			t.Fatal(err)
		}
		out := map[string]*localv1.Project{}
		for _, p := range res.Projects {
			out[p.ProjectId] = p
		}
		return out
	}
	if id := add("acme", dir, "claude"); id != "acme" {
		t.Fatalf("added as %q", id)
	}
	if id := add("acme-2", dir+"/", "codex"); id != "acme" {
		t.Fatalf("added again as %q", id)
	}
	// The machine keeps the folder resolved (symlinks, Windows short names):
	// a path that reads otherwise is still the one folder.
	link := filepath.Join(t.TempDir(), "link")
	if os.Symlink(dir, link) == nil {
		if id := add("acme-3", link, "codex"); id != "acme" {
			t.Fatalf("added by a link as %q", id)
		}
	}
	ps := list()
	if len(ps) != 1 || !slices.Equal(ps["acme"].Agents, []string{"claude", "codex"}) {
		t.Fatalf("projects: %v", ps)
	}

	// Made one folder the way a machine before #297 could: another project moved there.
	add("other", other, "codex")
	if id := add("other", dir, "codex"); id != "acme" {
		t.Fatalf("moved as %q", id)
	}
	if ps := list(); ps["other"].GetDuplicateOf() != "acme" || ps["acme"].DuplicateOf != "" {
		t.Fatalf("duplicates: %v", ps)
	}
	if _, err := cli.MergeProjects(ctx, &localv1.MergeProjectsRequest{MachineId: machineID, KeepProjectId: "acme"}); err == nil {
		t.Fatal("merged nothing")
	}
	if _, err := cli.MergeProjects(ctx, &localv1.MergeProjectsRequest{MachineId: machineID, KeepProjectId: "acme", DropProjectIds: []string{"other"}}); err != nil {
		t.Fatal(err)
	}
	if ps := list(); len(ps) != 1 || ps["acme"] == nil {
		t.Fatalf("merged: %v", ps)
	}
}
