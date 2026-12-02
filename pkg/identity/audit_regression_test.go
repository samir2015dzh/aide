package identity

import (
	"sync"
	"testing"

	"google.golang.org/protobuf/proto"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
)

func TestAcceptRootChainRejectsTamperedPrefixAndAllowsConcurrentSameChain(t *testing.T) {
	o := newTestOwner(t)
	tr := NewTrust(o.ownerID)
	if _, err := tr.AcceptRootChain(o.chain); err != nil {
		t.Fatal(err)
	}
	second, _ := GenerateKey()
	v2 := o.extend(t, o.first, o.first, second)

	// Poisoning the v1 signature while keeping its body identical must be rejected
	// and must not corrupt the held chain.
	poisoned := proto.Clone(v2).(*identityv1.RootChain)
	poisoned.Certs[0].Signature[0] ^= 0xff
	if _, err := tr.AcceptRootChain(poisoned); err == nil {
		t.Fatal("accepted root chain with tampered v1 signature")
	}
	if tr.RootVersion() != 1 {
		t.Fatalf("root version = %d, want 1", tr.RootVersion())
	}
	if _, err := VerifyRootChain(tr.RootChain(), o.ownerID); err != nil {
		t.Fatalf("held root chain corrupted: %v", err)
	}

	// Clone must not mutate the parent trust when adopting v2.
	clone := tr.Clone()
	if changed, err := clone.AcceptRootChain(v2); err != nil || !changed {
		t.Fatalf("clone AcceptRootChain: %v %v", changed, err)
	}
	if tr.RootVersion() != 1 {
		t.Fatalf("parent trust mutated by clone: v%d", tr.RootVersion())
	}

	// Concurrent adoption of the same valid v2 chain must succeed without spurious conflict errors.
	var wg sync.WaitGroup
	errs := make(chan error, 8)
	for range 8 {
		wg.Add(1)
		go func() {
			defer wg.Done()
			if _, err := tr.AcceptRootChain(v2); err != nil {
				errs <- err
			}
		}()
	}
	wg.Wait()
	close(errs)
	for err := range errs {
		t.Fatalf("concurrent AcceptRootChain failed: %v", err)
	}
	if tr.RootVersion() != 2 {
		t.Fatalf("root version = %d, want 2", tr.RootVersion())
	}
	if _, err := VerifyRootChain(tr.RootChain(), o.ownerID); err != nil {
		t.Fatalf("adopted chain does not verify from anchor: %v", err)
	}
}
