package owner

import (
	"context"
	"slices"
	"strings"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/internal/peer"
	"github.com/samir2015dzh/aide/pkg/identity"
)

const kBotDirections = "bot_directions_v1"

// GetBotDirections returns the owner's directional bot-to-bot messaging policy (工单 #257).
// Default is allow-all (empty disabled list).
func (o *Owner) GetBotDirections(ctx context.Context) (*localv1.GetBotDirectionsResponse, error) {
	pol := o.loadBotDirections(ctx)
	return &localv1.GetBotDirectionsResponse{
		Disabled:  pol.GetDisabled(),
		UpdatedAt: pol.GetIssuedAt(),
	}, nil
}

func (o *Owner) loadBotDirections(ctx context.Context) *identityv1.BotDirectionPolicy {
	o.botDirMu.Lock()
	defer o.botDirMu.Unlock()

	if c, _, err := o.control(ctx); err == nil && c != nil {
		if res, err := c.GetBotDirections(ctx, &relayv1.GetBotDirectionsRequest{}); err == nil && res != nil && res.GetBotDirections().GetPolicy() != nil {
			bd := res.GetBotDirections()
			o.mu.Lock()
			trust := o.trust
			o.mu.Unlock()
			var pol *identityv1.BotDirectionPolicy
			if trust != nil {
				pol, _ = trust.VerifyBotDirections(bd.Policy, bd.DeviceCert)
			} else {
				var p identityv1.BotDirectionPolicy
				if identity.Unverified(bd.Policy, &p) == nil {
					pol = &p
				}
			}
			if pol != nil {
				if b, err := proto.Marshal(pol); err == nil {
					_ = o.st.set(kBotDirections, b)
				}
				return pol
			}
		}
	}
	if b, _ := o.st.get(kBotDirections); len(b) > 0 {
		var pol identityv1.BotDirectionPolicy
		if proto.Unmarshal(b, &pol) == nil {
			return &pol
		}
	}
	return &identityv1.BotDirectionPolicy{}
}

// SetBotDirections updates the directional bot-to-bot matrix, signs it with this device's
// key, persists it locally, and publishes it to the relay so every machine & agent sees it (工单 #257).
func (o *Owner) SetBotDirections(ctx context.Context, req *localv1.SetBotDirectionsRequest) (*localv1.SetBotDirectionsResponse, error) {
	if req == nil {
		return nil, connect.NewError(connect.CodeInvalidArgument, nil)
	}
	cur := o.loadBotDirections(ctx)

	o.botDirMu.Lock()
	defer o.botDirMu.Unlock()

	disabledMap := map[string]*identityv1.BotDirection{}
	dirKey := func(from, to string) string {
		return identity.NormalizeBotKey(from) + "->" + identity.NormalizeBotKey(to)
	}

	if req.Replace {
		for _, d := range req.ReplaceDisabled {
			f, t := identity.NormalizeBotKey(d.GetFromBotKey()), identity.NormalizeBotKey(d.GetToBotKey())
			if f != "" && t != "" {
				disabledMap[dirKey(f, t)] = &identityv1.BotDirection{FromBotKey: f, ToBotKey: t}
			}
		}
	} else {
		for _, d := range cur.GetDisabled() {
			f, t := identity.NormalizeBotKey(d.GetFromBotKey()), identity.NormalizeBotKey(d.GetToBotKey())
			if f != "" && t != "" {
				disabledMap[dirKey(f, t)] = &identityv1.BotDirection{FromBotKey: f, ToBotKey: t}
			}
		}
	}

	if req.AllowAllLocal {
		localMID := strings.TrimSpace(req.LocalMachineId)
		if localMID == "" {
			if l := o.local(); l != nil {
				localMID = l.MachineID()
			}
		}
		if localMID != "" {
			prefix := "m:" + strings.ToLower(localMID) + "/"
			for k, d := range disabledMap {
				if strings.HasPrefix(d.FromBotKey, prefix) && strings.HasPrefix(d.ToBotKey, prefix) {
					delete(disabledMap, k)
				}
			}
		}
	}

	for _, d := range req.Enable {
		delete(disabledMap, dirKey(d.GetFromBotKey(), d.GetToBotKey()))
	}
	for _, d := range req.Disable {
		f, t := identity.NormalizeBotKey(d.GetFromBotKey()), identity.NormalizeBotKey(d.GetToBotKey())
		if f != "" && t != "" {
			disabledMap[dirKey(f, t)] = &identityv1.BotDirection{FromBotKey: f, ToBotKey: t}
		}
	}

	disabled := make([]*identityv1.BotDirection, 0, len(disabledMap))
	for _, d := range disabledMap {
		disabled = append(disabled, d)
	}
	slices.SortFunc(disabled, func(a, b *identityv1.BotDirection) int {
		if c := strings.Compare(a.FromBotKey, b.FromBotKey); c != 0 {
			return c
		}
		return strings.Compare(a.ToBotKey, b.ToBotKey)
	})

	o.mu.Lock()
	ownerID, dev, cert := o.ownerID, o.device, o.deviceCert
	o.mu.Unlock()

	pol := &identityv1.BotDirectionPolicy{
		OwnerId:  ownerID,
		Disabled: disabled,
		IssuedAt: timestamppb.Now(),
	}
	if b, err := proto.Marshal(pol); err == nil {
		_ = o.st.set(kBotDirections, b)
	}
	if dev != nil && cert != nil {
		signed, err := identity.Sign(pol, dev)
		if err != nil {
			return nil, err
		}
		if c, _, err := o.control(ctx); err == nil && c != nil {
			if _, err := c.PublishBotDirections(ctx, &relayv1.PublishBotDirectionsRequest{
				BotDirections: &relayv1.BotDirections{
					Policy:     signed,
					DeviceCert: cert,
				},
			}); err != nil && connect.CodeOf(err) != connect.CodeUnimplemented {
				return nil, err
			}
		}
	}
	return &localv1.SetBotDirectionsResponse{
		Disabled:  pol.Disabled,
		UpdatedAt: pol.IssuedAt,
	}, nil
}

