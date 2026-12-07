package machine

import "testing"

// TestStatusOffersNoDirectAddrs: the machine tells no one an address of
// its own to reach it by, owner's devices included: it is reached through
// the relay, or from its own computer (工单 #252).
func TestStatusOffersNoDirectAddrs(t *testing.T) {
	n := openPlainMachine(t)
	defer n.Close()
	for _, p := range []*Principal{{Kind: PrincipalOwner}, {Kind: PrincipalClient, ClientID: "c1"}, nil} {
		if got := n.statusFor(p).GetDirectAddrs(); len(got) != 0 {
			t.Fatalf("principal %#v is offered direct_addrs %v", p, got)
		}
	}
}
