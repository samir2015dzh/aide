package acp

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/samir2015dzh/aide/internal/provider"
)

const modelCatalogTTL = 5 * time.Minute

type cachedCatalog struct {
	context string
	value   provider.ModelCatalog
	known   bool
	checked time.Time
}

func modelHash(s string) string {
	h := sha256.Sum256([]byte(s))
	return hex.EncodeToString(h[:8])
}

// Never inspect credentials or private caches. Scope by runtime installation
// and non-secret routing configuration. An account changed outside Aide in
// the same configuration directory cannot be detected here; these are dated
// observations, never an account-validity claim, and never persisted to disk.
func modelContext(bin string, env []string) string {
	if env == nil {
		env = os.Environ()
	}
	home, _ := os.UserHomeDir()
	values := map[string]string{"HOME": home}
	for _, e := range env {
		for _, k := range []string{"HOME", "GEMINI_HOME", "GOOGLE_CLOUD_PROJECT", "GOOGLE_CLOUD_LOCATION", "CLOUDSDK_CONFIG"} {
			if v, ok := strings.CutPrefix(e, k+"="); ok {
				values[k] = v
			}
		}
	}
	stamp := bin
	if st, err := os.Stat(bin); err == nil {
		stamp += ":" + strconv.FormatInt(st.Size(), 10) + ":" + strconv.FormatInt(st.ModTime().UnixNano(), 10)
	}
	b, _ := json.Marshal(values)
	return modelHash(stamp + string(b))
}

// ScopedModels: antigravity's sessions' choices are scoped observations
// (docs/antigravity.md), not the machine's offers for it.
func (p *Provider) ScopedModels() bool { return p.Name() == "antigravity" }

// ModelCatalogs reads context metadata and memory, never starting an ACP
// process. Keep workspace observations separate, including defaults.
func (p *Provider) ModelCatalogs() []provider.ModelCatalog {
	if p.Name() != "antigravity" {
		return nil
	}
	key := modelContext(p.binary(), p.probeEnv()) // the account in use's alone (工单 #191)
	p.modelsMu.Lock()
	defer p.modelsMu.Unlock()
	var out []provider.ModelCatalog
	for _, c := range p.catalogs {
		if c.context == key {
			v := c.value
			v.Models = slices.Clone(v.Models)
			out = append(out, v)
		}
	}
	if len(out) == 0 {
		out = append(out, provider.ModelCatalog{Scope: "isolated", State: "unknown"})
	}
	slices.SortFunc(out, func(a, b provider.ModelCatalog) int { return strings.Compare(a.Scope, b.Scope) })
	return out
}

func (p *Provider) saveCatalog(key string, c provider.ModelCatalog) {
	p.modelsMu.Lock()
	defer p.modelsMu.Unlock()
	if p.catalogs == nil {
		p.catalogs = map[string]cachedCatalog{}
	}
	id := key + ":" + c.Scope
	known := c.State == "known"
	if old, ok := p.catalogs[id]; ok {
		// An update replaces options/currentValue, never the initial default.
		if c.Source == "acp_update" {
			c.DefaultModel = old.value.DefaultModel
		}
		// An update tells the levels of the session's model only (工单 #197): those known before stay.
		for i, m := range c.Models {
			if k := slices.IndexFunc(old.value.Models, func(x provider.Model) bool { return x.ID == m.ID }); len(m.Efforts) == 0 && k >= 0 {
				c.Models[i].Efforts = old.value.Models[k].Efforts
			}
		}
		// Failed refreshes retain the last observation, explicitly expired.
		if c.State != "known" && old.known {
			c.Models, c.DefaultModel, c.CurrentModel = old.value.Models, old.value.DefaultModel, old.value.CurrentModel
			c.ObservedAt, c.ExpiresAt = old.value.ObservedAt, time.Now()
			c.Source = old.value.Source
			known = true
		}
	}
	p.catalogs[id] = cachedCatalog{context: key, value: c, known: known, checked: time.Now()}
	// A bounded, process-local cache; no private account identifiers or paths
	// are returned to clients. Evict the oldest observation first.
	if len(p.catalogs) > 32 {
		oldest := id
		for k, v := range p.catalogs {
			if v.value.ObservedAt.Before(p.catalogs[oldest].value.ObservedAt) {
				oldest = k
			}
		}
		delete(p.catalogs, oldest)
	}
}

