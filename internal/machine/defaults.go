package machine

import (
	"cmp"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"regexp"
	"slices"
	"strings"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp"
	"github.com/samir2015dzh/aide/internal/provider/claude"
	"github.com/samir2015dzh/aide/internal/reason"
)

// A coding agent's defaults on this machine are what its sessions run with
// when the client starting one names no model: a setting from the owner's
// devices (AdminCommand.set_agent_defaults). They are passed per session;
// the agent's own configuration is never changed.
//
// An ACP agent tells what it offers (models, their reasoning efforts,
// modes) and runs with only in a session: the last new one on this machine
// says it for the next ones, and for picking defaults (agent_offers/).

const (
	kAgentDefaults = "agent_defaults/"
	kAgentOffers   = "agent_offers/"
	// offersFormat is how what an agent offered is kept: 4 re-normalizes
	// router model names with tag-preserving SplitRoute.
	offersFormat = 4
)

// keptOffers is what an agent offered as kept (agent_offers/): Format 0 is
// an earlier Aide's.
type keptOffers struct {
	provider.Offers
	Format int       `json:",omitempty"`
	At     time.Time `json:",omitzero"` // when the session offered them
}

var (
	// ACP agents' model ids can be JSON (DSH's ["provider","model"]).
	modelRE  = regexp.MustCompile(`^[A-Za-z0-9._:/\[\]",-]{0,200}$`)
	effortRE = regexp.MustCompile(`^[a-z0-9_-]{0,32}$`)
	modeRE   = regexp.MustCompile(`^[A-Za-z0-9._:/-]{0,64}$`)
)

func (n *Machine) loadDefaults() {
	for a := range n.providers() {
		d := &identityv1.AgentDefaults{}
		if ok, _ := n.st.GetProto(kAgentDefaults+a, d); ok {
			n.defaults[a] = d
		}
		if b, _ := n.st.Get(kAgentOffers + a); b != nil {
			var o keptOffers
			if json.Unmarshal(b, &o) == nil {
				// Kept by an earlier Aide (its models by line, "name (group)"): listed as now, not as then (工单 #117).
				if o.Format < offersFormat {
					o.Models = acp.NormalizeModels(o.Models, o.Own.Model)
				}
				n.offers[a], n.offersAt[a] = o.Offers, o.At
			}
		}
	}
}

// offered keeps what a new session of an ACP agent offered. Its agent tells
// the reasoning efforts of the model a session runs only: those it told of
// the others before are kept.
func (n *Machine) offered(agent string, o provider.Offers) {
	if p, ok := n.provider(agent).(provider.ScopedModels); ok && p.ScopedModels() {
		return // its sessions' choices stay theirs (its model catalogs)
	}
	// What it offered, by where from (no IDs, no secrets): which providers an
	// agent's sessions offer models of shows in the machine's log (工单 #98
	// 补充: one missing is the agent's, not Aide's).
	n.log.Info("agent offers models", "agent", agent, "models", len(o.Models), "by_source", bySource(o.Models))
	n.mu.Lock()
	for i, m := range o.Models {
		if m.Efforts == nil {
			if k := slices.IndexFunc(n.offers[agent].Models, func(x provider.Model) bool { return x.ID == m.ID }); k >= 0 {
				o.Models[i].Efforts = n.offers[agent].Models[k].Efforts
			}
		}
		if o.Models[i].Efforts == nil {
			if k := slices.IndexFunc(n.infos[agent].Models, func(x provider.Model) bool { return x.ID == m.ID }); k >= 0 {
				o.Models[i].Efforts = n.infos[agent].Models[k].Efforts
			}
		}
	}
	at := time.Now()
	n.offers[agent], n.offersAt[agent] = o, at
	if i, ok := n.infos[agent]; ok { // its models and modes are what it offered before
		i.Models, i.Modes, i.Own, i.ModelsAt = nil, nil, provider.Settings{}, time.Time{}
		n.infos[agent] = n.withOffers(agent, i)
	}
	n.mu.Unlock()
	if b, err := json.Marshal(keptOffers{Offers: o, Format: offersFormat, At: at}); err == nil {
		if err := n.st.Set(kAgentOffers+agent, b); err != nil {
			n.log.Warn("storing what an agent offers", "agent", agent, "err", err)
		}
	}
}

