package acp

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/provider"
)

func TestAntigravityModelDiscovery(t *testing.T) {
	for _, tc := range []struct{ name, options, models, failure, want string }{
		{"unsupported", "", "small,large", "", "session_required"},
		{"supported", "1", "small,large", "", "known"},
		{"empty", "1", "", "", "known"},
		{"auth", "1", "small", "-32000", "auth_required"},
		{"error", "1", "small", "-32603", "error"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			t.Setenv("GEMINI_HOME", t.TempDir())
			t.Setenv("FAKE_ACP_STATE", t.TempDir())
			t.Setenv("FAKE_ACP_OPTIONS", tc.options)
			t.Setenv("FAKE_ACP_MODELS", tc.models)
			t.Setenv("FAKE_ACP_OPTIONS_ERROR", tc.failure)
			log := filepath.Join(t.TempDir(), "methods")
			t.Setenv("FAKE_ACP_LOG", log)
			p := &Provider{Agent: antigravityAgent("darwin"), Binary: fakeBin}
			if c := p.ModelCatalogs(); len(c) != 1 || c[0].State != "unknown" {
				t.Fatalf("before discovery: %+v", c)
			}
			if i := p.Discover(context.Background()); !i.Available {
				t.Fatal(i)
			}
			cs := p.ModelCatalogs()
			if len(cs) != 1 || cs[0].State != tc.want || cs[0].Scope != "isolated" || cs[0].ObservedAt.IsZero() {
				t.Fatalf("catalogs: %+v", cs)
			}
			c := cs[0]
			if tc.name == "supported" && (len(c.Models) != 2 || c.Models[1].ID != "large" || c.DefaultModel != "small" || c.Source != "acp_options") {
				t.Fatalf("models: %+v", c)
			}
			if tc.name == "empty" && (len(c.Models) != 0 || c.DefaultModel != "") {
				t.Fatalf("empty: %+v", c)
			}
			before, _ := os.ReadFile(log)
			p.ModelCatalogs()
			p.Discover(context.Background())
			after, _ := os.ReadFile(log)
			if string(before) != string(after) {
				t.Fatalf("fresh catalog re-probed: %s", after)
			}
			// Its check's handshake (工单 #176), then its models' own.
			want := "initialize\ninitialize\n"
			if tc.options == "1" {
				want += "session/options\n"
			}
			if string(after) != want {
				t.Fatalf("discovery sent unexpected RPCs: %q", after)
			}
			files, _ := os.ReadDir(os.Getenv("FAKE_ACP_STATE"))
			if len(files) != 0 {
				t.Fatal("model discovery created a session")
			}
		})
	}
}

func TestAntigravityModelTimeout(t *testing.T) {
	t.Setenv("GEMINI_HOME", t.TempDir())
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("FAKE_ACP_OPTIONS", "1")
	t.Setenv("FAKE_ACP_OPTIONS_ERROR", "wait")
	p := &Provider{Agent: antigravityAgent("darwin"), Binary: fakeBin}
	ctx, cancel := context.WithTimeout(context.Background(), 200*time.Millisecond)
	defer cancel()
	p.discoverModels(ctx, fakeBin, nil, os.Environ())
	if cs := p.ModelCatalogs(); len(cs) != 1 || cs[0].State != "timeout" {
		t.Fatalf("timeout: %+v", cs)
	}
}

