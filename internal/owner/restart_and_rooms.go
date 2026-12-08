package owner

import (
	"context"
	"strings"

	"connectrpc.com/connect"
	"github.com/oklog/ulid/v2"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/internal/peer"
	"github.com/samir2015dzh/aide/internal/reason"
	"github.com/samir2015dzh/aide/pkg/identity"
)

// RestartSession terminates and relaunches a session's engine process on its
// machine while keeping the session's history and workspace intact (工单 #258).
func (o *Owner) RestartSession(ctx context.Context, id string) (*sessionv1.RestartSessionResponse, error) {
	if l := o.localSession(id); l != nil {
		return l.RestartSession(ctx, id)
	}
	n, err := o.sessionMachine(ctx, id)
	if err != nil {
		return nil, err
	}
	res, err := n.Session.RestartSession(ctx, &sessionv1.RestartSessionRequest{SessionId: id})
	if err != nil {
		return nil, err
	}
	if res.GetSession() != nil {
		o.rep.sessionWritten(id, res.Session, false)
	}
	return res, nil
}

// PauseRoom pauses a roundtable room's active discussion run (工单 #256).
func (o *Owner) PauseRoom(ctx context.Context, req *localv1.RoomRef) (*machinev1.Room, error) {
	return onDSHMachine(ctx, o, req.MachineId,
		func(l *machine.Local) (*machinev1.Room, error) { return l.PauseRoom(ctx, req.RoomId) },
		func(n *peer.Machine) (*machinev1.Room, error) {
			return n.Admin.PauseRoom(ctx, &machinev1.PauseRoomRequest{RoomId: req.RoomId})
		})
}

// ResumeRoom resumes a paused roundtable room's discussion run (工单 #256).
func (o *Owner) ResumeRoom(ctx context.Context, req *localv1.RoomRef) (*machinev1.Room, error) {
	return onDSHMachine(ctx, o, req.MachineId,
		func(l *machine.Local) (*machinev1.Room, error) { return l.ResumeRoom(ctx, req.RoomId) },
		func(n *peer.Machine) (*machinev1.Room, error) {
			return n.Admin.ResumeRoom(ctx, &machinev1.ResumeRoomRequest{RoomId: req.RoomId})
		})
}

// RevealIndependentRound reveals withheld peer responses in an independent blind-review
// room round and posts the aggregated summary (工单 #256).
func (o *Owner) RevealIndependentRound(ctx context.Context, req *localv1.RoomRef) (*machinev1.Room, error) {
	return onDSHMachine(ctx, o, req.MachineId,
		func(l *machine.Local) (*machinev1.Room, error) { return l.RevealIndependentRound(ctx, req.RoomId) },
		func(n *peer.Machine) (*machinev1.Room, error) {
			return n.Admin.RevealIndependentRound(ctx, &machinev1.RevealIndependentRoundRequest{RoomId: req.RoomId})
		})
}

// lookupSavedAgent fetches a Saved Agent / Persona recipe from the relay (工单 #267).
func (o *Owner) lookupSavedAgent(ctx context.Context, id string) (*identityv1.Persona, error) {
	id = strings.TrimSpace(id)
	if id == "" {
		return nil, nil
	}
	c, err := o.personaControl(ctx)
	if err != nil {
		return nil, err
	}
	res, err := c.ListPersonas(ctx, &relayv1.ListPersonasRequest{})
	if err != nil {
		return nil, contactsErr(err)
	}
	for _, p := range res.GetPersonas() {
		if p.PersonaId == id {
			return p, nil
		}
	}
	return nil, connect.NewError(connect.CodeNotFound, reason.New(connect.CodeNotFound, "saved_agent_not_found", "saved agent not found: "+id))
}

// resolveRoomMembers expands any Saved Agent references on CreateRoomMember entries
// and, for topic rooms (parent_room_id != ""), copies parent members if omitted (工单 #256/#267).
func (o *Owner) prepareCreateRoom(ctx context.Context, req *localv1.CreateRoomRequest, machines []*localv1.Machine) (host *localv1.Machine, out *machinev1.CreateRoomRequest, err error) {
	host = machines[0]
	if want := strings.TrimSpace(req.HostMachineId); want != "" {
		for _, m := range machines {
			if m.MachineId == want {
				host = m
				break
			}
		}
	}

	members := make([]*machinev1.CreateRoomMember, 0, len(req.Members))
	for _, m := range req.Members {
		cp := &machinev1.CreateRoomMember{
			BotKey:       m.BotKey,
			Name:         m.Name,
			ProjectId:    m.ProjectId,
			SavedAgentId: m.SavedAgentId,
		}
		if cp.SavedAgentId != "" {
			if sa, err := o.lookupSavedAgent(ctx, cp.SavedAgentId); err == nil && sa != nil {
				if cp.BotKey == "" && sa.MachineId != "" && sa.Agent != "" {
					cp.BotKey = "m:" + sa.MachineId + "/" + sa.Agent
				}
				if cp.Name == "" {
					cp.Name = sa.Name
				}
				if cp.ProjectId == "" {
					cp.ProjectId = sa.ProjectId
				}
			}
		}
		members = append(members, cp)
	}

	// If creating a topic under an existing room and no members were specified, inherit them
	// from the parent room and host the topic on the parent's host machine (工单 #256).
	if parentID := strings.TrimSpace(req.ParentRoomId); parentID != "" && len(members) == 0 {
		if listed, lerr := o.ListRooms(ctx); lerr == nil {
			for _, rm := range listed.GetRooms() {
				if rm.RoomId == parentID {
					for _, m := range machines {
						if m.MachineId == rm.HostMachineId {
							host = m
							break
						}
					}
					for _, pm := range rm.Members {
						members = append(members, &machinev1.CreateRoomMember{
							BotKey:       pm.BotKey,
							Name:         pm.Name,
							ProjectId:    pm.ProjectId,
							SavedAgentId: pm.SavedAgentId,
						})
					}
					break
				}
			}
		}
	}

	r := &machinev1.CreateRoomRequest{
		Name:           req.Name,
		Members:        members,
		Mode:           req.Mode,
		MaxRounds:      req.MaxRounds,
		DefaultSpeaker: req.DefaultSpeaker,
		SpeakerOrder:   req.SpeakerOrder,
		ParentRoomId:   req.ParentRoomId,
		TopicTitle:     req.TopicTitle,
	}
	c := &identityv1.RoomCharter{
		OwnerId:       o.ownerID,
		RoomId:        "room_" + strings.ToLower(ulid.Make().String()),
		HostMachineId: host.MachineId,
		IssuedAt:      timestamppb.Now(),
	}
	for _, m := range members {
		if mid, agent, ok := strings.Cut(strings.TrimPrefix(m.BotKey, "m:"), "/"); ok && strings.HasPrefix(m.BotKey, "m:") {
			c.Members = append(c.Members, &identityv1.RoomCharterMember{
				MachineId: mid,
				Agent:     agent,
				ProjectId: m.ProjectId,
			})
		}
	}
	if len(c.Members) > 0 {
		o.mu.Lock()
		dev, cert := o.device, o.deviceCert
		o.mu.Unlock()
		if dev == nil {
			return nil, nil, reason.New(connect.CodeFailedPrecondition, "cannot_sign_charter", "this device can't sign a room's charter: it is not one of the owner's devices")
		}
		signed, serr := identity.Sign(c, dev)
		if serr != nil {
			return nil, nil, serr
		}
		r.Charter, r.CharterDeviceCert = signed, cert
	}
	return host, r, nil
}