// offeredEfforts keeps the reasoning efforts a session told of the model it
// was switched to while it ran (工单 #296), with what the agent offered
// before: the apps then offer them for that model.
func (n *Machine) offeredEfforts(agent, model string, efforts []string) {
	n.mu.Lock()
	o := n.offers[agent]
	o.Models = slices.Clone(o.Models)
	k := slices.IndexFunc(o.Models, func(x provider.Model) bool { return x.ID == model })
	n.mu.Unlock()
	if k < 0 || efforts == nil || slices.Equal(o.Models[k].Efforts, efforts) {
		return
	}
	o.Models[k].Efforts = efforts
	n.offered(agent, o)
}

// bySource counts models by the providers they are of (no IDs, no secrets).
func bySource(ms []provider.Model) map[string]int {
	sources := map[string]int{}
	for _, m := range ms {
		for _, s := range strings.Split(cmp.Or(m.Source, "-"), " · ") {
			sources[s]++
		}
	}
	return sources
}

// checkedOffers logs what a check found of the models an agent offers
// before a session (DSH's probe, 工单 #166), once per probe: the same as
// what a session offered says (工单 #129 返修: a probe that found nothing,
// or fewer, left no trace in the log). n.mu is held.
func (n *Machine) checkedOffers(agent string, p provider.Provider, i provider.Info) {
	if a, ok := p.(*acp.Provider); !ok || !a.DSHPresets || !i.Available {
		return
	}
	if i.ModelsProbe != "" && i.ModelsAt.IsZero() {
		if n.probeFailed[agent] != i.ModelsProbe {
			n.probeFailed[agent] = i.ModelsProbe
			n.log.Warn("agent offered no models before a session", "agent", agent, "failed_at", i.ModelsProbe)
		}
		return
	}
	if !i.ModelsAt.IsZero() {
		delete(n.probeFailed, agent)
		if n.probeLogged[agent].Equal(i.ModelsAt) {
			return
		}
		n.probeLogged[agent] = i.ModelsAt
		n.log.Info("agent offers models before a session", "agent", agent, "models", len(i.Models), "by_source", bySource(i.Models))
	}
}

// withOffers is i with what the agent's sessions offered, for an agent that
// tells it only there (DSH tells its modes without a session, not its
// models). Models a check kept from an earlier one (i.ModelsAt: DSH's probe)
// give way to those a session offered since (工单 #129 返修: a probe that
// found fewer stood over a session's full list at every check after it).
// n.mu is held.
func (n *Machine) withOffers(agent string, i provider.Info) provider.Info {
	o, ok := n.offers[agent]
	if !ok {
		return i
	}
	if !i.ModelsAt.IsZero() && n.offersAt[agent].After(i.ModelsAt) && len(o.Models) > 0 {
		i.Models, i.ModelsAt = nil, time.Time{}
	}
	if len(i.Models) == 0 {
		i.Models, i.Own.Model, i.Own.Effort, i.SomeEfforts = o.Models, o.Own.Model, o.Own.Effort, len(o.Models) > 0
	}
	if len(i.Modes) == 0 {
		i.Modes, i.Own.Mode = o.Modes, o.Own.Mode
	}
	return i
}

func (n *Machine) setAgentDefaults(d *identityv1.AgentDefaults) error {
	if _, ok := identityv1.AgentSpeed_name[int32(d.Speed)]; !ok {
		return errors.New("unknown speed")
	}
	n.mu.Lock()
	known, modes := n.provider(d.Agent) != nil, n.infos[d.Agent].Modes
	n.mu.Unlock()
	switch {
	case !known:
		return errors.New("no such coding agent")
	case !modelRE.MatchString(d.Model):
		return errors.New("not a model name")
	case !effortRE.MatchString(d.Effort):
		return errors.New("not a reasoning effort")
	case d.Speed != identityv1.AgentSpeed_AGENT_SPEED_UNSPECIFIED && d.Agent != "codex":
		return errors.New("only Codex has a speed")
	case !modeRE.MatchString(d.Mode):
		return errors.New("not a mode")
	case d.Mode != "" && !slices.ContainsFunc(modes, func(m provider.Mode) bool { return m.ID == d.Mode }):
		return errors.New("the agent offers no such mode here")
	}
	if d.Project != "" {
		p, err := n.st.Project(d.Project)
		switch {
		case err != nil:
			return err
		case p == nil:
			return fmt.Errorf("no project %q here", d.Project)
		case !p.AllowsAgent(d.Agent):
			return fmt.Errorf("project %q is not set up for %s: its default must be one of its workspaces", d.Project, d.Agent)
		}
	}
	d = &identityv1.AgentDefaults{Agent: d.Agent, Model: d.Model, Effort: d.Effort, Speed: d.Speed, Mode: d.Mode, Project: d.Project}
	// Kept and held in one go: another write between the two would leave one kept that is not held (工单 #239 R-L05).
	n.defaultsMu.Lock()
	defer n.defaultsMu.Unlock()
	if err := n.st.SetProto(kAgentDefaults+d.Agent, d); err != nil {
		return err
	}
	n.mu.Lock()
	n.defaults[d.Agent] = d
	n.mu.Unlock()
	return nil
}

