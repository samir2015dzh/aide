package owner

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"strings"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
)

// Merging projects (工单 #297) leaves what the owner signed or keeps on the
// relay naming the old ids: an agent's grant lists the project it may use,
// and a contact or Saved Agent says which project its sessions start in. The
// machine starts a session asked for in a merged project in the one kept
// (工单 #298), but a grant is checked against the kept project and a grant
// can only be widened by the owner, so the owner's devices set them to the
// kept project: once after a merge, and again when a project list shows a
// merge whose grants and contacts were not looked at yet (one made on
// another device, or one this device could not finish).

// repointRetry is how soon a merge whose grants and contacts could not all
// be decided on (the relay or a machine away) is looked at again.
const repointRetry = time.Minute

// repointMerged sets what names the projects drops merged into keep on
// machineID to keep: the grants (repointGrants) and the contacts
// (repointPersonas). now runs it even when it ran lately.
func (o *Owner) repointMerged(ctx context.Context, machineID, keep string, drops []string, now bool) {
	if machineID == "" || keep == "" || len(drops) == 0 || o.machineOnly() {
		return
	}
	d := slices.Clone(drops)
	slices.Sort(d)
	key := machineID + "\x00" + keep + "\x00" + strings.Join(d, "\x00")
	o.mu.Lock()
	if next, ok := o.repointed[key]; ok && !now && time.Now().Before(next) {
		o.mu.Unlock()
		return
	}
	if o.repointed == nil {
		o.repointed = map[string]time.Time{}
	}
	o.repointed[key] = time.Now().Add(100 * 365 * 24 * time.Hour) // running, then done
	o.mu.Unlock()

	ctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 30*time.Second)
	defer cancel()
	err := errors.Join(o.repointGrants(ctx, machineID, keep, d), o.repointPersonas(ctx, machineID, keep, d))
	if err != nil {
		o.mu.Lock()
		o.repointed[key] = time.Now().Add(repointRetry)
		o.mu.Unlock()
		o.log.Warn("owner: merged projects: grants and contacts not all set to the kept project", "machine", machineID, "keep", keep, "merged", d, "err", err)
	}
}

// errRepointUnsure: a grant may be used on a machine that did not answer,
// which may have a project with the same id.
var errRepointUnsure = errors.New("a machine the grant may use did not answer")

// repointGrants signs again each grant that may use one of drops on
// machineID with keep in its place. Project ids are one list for all the
// machines a grant may use, so:
//   - keep is added only if no other machine the grant may use has a project
//     keep (that would give the agent that project too); then the grant is
//     left as it is, and the owner decides.
//   - a merged id is taken out only if no other machine the grant may use has
//     a project with it (the agent keeps that one).
//
// A grant that may use every project, or Her's, is left as it is.
func (o *Owner) repointGrants(ctx context.Context, machineID, keep string, drops []string) error {
	clients, err := o.ListClients(ctx)
	if err != nil {
		return err
	}
	// The other machines' projects, and the machines that did not answer;
	// asked once, when a grant needs them.
	var others map[string]map[string]bool
	var away map[string]bool
	look := func() error {
		if others != nil {
			return nil
		}
		res, err := o.ListProjects(ctx, "")
		if err != nil {
			return err
		}
		others, away = map[string]map[string]bool{}, map[string]bool{}
		for _, p := range res.Projects {
			if p.MachineId == machineID {
				continue
			}
			if others[p.MachineId] == nil {
				others[p.MachineId] = map[string]bool{}
			}
			others[p.MachineId][p.ProjectId] = true
			for _, id := range p.MergedProjectIds { // another machine's merged id is still asked for there
				others[p.MachineId][id] = true
			}
		}
		for _, u := range res.Unreachable {
			if u.MachineId != machineID {
				away[u.MachineId] = true
			}
		}
		return nil
	}
	var errs []error
	for _, c := range clients {
		if c.Revoked || c.HerMachineId != "" || !hasAnyOf(c.Spec.GetProjectIds(), drops) {
			continue
		}
		g, err := o.latestGrant(ctx, c.GrantId)
		if err != nil {
			errs = append(errs, err)
			continue
		}
		if g.HerMachineId != "" || slices.Contains(g.ProjectIds, "*") || !mayUseMachine(g.MachineIds, machineID) || !hasAnyOf(g.ProjectIds, drops) {
			continue
		}
		if err := look(); err != nil {
			return err
		}
		ids, clash, unsure := repointedIDs(g.ProjectIds, g.MachineIds, machineID, keep, drops, others, away)
		if clash {
			o.log.Warn("owner: merged projects: a grant left as it is, the kept project's id is also a project on another machine it may use",
				"grant", g.GrantId, "client", g.ClientLabel, "keep", keep)
		}
		if unsure {
			errs = append(errs, fmt.Errorf("grant %s: %w", g.GrantId, errRepointUnsure))
		}
		if slices.Equal(ids, g.ProjectIds) {
			continue
		}
		next := proto.Clone(g).(*identityv1.Grant)
		next.ProjectIds = ids
		if _, _, err := o.publishGrant(ctx, next, g.Version); err != nil {
			errs = append(errs, fmt.Errorf("grant %s: %w", g.GrantId, err))
		}
	}
	return errors.Join(errs...)
}

