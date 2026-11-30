package machine

import (
	"encoding/json"
	"errors"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
)

// The name Aide gives a coding agent for itself (工单 #187), when the owner
// set one: Antigravity's server offers its models other than Gemini only to
// the clients it lists by name, T3 Code among them, and the owner may have
// Aide connect to it as T3 Code, as T3 Code itself does. Off unless set;
// kept here, with the agent, and shown in its status.

const kAgentClientNames = "agent_client_names"

// clientNamer is a provider whose name for Aide can be set
// (acp.Provider.SetClientName).
type clientNamer interface {
	SetClientName(name string) error
}

func (n *Machine) loadAgentClientNames() {
	n.clientNames = map[string]string{}
	if b, err := n.st.Get(kAgentClientNames); err == nil && b != nil {
		json.Unmarshal(b, &n.clientNames)
	}
	for agent, name := range n.clientNames {
		if c, ok := n.provider(agent).(clientNamer); ok {
			if err := c.SetClientName(name); err != nil {
				n.log.Warn("a client name kept for an agent is not one it takes", "agent", agent, "err", err)
			}
		}
	}
}

// setAgentClientName sets the name Aide gives a coding agent from its next
// process on ("" Aide's own), and checks it again: what it offers can
// change with the name.
func (n *Machine) setAgentClientName(c *identityv1.SetAgentClientName) error {
	p := n.provider(c.GetAgent())
	cn, ok := p.(clientNamer)
	if c.GetAgent() == "" || p == nil || !ok {
		return errors.New("no coding agent here that takes another client name")
	}
	if err := cn.SetClientName(c.ClientName); err != nil {
		return err
	}
	n.mu.Lock()
	if c.ClientName == "" {
		delete(n.clientNames, c.Agent)
	} else {
		n.clientNames[c.Agent] = c.ClientName
	}
	b, err := json.Marshal(n.clientNames)
	n.mu.Unlock()
	if err != nil {
		return err
	}
	if err := n.st.Set(kAgentClientNames, b); err != nil {
		return err
	}
	n.recheck(c.Agent, p)
	n.kickStatus()
	return nil
}
