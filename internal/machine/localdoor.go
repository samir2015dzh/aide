package machine

import (
	"context"
	"os"
	"sync"

	"github.com/samir2015dzh/aide/internal/localipc"
	"github.com/samir2015dzh/aide/internal/paths"
)

// serveLocal takes the connections of this user's own agents on this
// computer (paths.Local), until ctx ends. Each is served as a tunnel the
// relay spliced is: the same end-to-end handshake, the same grant and the
// same checks, without the relay. An agent on the machine's own computer
// so reaches it by the shortest way, and also while the relay cannot be
// reached. Only this user can connect; what an agent may do is still what
// its grant says, as the machine knows it.
func (n *Machine) serveLocal(ctx context.Context) {
	path := paths.Local(n.machineID)
	if path == "" {
		return
	}
	// The door before at path, in this process (the owner's machine
	// stopped and started), removes its socket as it closes, after Run
	// returned: this one opens once that is done, or its socket would go
	// (工单 #239 I-L11).
	closed := make(chan struct{})
	for {
		before, open := localDoors.LoadOrStore(path, closed)
		if !open {
			break
		}
		select {
		case <-before.(chan struct{}):
		case <-ctx.Done():
			return
		}
	}
	ln, err := localipc.Listen(path)
	if err != nil {
		localDoors.CompareAndDelete(path, closed)
		close(closed)
		n.log.Warn("local endpoint", "err", err)
		return
	}
	go func() {
		<-ctx.Done()
		ln.Close()
		os.Remove(path)
		localDoors.CompareAndDelete(path, closed)
		close(closed)
	}()
	for {
		conn, err := ln.Accept()
		if err != nil {
			return
		}
		go n.serveTunnel(ctx, conn, "from this computer, not through the relay")
	}
}

// localDoors are the local doors of this process by path, each until its
// socket is removed: a channel closed then.
var localDoors sync.Map