// repointPersonas sets each contact and Saved Agent whose sessions start in
// one of drops on machineID to keep. Saving another project clears the
// session it talks in, which the machine moved to keep: it is bound again,
// so the conversation goes on.
func (o *Owner) repointPersonas(ctx context.Context, machineID, keep string, drops []string) error {
	c, err := o.personaControl(ctx)
	if err != nil {
		return err
	}
	res, err := c.ListPersonas(ctx, &relayv1.ListPersonasRequest{})
	if connect.CodeOf(err) == connect.CodeUnimplemented { // a relay without contacts has none to change
		return nil
	} else if err != nil {
		return err
	}
	var errs []error
	for _, p := range res.Personas {
		if p.MachineId != machineID || !slices.Contains(drops, p.ProjectId) {
			continue
		}
		next := proto.Clone(p).(*identityv1.Persona)
		next.ProjectId = keep
		saved, err := c.SavePersona(ctx, &relayv1.SavePersonaRequest{Persona: next})
		if err != nil {
			errs = append(errs, fmt.Errorf("contact %s: %w", p.PersonaId, err))
			continue
		}
		if p.SessionId != "" && saved.Persona.GetSessionId() != p.SessionId {
			if _, err := c.BindPersonaSession(ctx, &relayv1.BindPersonaSessionRequest{PersonaId: p.PersonaId, SessionId: p.SessionId}); err != nil {
				errs = append(errs, fmt.Errorf("contact %s: %w", p.PersonaId, err))
			}
		}
	}
	return errors.Join(errs...)
}

// repointedIDs is a grant's project ids (ids, on machines) once the projects
// drops on machineID are merged into keep: others are the projects on the
// other machines, away the machines that did not answer. clash: keep is a
// project on another machine the grant may use, so it is not added (nor a
// merged id taken out); unsure: a machine it may use did not answer, so
// what that machine may have is left as it was.
func repointedIDs(ids, machines []string, machineID, keep string, drops []string, others map[string]map[string]bool, away map[string]bool) (out []string, clash, unsure bool) {
	elsewhere := func(id string) (has, unsure bool) {
		for m, there := range others {
			if m != machineID && mayUseMachine(machines, m) && there[id] {
				return true, false
			}
		}
		for m := range away {
			if m != machineID && mayUseMachine(machines, m) {
				return false, true
			}
		}
		return false, false
	}
	out = slices.Clone(ids)
	if !slices.Contains(out, keep) {
		switch has, u := elsewhere(keep); {
		case u:
			unsure = true
		case has:
			clash = true
		default:
			out = append(out, keep)
		}
	}
	if slices.Contains(out, keep) {
		out = slices.DeleteFunc(out, func(id string) bool {
			if !slices.Contains(drops, id) {
				return false
			}
			has, u := elsewhere(id)
			unsure = unsure || u
			return !has && !u
		})
	}
	return out, clash, unsure
}

func mayUseMachine(machines []string, m string) bool {
	return slices.Contains(machines, "*") || slices.Contains(machines, m)
}

func hasAnyOf(ids, of []string) bool {
	return slices.ContainsFunc(ids, func(id string) bool { return slices.Contains(of, id) })
}