// agentDefaults is what agent's sessions run with when the client names no
// model.
func (n *Machine) agentDefaults(agent string) provider.Settings {
	n.mu.Lock()
	defer n.mu.Unlock()
	d := n.defaults[agent]
	return provider.Settings{Model: d.GetModel(), Effort: d.GetEffort(), Speed: d.GetSpeed(), Mode: d.GetMode()}
}

// adoptDefaultProject makes project the default workspace of each agent it
// is for (every coding agent here, for agents empty) that has none.
func (n *Machine) adoptDefaultProject(project string, agents []string) {
	if len(agents) == 0 {
		agents = slices.Collect(maps.Keys(n.providers()))
	}
	n.defaultsMu.Lock() // with setAgentDefaults (工单 #239 R-L05)
	defer n.defaultsMu.Unlock()
	n.mu.Lock()
	var changed []*identityv1.AgentDefaults
	for _, a := range agents {
		d := n.defaults[a]
		if d.GetProject() != "" || n.provider(a) == nil {
			continue
		}
		c := &identityv1.AgentDefaults{Agent: a}
		if d != nil {
			c = proto.CloneOf(d)
		}
		c.Project = project
		n.defaults[a] = c
		changed = append(changed, c)
	}
	n.mu.Unlock()
	for _, d := range changed {
		if err := n.st.SetProto(kAgentDefaults+d.Agent, d); err != nil {
			n.log.Warn("setting a default workspace", "agent", d.Agent, "err", err)
		}
	}
}

// forgetDefaultProject clears project as every agent's default workspace,
// once it is removed.
func (n *Machine) forgetDefaultProject(project string) { n.moveDefaultProject(project, "") }

// moveDefaultProject makes project to the default workspace of every agent
// whose default is project from ("": none), as from is merged into to (工单
// #297) or removed.
func (n *Machine) moveDefaultProject(from, to string) {
	n.defaultsMu.Lock() // with setAgentDefaults (工单 #239 R-L05)
	defer n.defaultsMu.Unlock()
	n.mu.Lock()
	var changed []*identityv1.AgentDefaults
	for a, d := range n.defaults {
		if d.GetProject() == from {
			c := proto.CloneOf(d)
			c.Project = to
			n.defaults[a] = c
			changed = append(changed, c)
		}
	}
	n.mu.Unlock()
	for _, d := range changed {
		if err := n.st.SetProto(kAgentDefaults+d.Agent, d); err != nil {
			n.log.Warn("moving or clearing a project as a default", "agent", d.Agent, "err", err)
		}
	}
}

// pruneDefaultProject clears project as the default workspace of any agent no
// longer allowed to use it after AddProject narrows the project's agent list.
func (n *Machine) pruneDefaultProject(project string, agents []string) {
	if len(agents) == 0 {
		return
	}
	n.defaultsMu.Lock() // with setAgentDefaults (工单 #239 R-L05)
	defer n.defaultsMu.Unlock()
	n.mu.Lock()
	var changed []*identityv1.AgentDefaults
	for a, d := range n.defaults {
		if d.GetProject() == project && !slices.Contains(agents, a) {
			c := proto.CloneOf(d)
			c.Project = ""
			n.defaults[a] = c
			changed = append(changed, c)
		}
	}
	n.mu.Unlock()
	for _, d := range changed {
		if err := n.st.SetProto(kAgentDefaults+d.Agent, d); err != nil {
			n.log.Warn("clearing a narrowed project as a default", "agent", d.Agent, "err", err)
		}
	}
}

// defaultProject is the project agent's sessions start in when the client
// names none (工单 #230); "" for none.
func (n *Machine) defaultProject(agent string) string {
	n.mu.Lock()
	defer n.mu.Unlock()
	return n.defaults[agent].GetProject()
}