type modelChoice struct {
	Value   string        `json:"value"`
	Name    string        `json:"name"`
	Options []modelChoice `json:"options"`
}

func modelOptions(data json.RawMessage) ([]provider.Model, string, string) {
	var r struct {
		ConfigOptions []struct {
			ID, Category, Type string
			CurrentValue       json.RawMessage `json:"currentValue"`
			Options            json.RawMessage `json:"options"`
		} `json:"configOptions"`
	}
	if json.Unmarshal(data, &r) != nil {
		return nil, "", "error"
	}
	for _, o := range r.ConfigOptions {
		if o.Category != "model" && o.ID != "model" {
			continue
		}
		if o.Type != "select" {
			return nil, "", "error"
		}
		var current string
		var choices []modelChoice
		if json.Unmarshal(o.CurrentValue, &current) != nil || json.Unmarshal(o.Options, &choices) != nil || string(o.Options) == "null" {
			return nil, "", "error"
		}
		models := []provider.Model{}
		var walk func([]modelChoice, string)
		walk = func(choices []modelChoice, group string) {
			for _, c := range choices {
				if c.Value != "" && !slices.ContainsFunc(models, func(m provider.Model) bool { return m.ID == c.Value }) {
					models = append(models, provider.Model{
						ID:     c.Value,
						Name:   antigravityModelLabel(c.Value, group, c.Name),
						Source: group,
					})
				}
				nextGroup := group
				if c.Value == "" && c.Name != "" {
					nextGroup = c.Name
				}
				walk(c.Options, nextGroup)
			}
		}
		walk(choices, "")
		addLevels(models, current, data)
		for i := range models {
			EnrichAntigravityModel(&models[i])
		}
		return models, current, "known"
	}
	return nil, "", "unknown"
}

// EnrichAntigravityModel populates ContextWindow and reference per-million
// token USD costs when unset on an Antigravity model (工单 #208 / #214,
// adapted from agy-powertools reference table).
func EnrichAntigravityModel(m *provider.Model) {
	if m == nil {
		return
	}
	ctxWin, inCost, outCost := antigravityModelRef(m.ID)
	if m.ContextWindow == 0 && ctxWin > 0 {
		m.ContextWindow = ctxWin
	}
	if m.InputCostPerMillion == 0 && inCost > 0 {
		m.InputCostPerMillion = inCost
	}
	if m.OutputCostPerMillion == 0 && outCost > 0 {
		m.OutputCostPerMillion = outCost
	}
}

func antigravityModelRef(id string) (ctxWin uint32, inCost, outCost float64) {
	_, base := modelParts(strings.ToLower(strings.TrimSpace(id)))
	base = strings.TrimSuffix(base, "-thinking")
	lookup := base
	if fam, _, ok := levelOf(lookup); ok {
		lookup = fam
	}
	const gemini1M = 1_048_576
	const claude200K = 200_000
	switch lookup {
	case "gemini-4-carbon", "gemini-4-argon":
		return gemini1M, 2, 10
	case "gemini-4-neon":
		return gemini1M, 3, 15
	case "gemini-4-hydrogen":
		return gemini1M, 1.5, 7.5
	case "gemini-3.5-flash":
		return gemini1M, 1.5, 9
	case "gemini-3.1-pro", "gemini-3.1-pro-preview", "gemini-3-pro", "gemini-3-pro-preview":
		return gemini1M, 2, 12
	case "gemini-3-flash", "gemini-3-flash-preview":
		return gemini1M, 0.5, 3
	case "gemini-2.5-pro":
		return gemini1M, 1.25, 10
	case "gemini-2.5-flash":
		return gemini1M, 0.3, 2.5
	case "claude-opus-5-5":
		return claude200K, 4, 20
	case "claude-sonnet-5-5":
		return claude200K, 2, 10
	case "claude-opus-4-5", "claude-opus-4-6":
		return claude200K, 5, 25
	case "claude-sonnet-4-5", "claude-sonnet-4-6":
		return claude200K, 3, 15
	case "claude-haiku-4-5":
		return claude200K, 1, 5
	}
	switch {
	case strings.HasPrefix(lookup, "gemini"):
		return gemini1M, 0, 0
	case strings.HasPrefix(lookup, "claude"):
		return claude200K, 0, 0
	default:
		return 0, 0, 0
	}
}