// isBotDirectionAllowed evaluates the current bot direction policy (default: allow all).
func (o *Owner) isBotDirectionAllowed(ctx context.Context, fromKey, toKey string) bool {
	pol := o.loadBotDirections(ctx)
	return identity.IsBotDirectionAllowed(pol, fromKey, toKey)
}

// ListBotComms builds a unified ledger of bot-to-bot messages across rooms and sessions,
// enriched with live delivery status, offline awareness, directional blocks, and reply links (工单 #257).
func (o *Owner) ListBotComms(ctx context.Context, req *localv1.ListBotCommsRequest) (*localv1.ListBotCommsResponse, error) {
	pol := o.loadBotDirections(ctx)
	onlineMachines := map[string]bool{}
	machineNames := map[string]string{}
	if machines, err := o.ListMachines(ctx); err == nil {
		for _, m := range machines {
			onlineMachines[m.MachineId] = m.Online
			machineNames[m.MachineId] = m.MachineName
		}
	}
	onlineClients := map[string]bool{}
	clientNames := map[string]string{}
	if clients, err := o.ListClients(ctx); err == nil {
		for _, c := range clients {
			onlineClients[c.ClientId] = c.Online || c.Recent
			clientNames[c.ClientId] = c.Label
		}
	}

	entriesByID := map[string]*localv1.BotCommEntry{}
	var order []*localv1.BotCommEntry
	addEntry := func(e *localv1.BotCommEntry) {
		if e == nil {
			return
		}
		if e.MessageId != "" {
			if existing, ok := entriesByID[e.MessageId]; ok {
				if existing.DeliveryState == "" || existing.DeliveryState == "pending" {
					existing.DeliveryState = e.DeliveryState
				}
				return
			}
			entriesByID[e.MessageId] = e
		}
		order = append(order, e)
	}

	isRecipientOnline := func(toKey string) bool {
		k := identity.NormalizeBotKey(toKey)
		if strings.HasPrefix(k, "m:") {
			mid, _, _ := strings.Cut(strings.TrimPrefix(k, "m:"), "/")
			return onlineMachines[mid]
		}
		if strings.HasPrefix(k, "c:") {
			cid, _, _ := strings.Cut(strings.TrimPrefix(k, "c:"), "/")
			return onlineClients[cid]
		}
		return true
	}

	extractMachine := func(botKey string) string {
		k := identity.NormalizeBotKey(botKey)
		if strings.HasPrefix(k, "m:") {
			mid, _, _ := strings.Cut(strings.TrimPrefix(k, "m:"), "/")
			return mid
		}
		return ""
	}

	// 1. Gather room exchanges (shadow rooms + multi-bot rooms).
	if roomsRes, err := o.ListRooms(ctx); err == nil {
		for _, rm := range roomsRes.GetRooms() {
			memberByKey := map[string]*machinev1.RoomMember{}
			for _, m := range rm.Members {
				memberByKey[m.BotKey] = m
			}
			msgsRes, merr := onDSHMachine(ctx, o, rm.HostMachineId,
				func(l *machine.Local) (*machinev1.ListRoomMessagesResponse, error) {
					return l.ListRoomMessages(&machinev1.ListRoomMessagesRequest{RoomId: rm.RoomId, Limit: 80})
				},
				func(n *peer.Machine) (*machinev1.ListRoomMessagesResponse, error) {
					return n.Admin.ListRoomMessages(ctx, &machinev1.ListRoomMessagesRequest{RoomId: rm.RoomId, Limit: 80})
				})
			if merr != nil {
				continue
			}
			var lastBotMsgID string
			var lastBotKey string
			for _, msg := range msgsRes.GetMessages() {
				if msg.From == "" || msg.From == "owner" || msg.From == "system" {
					continue
				}
				fromKey := msg.From
				fromMID := extractMachine(fromKey)
				targets := slices.Clone(msg.Mentions)
				if len(targets) == 0 {
					for _, m := range rm.Members {
						if m.BotKey != fromKey {
							targets = append(targets, m.BotKey)
						}
					}
				}
				if len(targets) == 0 {
					targets = []string{""}
				}
				for _, toKey := range targets {
					toMID := extractMachine(toKey)
					state := "delivered"
					detail := ""
					if toKey != "" && !identity.IsBotDirectionAllowed(pol, fromKey, toKey) {
						state = "blocked"
						detail = "direction_disabled"
					} else if toKey != "" && !isRecipientOnline(toKey) {
						state = "offline"
						detail = "recipient offline"
					}
					toName := toKey
					if tm, ok := memberByKey[toKey]; ok && tm.Name != "" {
						toName = tm.Name
					}
					inReplyTo := msg.InReplyTo
					if inReplyTo == "" && lastBotMsgID != "" && lastBotKey != "" && lastBotKey != fromKey && (toKey == lastBotKey || len(rm.Members) == 2) {
						inReplyTo = lastBotMsgID
					}
					mid := msg.MessageId
					if len(targets) > 1 {
						mid = msg.MessageId + ":" + toKey
					}
					addEntry(&localv1.BotCommEntry{
						MessageId:      mid,
						FromBotKey:     fromKey,
						FromName:       firstNonEmpty(msg.FromName, fromKey),
						FromMachineId:  fromMID,
						ToBotKey:       toKey,
						ToName:         toName,
						ToMachineId:    toMID,
						Text:           msg.Text,
						At:             msg.At,
						DeliveryState:  state,
						DeliveryDetail: detail,
						InReplyTo:      inReplyTo,
						RoomId:         rm.RoomId,
						CrossMachine:   fromMID != "" && toMID != "" && fromMID != toMID,
					})
				}
				lastBotMsgID = msg.MessageId
				lastBotKey = fromKey
			}
		}
	}

	// 2. Gather session-level MessageSent & MessageReceived events across recent sessions.
	if sessRes, err := o.ListSessions(ctx, &localv1.ListSessionsRequest{Limit: 40}); err == nil {
		for _, s := range sessRes.GetSessions() {
			evsRes, err := o.ListSessionEvents(ctx, &sessionv1.ListEventsRequest{SessionId: s.SessionId, Limit: 60})
			if err != nil {
				continue
			}
			selfKey := "m:" + s.MachineId + "/" + s.Agent
			selfName := s.Agent
			if mn := machineNames[s.MachineId]; mn != "" {
				selfName = s.Agent + "@" + mn
			}
			for _, ev := range evsRes.GetEvents() {
				if ms := ev.GetMessageSent(); ms != nil {
					toKey := normalizeAddressToBotKey(ms.To)
					toMID := extractMachine(toKey)
					state := "delivered"
					detail := ""
					if !identity.IsBotDirectionAllowed(pol, selfKey, toKey) {
						state = "blocked"
						detail = "direction_disabled"
					} else if !isRecipientOnline(toKey) {
						state = "offline"
						detail = "recipient offline"
					}
					addEntry(&localv1.BotCommEntry{
						MessageId:      ms.MessageId,
						FromBotKey:     selfKey,
						FromName:       selfName,
						FromMachineId:  s.MachineId,
						ToBotKey:       toKey,
						ToName:         firstNonEmpty(ms.ToName, clientNames[strings.TrimPrefix(toKey, "c:")], toKey),
						ToMachineId:    toMID,
						Text:           ms.Text,
						At:             ev.Ts,
						DeliveryState:  state,
						DeliveryDetail: detail,
						InReplyTo:      ms.InReplyTo,
						SessionId:      s.SessionId,
						CrossMachine:   toMID != "" && toMID != s.MachineId,
					})
				}
				if mr := ev.GetMessageReceived(); mr != nil {
					fromKey := normalizeAddressToBotKey(mr.From)
					fromMID := extractMachine(fromKey)
					addEntry(&localv1.BotCommEntry{
						MessageId:     mr.MessageId,
						FromBotKey:    fromKey,
						FromName:      firstNonEmpty(mr.FromName, clientNames[strings.TrimPrefix(fromKey, "c:")], fromKey),
						FromMachineId: fromMID,
						ToBotKey:      selfKey,
						ToName:        selfName,
						ToMachineId:   s.MachineId,
						Text:          mr.Text,
						At:            ev.Ts,
						DeliveryState: "read",
						InReplyTo:     mr.InReplyTo,
						SessionId:     s.SessionId,
						CrossMachine:  fromMID != "" && fromMID != s.MachineId,
					})
				}
			}
		}
	}

	// 3. Query relay MessageStatus for msg_* ids to get real read/delivered/queued states.
	var msgIDs []string
	for _, e := range order {
		if strings.HasPrefix(e.MessageId, "msg_") {
			msgIDs = append(msgIDs, e.MessageId)
		}
	}
	if len(msgIDs) > 0 {
		if c, _, err := o.control(ctx); err == nil && c != nil {
			sctx, cancel := context.WithTimeout(ctx, 5*time.Second)
			stRes, serr := c.MessageStatus(sctx, &relayv1.MessageStatusRequest{MessageIds: msgIDs})
			cancel()
			if serr == nil && stRes != nil {
				for _, info := range stRes.States {
					e := entriesByID[info.MessageId]
					if e == nil || e.DeliveryState == "blocked" {
						continue
					}
					switch info.State {
					case "handled", "handed", "taken":
						e.DeliveryState = "read"
					case "refused", "held":
						e.DeliveryState = "blocked"
						e.DeliveryDetail = info.State
					case "waiting":
						if !isRecipientOnline(e.ToBotKey) {
							e.DeliveryState = "offline"
						} else {
							e.DeliveryState = "delivered"
						}
					}
				}
			}
		}
	}

	// 4. Link replies: populate reply_message_ids and mark parent "replied".
	for _, e := range order {
		if e.InReplyTo != "" {
			if parent, ok := entriesByID[e.InReplyTo]; ok {
				if !slices.Contains(parent.ReplyMessageIds, e.MessageId) {
					parent.ReplyMessageIds = append(parent.ReplyMessageIds, e.MessageId)
				}
				if parent.DeliveryState != "blocked" {
					parent.DeliveryState = "replied"
				}
			}
		}
	}

	// 5. Filter & sort newest-first.
	filterBot := identity.NormalizeBotKey(req.GetBotKey())
	crossOnly := req.GetCrossMachineOnly()
	var out []*localv1.BotCommEntry
	for _, e := range order {
		if crossOnly && !e.CrossMachine {
			continue
		}
		if filterBot != "" &&
			identity.NormalizeBotKey(e.FromBotKey) != filterBot &&
			identity.NormalizeBotKey(e.ToBotKey) != filterBot {
			continue
		}
		out = append(out, e)
	}
	slices.SortFunc(out, func(a, b *localv1.BotCommEntry) int {
		return b.At.AsTime().Compare(a.At.AsTime())
	})
	limit := int(req.GetLimit())
	if limit <= 0 || limit > 200 {
		limit = 100
	}
	if len(out) > limit {
		out = out[:limit]
	}
	return &localv1.ListBotCommsResponse{Entries: out}, nil
}

func normalizeAddressToBotKey(addr string) string {
	addr = strings.TrimSpace(addr)
	if addr == "" {
		return ""
	}
	if strings.HasPrefix(addr, "m:") || strings.HasPrefix(addr, "c:") {
		return addr
	}
	if strings.HasPrefix(addr, "m_") {
		return "m:" + addr
	}
	if strings.HasPrefix(addr, "c_") {
		return "c:" + addr
	}
	return addr
}

func firstNonEmpty(vals ...string) string {
	for _, v := range vals {
		if s := strings.TrimSpace(v); s != "" {
			return s
		}
	}
	return ""
}
