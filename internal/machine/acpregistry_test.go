package machine

import "testing"

// Pi, oh-my-pi and ZCode run the model they were started with: they claim
// no model switch within a session (工单 #297 条目 32).
func TestNativeAgentsClaimNoModelSwitchInSession(t *testing.T) {
	for _, name := range []string{"pi", "omp", "zcode"} {
		if c := defaultCapabilitiesFor(name, nil); c.SwitchModelInSession || c.Steer || c.Fork || c.Images {
			t.Errorf("%s claims more than it does: %+v", name, c)
		}
	}
}