// dshAgent is DSH's name among the coding agents: its modes are its
// permission presets, which a project can set for its DSH sessions.
const dshAgent = "deepseek"

// checkMode refuses a session mode the agent does not offer here (an ACP
// agent's, as its last new session here offered them), naming the ones it
// does.
// hasMode is whether the agent offers mode here.
func hasMode(i provider.Info, mode string) bool {
	return slices.ContainsFunc(i.Modes, func(m provider.Mode) bool { return m.ID == mode })
}

// claudeCeiling is the preset a Claude Code session in proj is held to
// whatever its mode (工单 #200): the project's permission preset, when it
// is one of the three; "" for none, or another agent.
func claudeCeiling(agent string, proj *Project) string {
	if agent != "claude" || proj == nil || claude.Tier(proj.DSHPreset) != proj.DSHPreset {
		return ""
	}
	return proj.DSHPreset
}

// checkCeiling refuses a Claude Code mode that goes past its project's
// preset (工单 #200: the project's is the ceiling, and a session is never
// quietly started in less than was chosen), naming both and the way out.
func checkCeiling(agent string, proj *Project, mode string) error {
	c := claudeCeiling(agent, proj)
	if claude.Within(mode, c) {
		return nil
	}
	return reason.New(connect.CodeFailedPrecondition, "mode_above_project",
		fmt.Sprintf("project %q holds Claude Code sessions to %s, and mode %q goes past it: choose a mode within it (%s), or raise the project's permission", proj.ID, c, cmp.Or(mode, claude.DefaultMode), strings.Join(modesWithin(c), ", ")),
		"project", proj.ID, "ceiling", c, "mode", cmp.Or(mode, claude.DefaultMode))
}

// modesWithin are Claude Code's modes within ceiling.
func modesWithin(ceiling string) (ids []string) {
	for _, m := range claude.Modes() {
		if claude.Within(m.ID, ceiling) {
			ids = append(ids, m.ID)
		}
	}
	return ids
}

func checkMode(agent string, i provider.Info, mode string) error {
	if mode == "" || slices.ContainsFunc(i.Modes, func(m provider.Mode) bool { return m.ID == mode }) {
		return nil
	}
	if len(i.Modes) == 0 {
		return cerr(connect.CodeInvalidArgument, "%s on this machine offers no session modes (an ACP agent's show once a session of it has started here)", agent)
	}
	var ids []string
	for _, m := range i.Modes {
		ids = append(ids, m.ID)
	}
	return cerr(connect.CodeInvalidArgument, "%s on this machine has no mode %q (one of: %s)", agent, mode, strings.Join(ids, ", "))
}

// checkDefaultMode refuses to start a session whose mode, none named for it,
// is none the agent offers here (工单 #280): the machine's default for it
// gone stale, or no default an agent that offers modes has (ownMode: one
// whose own default is named to it). Started, the agent would run with a
// mode nobody chose, or none (DSH exited).
func checkDefaultMode(agent string, i provider.Info, mode string, ownMode bool) error {
	if mode == "" && (!ownMode || len(i.Modes) == 0) || mode != "" && hasMode(i, mode) {
		return nil
	}
	var ids []string
	for _, m := range i.Modes {
		ids = append(ids, m.ID)
	}
	offers := "it offers none here"
	if len(ids) > 0 {
		offers = "one of: " + strings.Join(ids, ", ")
	}
	msg := fmt.Sprintf("no mode named, and %s has no default mode on this machine (%s): name a mode", agent, offers)
	if mode != "" {
		msg = fmt.Sprintf("no mode named, and %s's default mode on this machine, %q, is not one it offers (%s): name a mode, or change the agent's default mode", agent, mode, offers)
	}
	return reason.New(connect.CodeFailedPrecondition, "no_valid_mode", msg, "agent", agent, "mode", mode)
}