func TestAntigravitySessionModelCatalog(t *testing.T) {
	t.Setenv("GEMINI_HOME", t.TempDir())
	f := newFixture(t, "FAKE_ACP_CONFIG=1", "FAKE_ACP_MODELS=small,large")
	f.p.Agent = antigravityAgent("darwin")
	s, err := f.start("say ok", "", "large")
	if err != nil {
		t.Fatal(err)
	}
	evs, _ := collect(t, s)
	ref := of(evs, provider.EventRef)[0].Ref
	catalog := func() provider.ModelCatalog {
		t.Helper()
		cs := f.p.ModelCatalogs()
		if len(cs) != 1 {
			t.Fatalf("catalogs: %+v", cs)
		}
		return cs[0]
	}
	if c := catalog(); c.DefaultModel != "small" || c.CurrentModel != "large" || len(c.Models) != 2 {
		t.Fatalf("override replaced default: %+v", c)
	}
	options := `[{"id":"model","category":"model","type":"select","currentValue":"next","options":[{"value":"next","name":"Next"}]}]`
	if err := s.Send(context.Background(), provider.Input{Text: "model-options " + options + "\nsay changed"}); err != nil {
		t.Fatal(err)
	}
	collect(t, s)
	if c := catalog(); c.DefaultModel != "small" || c.CurrentModel != "next" || len(c.Models) != 1 || c.Models[0].Name != "Next" || c.Source != "acp_update" {
		t.Fatalf("update: %+v", c)
	}
	s.Close()
	// A resumed session's selected model does not become a new-session default.
	f.p = &Provider{Agent: antigravityAgent("darwin"), Binary: fakeBin}
	s, err = f.start("say resumed", ref, "")
	if err != nil {
		t.Fatal(err)
	}
	collect(t, s)
	if c := catalog(); c.DefaultModel != "" || c.CurrentModel != "small" {
		t.Fatalf("resume inferred default: %+v", c)
	}
}

func TestAntigravityCatalogExpiryAndIsolation(t *testing.T) {
	home := t.TempDir()
	t.Setenv("GEMINI_HOME", home)
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("FAKE_ACP_OPTIONS", "1")
	t.Setenv("FAKE_ACP_MODELS", "small")
	p := &Provider{Agent: antigravityAgent("darwin"), Binary: fakeBin}
	p.Discover(context.Background())
	key := modelContext(fakeBin, os.Environ())
	initial, _ := json.Marshal(map[string]any{"configOptions": []any{map[string]any{"id": "model", "type": "select", "currentValue": "project-only", "options": []any{map[string]any{"value": "project-only"}}}}})
	p.observeModels(key, "one/session-a", "acp_session", initial, true)
	p.observeModels(key, "two/session-b", "acp_session", paramsForOptions(json.RawMessage(`[]`)), true)
	cs := p.ModelCatalogs()
	if len(cs) != 3 || cs[1].DefaultModel != "project-only" || cs[2].DefaultModel != "" || cs[2].State != "unknown" {
		t.Fatalf("scopes mixed: %+v", cs)
	}
	// Returned data cannot mutate the cache.
	cs[0].Models[0].ID = "mutated"
	if p.ModelCatalogs()[0].Models[0].ID != "small" {
		t.Fatal("catalog aliases cache")
	}
	p.modelsMu.Lock()
	v := p.catalogs[key+":isolated"]
	v.value.ExpiresAt = time.Now().Add(-time.Second)
	v.checked = time.Now().Add(-modelCatalogTTL)
	p.catalogs[key+":isolated"] = v
	p.modelsMu.Unlock()
	t.Setenv("FAKE_ACP_OPTIONS_ERROR", "-32603")
	// Past its TTL a passive check still starts nothing (工单 #112); only one on purpose asks again.
	before, _ := json.Marshal(p.ModelCatalogs())
	p.Discover(context.Background())
	if after, _ := json.Marshal(p.ModelCatalogs()); string(after) != string(before) {
		t.Fatalf("a passive check re-probed: %s", after)
	}
	p.Discover(provider.OnPurpose(context.Background()))
	for range 2 { // Repeated failures must not erase the last observation.
		p.saveCatalog(key, provider.ModelCatalog{Scope: "isolated", State: "error"})
	}
	c := p.ModelCatalogs()[0]
	if c.State != "error" || len(c.Models) != 1 || c.Models[0].ID != "small" || time.Now().Before(c.ExpiresAt) {
		t.Fatalf("expired observation: %+v", c)
	}
	t.Setenv("GEMINI_HOME", t.TempDir())
	if cs := p.ModelCatalogs(); len(cs) != 1 || cs[0].State != "unknown" || len(cs[0].Models) != 0 {
		t.Fatalf("auth contexts mixed: %+v", cs)
	}
	t.Setenv("GEMINI_HOME", home)
	p.Binary = filepath.Join(t.TempDir(), "different-runtime")
	if cs := p.ModelCatalogs(); len(cs) != 1 || cs[0].State != "unknown" {
		t.Fatalf("runtimes mixed: %+v", cs)
	}
}

