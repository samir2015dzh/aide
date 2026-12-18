package owner

import (
	"slices"
	"testing"
)

// TestRepointedIDs (工单 #298): a grant's project ids after a merge on
// work-mac of acme-2 into acme. Project ids are one list for all the
// machines a grant may use, so the kept id is added only when no other of
// them has a project by that id, and a merged id is taken out only when no
// other of them still has it.
func TestRepointedIDs(t *testing.T) {
	others := map[string]map[string]bool{
		"build-box": {"acme-2": true, "tools": true},
		"lab-pc":    {"acme": true},
	}
	for _, c := range []struct {
		name          string
		ids, machines []string
		away          map[string]bool
		want          []string
		clash, unsure bool
	}{
		{name: "this machine only", ids: []string{"acme-2", "tools"}, machines: []string{"work-mac"}, want: []string{"tools", "acme"}},
		{name: "kept already", ids: []string{"acme", "acme-2"}, machines: []string{"work-mac"}, want: []string{"acme"}},
		{name: "another machine still has the old id", ids: []string{"acme-2"}, machines: []string{"work-mac", "build-box"}, want: []string{"acme-2", "acme"}},
		{name: "another machine has the kept id", ids: []string{"acme-2"}, machines: []string{"*"}, want: []string{"acme-2"}, clash: true},
		{name: "a machine it may use is away", ids: []string{"acme-2"}, machines: []string{"work-mac", "old-laptop"}, away: map[string]bool{"old-laptop": true},
			want: []string{"acme-2"}, unsure: true},
		{name: "a machine it may not use is away", ids: []string{"acme-2"}, machines: []string{"work-mac"}, away: map[string]bool{"old-laptop": true}, want: []string{"acme"}},
		{name: "several merged", ids: []string{"acme-2", "acme-3"}, machines: []string{"work-mac"}, want: []string{"acme"}},
	} {
		t.Run(c.name, func(t *testing.T) {
			ids := slices.Clone(c.ids)
			got, clash, unsure := repointedIDs(ids, c.machines, "work-mac", "acme", []string{"acme-2", "acme-3"}, others, c.away)
			if !slices.Equal(got, c.want) || clash != c.clash || unsure != c.unsure {
				t.Fatalf("got %v clash=%v unsure=%v, want %v clash=%v unsure=%v", got, clash, unsure, c.want, c.clash, c.unsure)
			}
			if !slices.Equal(ids, c.ids) {
				t.Fatalf("changed the grant's own list: %v", ids)
			}
		})
	}
}
