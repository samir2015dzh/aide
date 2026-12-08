package identity

import (
	"errors"
	"fmt"
	"strings"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
)

// VerifyBotDirections checks the owner's bot-to-bot directional permission
// policy (工单 #257): signed by one of the owner's trusted devices for this
// owner. Default behavior is open (allow all); disabled lists only the
// directed pairs the owner explicitly turned off.
func (t *Trust) VerifyBotDirections(policy, deviceCert *identityv1.Signed) (*identityv1.BotDirectionPolicy, error) {
	_, dev, err := t.VerifyDeviceCert(deviceCert)
	if err != nil {
		return nil, fmt.Errorf("bot directions: %w", err)
	}
	p := &identityv1.BotDirectionPolicy{}
	if err := VerifyWith(policy, dev, p); err != nil {
		return nil, fmt.Errorf("bot directions: %w", err)
	}
	if p.OwnerId != t.ownerID {
		return nil, errors.New("bot directions: wrong owner")
	}
	if p.IssuedAt == nil {
		return nil, errors.New("bot directions: no issued_at")
	}
	if len(p.Disabled) > 2000 {
		return nil, errors.New("bot directions: more than 2000 disabled rules")
	}
	for _, d := range p.Disabled {
		if strings.TrimSpace(d.GetFromBotKey()) == "" || strings.TrimSpace(d.GetToBotKey()) == "" {
			return nil, errors.New("bot directions: empty bot key")
		}
	}
	return p, nil
}

// NormalizeBotKey canonicalizes a bot address or key for directional matching:
// "c_abc" -> "c:c_abc", "c_abc/bot" -> "c:c_abc/bot", "m:m1/claude" stays as-is.
func NormalizeBotKey(k string) string {
	k = strings.TrimSpace(k)
	if k == "" {
		return ""
	}
	if strings.HasPrefix(k, "c:") || strings.HasPrefix(k, "m:") {
		return k
	}
	if strings.HasPrefix(k, "c_") {
		return "c:" + k
	}
	return k
}

// IsBotDirectionAllowed reports whether messages from fromBotKey to toBotKey
// are permitted under policy (工单 #257). Nil policy or empty disabled list
// allows all directions, preserving Aide's open default.
func IsBotDirectionAllowed(policy *identityv1.BotDirectionPolicy, fromBotKey, toBotKey string) bool {
	if policy == nil || len(policy.Disabled) == 0 {
		return true
	}
	from := NormalizeBotKey(fromBotKey)
	to := NormalizeBotKey(toBotKey)
	if from == "" || to == "" {
		return true
	}
	fromBase := baseBotKey(from)
	toBase := baseBotKey(to)
	for _, d := range policy.Disabled {
		df := NormalizeBotKey(d.GetFromBotKey())
		dt := NormalizeBotKey(d.GetToBotKey())
		if (df == from || df == fromBase) && (dt == to || dt == toBase) {
			return false
		}
	}
	return true
}

func baseBotKey(k string) string {
	if strings.HasPrefix(k, "c:") {
		if idx := strings.IndexByte(k, '/'); idx > 0 {
			return k[:idx]
		}
	}
	return k
}