func TestAntigravityModelResponseOrdering(t *testing.T) {
	t.Setenv("GEMINI_HOME", t.TempDir())
	options := `[{"id":"model","type":"select","currentValue":"newer","options":[{"value":"newer"}]}]`
	f := newFixture(t, "FAKE_ACP_CONFIG=1", "FAKE_ACP_MODELS=small,large", "FAKE_ACP_EAGER_UPDATE="+options)
	f.p.Agent = antigravityAgent("darwin")
	s, err := f.start("say ok", "", "large")
	if err != nil {
		t.Fatal(err)
	}
	collect(t, s)
	if cs := f.p.ModelCatalogs(); len(cs) != 1 || cs[0].CurrentModel != "newer" || cs[0].DefaultModel != "small" {
		t.Fatalf("setter response overwrote the following notification: %+v", cs)
	}
}

func TestModelOptionsStates(t *testing.T) {
	for _, tc := range []struct {
		data, state string
		count       int
	}{
		{`{}`, "unknown", 0},
		{`{"configOptions":[]}`, "unknown", 0},
		{`{"configOptions":[{"id":"model","type":"select","currentValue":"","options":[]}]}`, "known", 0},
		{`{"configOptions":[{"id":"model","type":"select","currentValue":"x"}]}`, "error", 0},
		{`{"configOptions":[{"id":"other","type":"boolean","currentValue":true},{"id":"llm","category":"model","type":"select","currentValue":"x","options":[{"group":"g","options":[{"value":"x"},{"value":"x"}]}]}]}`, "known", 1},
		{`{"configOptions":[{"id":"model","type":"boolean","currentValue":true}]}`, "error", 0},
		{`invalid`, "error", 0},
	} {
		models, _, state := modelOptions(json.RawMessage(tc.data))
		if state != tc.state || len(models) != tc.count {
			t.Fatalf("%s: %s %+v", tc.data, state, models)
		}
	}
	if strings.Contains(modelContext(fakeBin, []string{"GEMINI_HOME=/private/path"}), "/private/path") {
		t.Fatal("context exposes configuration path")
	}
}

// 工单 #197: Antigravity names a family of thinking-level variants as one model, with a thought_level option for the
// session's model only; each family's levels are read from the flat list of variants beside them (its superseded
// models field), as its server groups them, so a model other than the default has its efforts too.
func TestAntigravityModelLevels(t *testing.T) {
	data := json.RawMessage(`{
		"configOptions":[
			{"id":"model","category":"model","type":"select","currentValue":"gemini-3.5-flash","options":[
				{"value":"gemini-3.5-flash","name":"Gemini 3.5 Flash"},
				{"value":"gemini-4-carbon","name":"Gemini 4 Carbon"},
				{"value":"claude-sonnet-4-6","name":"Claude Sonnet 4.6"},
				{"value":"gpt-oss-120b-medium","name":"GPT-OSS 120B (Medium)"}]},
			{"id":"thinking_level","category":"thought_level","type":"select","currentValue":"high","options":[
				{"value":"low","name":"Low"},{"value":"medium","name":"Medium"},{"value":"high","name":"High"}]},
			{"id":"mode","category":"mode","type":"select","currentValue":"default","options":[{"value":"default","name":"Default"}]}],
		"models":{"currentModelId":"gemini-3-flash-agent","availableModels":[
			{"modelId":"gemini-3-flash-agent"},{"modelId":"gemini-3.5-flash-low"},{"modelId":"gemini-3.5-flash-extra-low"},
			{"modelId":"gemini-4-carbon-xhigh"},{"modelId":"gemini-4-carbon-high"},{"modelId":"gemini-4-carbon-low"},{"modelId":"gemini-4-carbon-medium"},
			{"modelId":"claude-sonnet-4-6"},
			{"modelId":"gpt-oss-120b-medium"}]}}`)
	models, current, state := modelOptions(data)
	if state != "known" || current != "gemini-3.5-flash" {
		t.Fatalf("%s %s", state, current)
	}
	efforts := map[string][]string{}
	for _, m := range models {
		efforts[m.ID] = m.Efforts
	}
	want := map[string][]string{
		"gemini-3.5-flash":    {"low", "medium", "high"},          // the session's model: its option's
		"gemini-4-carbon":     {"low", "medium", "high", "xhigh"}, // another family: from its variants, least first
		"claude-sonnet-4-6":   nil,                                // no levels
		"gpt-oss-120b-medium": nil,                                // one variant only, and itself a model: none to choose
	}
	for id, w := range want {
		if strings.Join(efforts[id], ",") != strings.Join(w, ",") {
			t.Fatalf("%s: %v, want %v", id, efforts[id], w)
		}
	}

	// An update (a config_option_update: configOptions alone) says the levels of the session's model only; the
	// others' known before stay.
	p := &Provider{Agent: antigravityAgent("darwin"), Binary: fakeBin}
	p.observeModels("k", "workspace", "acp_session", data, true)
	p.observeModels("k", "workspace", "acp_session", json.RawMessage(`{"configOptions":[
		{"id":"model","category":"model","type":"select","currentValue":"gemini-4-carbon","options":[
			{"value":"gemini-3.5-flash"},{"value":"gemini-4-carbon"},{"value":"claude-sonnet-4-6"}]},
		{"id":"thinking_level","category":"thought_level","type":"select","currentValue":"medium","options":[
			{"value":"low"},{"value":"medium"},{"value":"high"},{"value":"xhigh"}]}]}`), false)
	c := p.catalogs["k:workspace"].value
	got := map[string]string{}
	for _, m := range c.Models {
		got[m.ID] = strings.Join(m.Efforts, ",")
	}
	if got["gemini-3.5-flash"] != "low,medium,high" || got["gemini-4-carbon"] != "low,medium,high,xhigh" || got["claude-sonnet-4-6"] != "" {
		t.Fatalf("after an update: %v", got)
	}
}

