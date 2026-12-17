package relay

import (
	"context"
	"database/sql"
	"errors"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
)

// BotDirectionStore keeps the owner's bot-to-bot directional permission policy (#257).
type BotDirectionStore interface {
	BotDirections(ownerID string) (StoredCard, bool, error)
	PutBotDirections(ownerID string, d StoredCard) error
}

const metaBotDirectionsKey = "bot_directions"

var _ BotDirectionStore = (*Store)(nil)
var _ BotDirectionStore = (*memoryMessages)(nil)

func (s *Store) PutBotDirections(_ string, d StoredCard) error {
	raw, err := proto.Marshal(&relayv1.BotDirections{Policy: d.Card, DeviceCert: d.DeviceCert})
	if err != nil {
		return err
	}
	_, err = s.db.Exec(`INSERT INTO meta (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value`,
		metaBotDirectionsKey, raw)
	return err
}

func (s *Store) BotDirections(string) (StoredCard, bool, error) {
	var raw []byte
	err := s.db.QueryRow(`SELECT value FROM meta WHERE key = ?`, metaBotDirectionsKey).Scan(&raw)
	if errors.Is(err, sql.ErrNoRows) {
		return StoredCard{}, false, nil
	}
	if err != nil {
		return StoredCard{}, false, err
	}
	bd := &relayv1.BotDirections{}
	if err := proto.Unmarshal(raw, bd); err != nil {
		return StoredCard{}, false, err
	}
	return StoredCard{Card: bd.Policy, DeviceCert: bd.DeviceCert}, true, nil
}

func (m *memoryMessages) PutBotDirections(ownerID string, d StoredCard) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.botDirs == nil {
		m.botDirs = map[string]StoredCard{}
	}
	m.botDirs[ownerID] = d
	return nil
}

func (m *memoryMessages) BotDirections(ownerID string) (StoredCard, bool, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	d, ok := m.botDirs[ownerID]
	return d, ok, nil
}

func (s *Server) botDirectionStore() BotDirectionStore {
	if bs, ok := s.store.(BotDirectionStore); ok {
		return bs
	}
	if bs, ok := s.messageStore().(BotDirectionStore); ok {
		return bs
	}
	return nil
}

// GetBotDirections returns the owner's bot-to-bot directional permission policy (#257).
func (o *ownerControl) GetBotDirections(ctx context.Context, _ *relayv1.GetBotDirectionsRequest) (*relayv1.GetBotDirectionsResponse, error) {
	p := peerFrom(ctx)
	t := p.t
	if p.deviceCert == nil {
		return nil, errf(connect.CodePermissionDenied, "only one of the owner's devices reads bot directions")
	}
	bs := o.s.botDirectionStore()
	if bs == nil {
		return &relayv1.GetBotDirectionsResponse{}, nil
	}
	d, ok, err := bs.BotDirections(t.ownerID)
	if err != nil {
		return nil, err
	}
	if !ok {
		return &relayv1.GetBotDirectionsResponse{}, nil
	}
	return &relayv1.GetBotDirectionsResponse{
		BotDirections: &relayv1.BotDirections{Policy: d.Card, DeviceCert: d.DeviceCert},
	}, nil
}

// PublishBotDirections stores the owner's signed bot-to-bot directional permission
// policy unless a newer one is already stored (#257).
func (o *ownerControl) PublishBotDirections(ctx context.Context, req *relayv1.PublishBotDirectionsRequest) (*relayv1.PublishBotDirectionsResponse, error) {
	p := peerFrom(ctx)
	t := p.t
	if p.deviceCert == nil {
		return nil, errf(connect.CodePermissionDenied, "only one of the owner's devices signs bot directions")
	}
	signed := req.GetBotDirections().GetPolicy()
	pol, err := t.trust.VerifyBotDirections(signed, p.deviceCert)
	if err != nil {
		return nil, errf(connect.CodeInvalidArgument, err.Error())
	}
	bs := o.s.botDirectionStore()
	if bs == nil {
		return nil, errf(connect.CodeUnimplemented, "this relay does not store bot directions")
	}
	o.s.boundaryMu.Lock()
	defer o.s.boundaryMu.Unlock()
	if cur, ok, err := bs.BotDirections(t.ownerID); err != nil {
		return nil, err
	} else if ok {
		// Verified when it was kept: its time stands even once its device
		// no longer verifies, or an older one would replace it (工单 #297).
		have := &identityv1.BotDirectionPolicy{}
		if identity.Unverified(cur.Card, have) == nil && have.IssuedAt.AsTime().After(pol.IssuedAt.AsTime()) {
			return nil, errf(connect.CodeFailedPrecondition, "a newer bot directions policy is kept")
		}
	}
	if err := bs.PutBotDirections(t.ownerID, StoredCard{Card: signed, DeviceCert: p.deviceCert}); err != nil {
		return nil, err
	}
	return &relayv1.PublishBotDirectionsResponse{}, nil
}

// MessageStatus returns post-office delivery status for message ids so the owner's
// Bot Comms ledger can display live delivered/read/replied/offline states (#257).
func (o *ownerControl) MessageStatus(ctx context.Context, req *relayv1.MessageStatusRequest) (*relayv1.MessageStatusResponse, error) {
	p := peerFrom(ctx)
	t := p.t
	if p.deviceCert == nil {
		return nil, errf(connect.CodePermissionDenied, "only one of the owner's devices reads message status")
	}
	ids := req.GetMessageIds()
	if len(ids) == 0 {
		return &relayv1.MessageStatusResponse{}, nil
	}
	if len(ids) > 200 {
		ids = ids[:200]
	}
	states, err := o.s.messageStore().MessageStates(t.ownerID, ids)
	if err != nil {
		return nil, err
	}
	out := make([]*relayv1.MessageState, 0, len(ids))
	for _, id := range ids {
		st, ok := states[id]
		if !ok {
			out = append(out, &relayv1.MessageState{MessageId: id, State: "unknown"})
			continue
		}
		var ts *timestamppb.Timestamp
		if !st.At.IsZero() {
			ts = timestamppb.New(st.At)
		}
		out = append(out, &relayv1.MessageState{MessageId: id, State: st.State, At: ts})
	}
	return &relayv1.MessageStatusResponse{States: out}, nil
}

var _ = time.Now
var _ = (*identityv1.Signed)(nil)