// checkSettings refuses a model or reasoning effort the agent does not
// offer here, naming the ones it does. Only an agent that lists every model
// it takes (Codex) has its model checked; an effort must be one the model
// the session runs offers (runs: "" or unlisted, one any listed model does),
// unless that is not known yet (SomeEfforts).
func checkSettings(agent string, i provider.Info, model, effort, runs string) error {
	if model != "" && i.AllModels && !slices.ContainsFunc(i.Models, func(m provider.Model) bool { return m.ID == model }) {
		var ids []string
		for _, m := range i.Models {
			ids = append(ids, m.ID)
		}
		return cerr(connect.CodeInvalidArgument, "%s on this machine has no model %q (one of: %s)", agent, model, strings.Join(ids, ", "))
	}
	if effort == "" {
		return nil
	}
	var efforts []string
	if k := slices.IndexFunc(i.Models, func(m provider.Model) bool { return m.ID == runs }); k >= 0 {
		efforts = i.Models[k].Efforts
	} else {
		for _, m := range i.Models {
			for _, e := range m.Efforts {
				if !slices.Contains(efforts, e) {
					efforts = append(efforts, e)
				}
			}
		}
	}
	switch {
	case len(efforts) == 0 && i.SomeEfforts: // not known yet: the agent checks it
		return nil
	case len(efforts) == 0:
		return cerr(connect.CodeInvalidArgument, "%s on this machine takes no reasoning effort", agent)
	case !slices.Contains(efforts, effort) && runs != "":
		return cerr(connect.CodeInvalidArgument, "%s's model %s has no reasoning effort %q (one of: %s)", agent, runs, effort, strings.Join(efforts, ", "))
	case !slices.Contains(efforts, effort):
		return cerr(connect.CodeInvalidArgument, "%s has no reasoning effort %q (one of: %s)", agent, effort, strings.Join(efforts, ", "))
	}
	return nil
}

// agentModels fills in what a's status says of models: the ones it offers,
// this machine's defaults and the agent's own configuration. n.mu is held.
func (n *Machine) agentModels(a *machinev1.AgentStatus, i provider.Info) {
	for _, m := range i.Models {
		a.Models = append(a.Models, n.enrichAgentModel(&machinev1.AgentModel{
			Id: m.ID, Name: m.Name, Efforts: m.Efforts, Resolved: m.Resolved, Source: m.Source,
			ContextWindow: m.ContextWindow, InputCostPerMillion: m.InputCostPerMillion, OutputCostPerMillion: m.OutputCostPerMillion,
		}))
	}
	a.Defaults = n.defaults[a.Name]
	for _, m := range i.Modes {
		a.Modes = append(a.Modes, &machinev1.AgentMode{Id: m.ID, Name: m.Name})
	}
	if i.Own != (provider.Settings{}) {
		a.Own = &identityv1.AgentDefaults{Agent: a.Name, Model: i.Own.Model, Effort: i.Own.Effort, Speed: i.Own.Speed, Mode: i.Own.Mode}
	}
	if p, ok := n.provider(a.Name).(provider.ModelCatalogProvider); ok {
		for _, c := range p.ModelCatalogs() {
			v := &machinev1.AgentModelCatalog{Scope: c.Scope, Source: c.Source, State: c.State,
				DefaultModel: c.DefaultModel, CurrentModel: c.CurrentModel}
			if !c.ObservedAt.IsZero() {
				v.ObservedAtUnixMs, v.ExpiresAtUnixMs = c.ObservedAt.UnixMilli(), c.ExpiresAt.UnixMilli()
			}
			for _, m := range c.Models {
				v.Models = append(v.Models, n.enrichAgentModel(&machinev1.AgentModel{
					Id: m.ID, Name: m.Name, Efforts: m.Efforts, Resolved: m.Resolved, Source: m.Source,
					ContextWindow: m.ContextWindow, InputCostPerMillion: m.InputCostPerMillion, OutputCostPerMillion: m.OutputCostPerMillion,
				}))
			}
			a.ModelCatalogs = append(a.ModelCatalogs, v)
		}
	}
}

// enrichAgentModel fills open model metadata (context window, output limit,
// capabilities, reference USD pricing) on strict exact match only (工单 #114).
// Unknown or custom models are left untouched with zero/empty metadata.
func (n *Machine) enrichAgentModel(m *machinev1.AgentModel) *machinev1.AgentModel {
	if m == nil || n.catalog == nil {
		return m
	}
	e, ok := n.catalog.Lookup(m.Id, m.Resolved)
	if !ok {
		return m
	}
	m.ContextWindow = e.ContextWindow
	m.MaxOutputTokens = e.MaxOutputTokens
	m.Capabilities = e.Capabilities
	m.InputCostPerMillion = e.InputCostPerMillion
	m.OutputCostPerMillion = e.OutputCostPerMillion
	return m
}