func TestAntigravityModelEnrichment(t *testing.T) {
	data := json.RawMessage(`{"configOptions":[{"id":"model","category":"model","type":"select","currentValue":"gemini-4-carbon","options":[
		{"value":"gemini-4-carbon","name":"Gemini 4 Carbon"},
		{"value":"gemini-4-argon","name":"Gemini 4 Argon"},
		{"value":"gemini-4-neon","name":"Gemini 4 Neon"},
		{"value":"gemini-4-hydrogen","name":"Gemini 4 Hydrogen"},
		{"value":"gemini-custom-exp","name":"Gemini Custom"},
		{"value":"claude-opus-5-5","name":"Claude Opus 5.5"},
		{"value":"claude-sonnet-5-5","name":"Claude Sonnet 5.5"},
		{"value":"claude-custom-exp","name":"Claude Custom"},
		{"value":"other-model","name":"Other"}
	]}]}`)
	models, _, state := modelOptions(data)
	if state != "known" || len(models) != 9 {
		t.Fatalf("state=%s len=%d", state, len(models))
	}
	byID := map[string]provider.Model{}
	for _, m := range models {
		byID[m.ID] = m
	}
	check := func(id string, ctxWin uint32, inCost, outCost float64) {
		t.Helper()
		m := byID[id]
		if m.ContextWindow != ctxWin || m.InputCostPerMillion != inCost || m.OutputCostPerMillion != outCost {
			t.Fatalf("%s: got ctx=%d in=%v out=%v, want ctx=%d in=%v out=%v",
				id, m.ContextWindow, m.InputCostPerMillion, m.OutputCostPerMillion, ctxWin, inCost, outCost)
		}
	}
	check("gemini-4-carbon", 1_048_576, 2, 10)
	check("gemini-4-argon", 1_048_576, 2, 10)
	check("gemini-4-neon", 1_048_576, 3, 15)
	check("gemini-4-hydrogen", 1_048_576, 1.5, 7.5)
	check("gemini-custom-exp", 1_048_576, 0, 0)
	check("claude-opus-5-5", 200_000, 4, 20)
	check("claude-sonnet-5-5", 200_000, 2, 10)
	check("claude-custom-exp", 200_000, 0, 0)
	check("other-model", 0, 0, 0)

	// Existing non-zero fields are never overwritten.
	preset := provider.Model{ID: "gemini-4-carbon", ContextWindow: 500_000, InputCostPerMillion: 9, OutputCostPerMillion: 99}
	EnrichAntigravityModel(&preset)
	if preset.ContextWindow != 500_000 || preset.InputCostPerMillion != 9 || preset.OutputCostPerMillion != 99 {
		t.Fatalf("overwrote non-zero values: %+v", preset)
	}
}