// thinkingLevels are the levels a model family may be split into, in the order Antigravity's server lists them
// (config_options._LEVEL_ORDER): least thinking first.
var thinkingLevels = []string{"minimal", "low", "medium", "high", "xhigh", "extra_high", "max"}

// legacyLevels are the concrete ids whose spelling does not say their level, as Antigravity's server maps them
// (model_selection._CCPA_LEGACY_VARIANTS): id to family and level.
var legacyLevels = map[string][2]string{
	"gemini-3.5-flash-extra-low": {"gemini-3.5-flash", "low"},
	"gemini-3.5-flash-low":       {"gemini-3.5-flash", "medium"},
	"gemini-3-flash-agent":       {"gemini-3.5-flash", "high"},
	"gemini-3.1-pro-low":         {"gemini-3.1-pro", "low"},
	"gemini-pro-agent":           {"gemini-3.1-pro", "high"},
}

// levelOf is a concrete model id's family and thinking level ("gemini-4-carbon-high": "gemini-4-carbon", "high"),
// as Antigravity's server reads it; ok false when the id names none.
func levelOf(id string) (family, level string, ok bool) {
	if l, ok := legacyLevels[id]; ok {
		return l[0], l[1], true
	}
	i := strings.LastIndex(strings.TrimSuffix(id, "-effort"), "-")
	if i <= 0 {
		return "", "", false
	}
	family, level = id[:i], strings.TrimSuffix(id, "-effort")[i+1:]
	return family, level, slices.Contains(thinkingLevels, level)
}

// addLevels gives each model its reasoning efforts (工单 #197). Antigravity offers a family of thinking-level
// variants as one model plus a thought_level option, and that option for the session's current model only; but the
// same answer's superseded models field lists every concrete variant, from which its server groups them: a
// family's levels are those of its variants listed, when there are two or more. The current model's option, where
// there is one, is the agent's own word and stands.
func addLevels(models []provider.Model, current string, data json.RawMessage) {
	var r struct {
		ConfigOptions []struct {
			ID, Category string
			Options      []modelChoice `json:"options"`
		} `json:"configOptions"`
		Models *struct {
			AvailableModels []struct {
				ModelID string `json:"modelId"`
			} `json:"availableModels"`
		} `json:"models"`
	}
	if json.Unmarshal(data, &r) != nil {
		return
	}
	offered := map[string]bool{}
	levels := map[string][]string{}
	if r.Models != nil {
		for _, m := range r.Models.AvailableModels {
			offered[m.ModelID] = true
		}
		for _, m := range r.Models.AvailableModels {
			if f, l, ok := levelOf(m.ModelID); ok && !slices.Contains(levels[f], l) {
				levels[f] = append(levels[f], l)
			}
		}
	}
	var own []string
	for _, o := range r.ConfigOptions {
		if o.Category == "thought_level" || o.ID == "thinking_level" {
			for _, c := range o.Options {
				if c.Value != "" {
					own = append(own, c.Value)
				}
			}
		}
	}
	for i, m := range models {
		switch ls := levels[m.ID]; {
		case m.ID == current && len(own) > 0:
			models[i].Efforts = own
		case len(ls) >= 2 && !offered[m.ID]: // one variant is no choice; a family named as a model is ambiguous
			slices.SortStableFunc(ls, func(a, b string) int {
				return slices.Index(thinkingLevels, a) - slices.Index(thinkingLevels, b)
			})
			models[i].Efforts = ls
		}
	}
}

func (p *Provider) observeModels(key, scope, source string, data json.RawMessage, initial bool) {
	models, current, state := modelOptions(data)
	c := provider.ModelCatalog{Scope: scope, Source: source, State: state, Models: models, CurrentModel: current,
		ObservedAt: time.Now(), ExpiresAt: time.Now().Add(modelCatalogTTL)}
	if initial {
		c.DefaultModel = current
	} else {
		c.Source = "acp_update"
	}
	p.saveCatalog(key, c)
}

func paramsForOptions(options json.RawMessage) json.RawMessage {
	b, _ := json.Marshal(map[string]json.RawMessage{"configOptions": options})
	return b
}

// discoverModels only uses the public initialize and (advertised, currently
// unstable) session/options methods. NEVER fall back to session/new or prompt:
// a session would stay in the agent's own records. (DeepSeek Harness's one
// exception, its sessions kept out of the owner's records, is dshOffers.)
// It starts the agent: on purpose (工单 #112) past its catalog's TTL, else
// only when there is no catalog yet; what it found stands meanwhile.
func (p *Provider) discoverModels(ctx context.Context, bin string, pre, env []string) {
	key := modelContext(bin, env)
	p.modelsMu.Lock()
	old, ok := p.catalogs[key+":isolated"]
	p.modelsMu.Unlock()
	if ok && (!provider.IsOnPurpose(ctx) || time.Since(old.checked) < modelCatalogTTL) {
		return
	}
	state := "error"
	source := "acp_initialize"
	defer func() {
		if state != "" {
			p.saveCatalog(key, provider.ModelCatalog{Scope: "isolated", Source: source, State: state,
				ObservedAt: time.Now(), ExpiresAt: time.Now().Add(modelCatalogTTL)})
		}
	}()
	dir, err := os.MkdirTemp("", "aide-acp-models-")
	if err != nil {
		return
	}
	defer os.RemoveAll(dir)
	proc, err := provider.StartProc(ctx, bin, append(slices.Clone(pre), p.Args...), dir, env)
	if err != nil {
		return
	}
	defer proc.Stop(time.Second)
	s := &session{name: p.Name(), proc: proc, ctx: ctx, events: make(chan provider.Event, 256), pending: map[int64]func(rpcResult){},
		known: map[string]*toolCall{}, calls: map[string]provider.Decision{}, finished: map[string]bool{},
		gate: func(context.Context, provider.ToolAction) provider.Decision {
			return provider.Decision{Reason: "model discovery only"}
		}}
	go s.read()
	res, err := s.call(ctx, "initialize", map[string]any{"protocolVersion": 1,
		"clientInfo": map[string]any{"name": p.clientName(), "version": "0.1.0"}, "clientCapabilities": map[string]any{}})
	var init struct {
		ProtocolVersion   int `json:"protocolVersion"`
		AgentCapabilities struct {
			SessionCapabilities struct {
				Options json.RawMessage `json:"options"`
			} `json:"sessionCapabilities"`
		} `json:"agentCapabilities"`
	}
	if err == nil && (json.Unmarshal(res, &init) != nil || init.ProtocolVersion != 1) {
		return
	}
	if err == nil {
		options := init.AgentCapabilities.SessionCapabilities.Options
		var capability map[string]json.RawMessage
		if len(options) != 0 && json.Unmarshal(options, &capability) != nil {
			return
		}
		if capability == nil {
			state = "session_required"
			return
		}
		source = "acp_options"
		res, err = s.call(ctx, "session/options", map[string]any{"cwd": filepath.Clean(dir)})
	}
	if err != nil {
		var rpc *rpcError
		switch {
		case errors.Is(err, context.DeadlineExceeded):
			state = "timeout"
		case errors.As(err, &rpc) && rpc.Code == codeAuthRequired:
			state = "auth_required"
		}
		return // Never expose raw server errors/stderr (may contain credentials).
	}
	p.observeModels(key, "isolated", "acp_options", res, true)
	state = ""
}
