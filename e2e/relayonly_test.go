package e2e

import (
	"context"
	"encoding/hex"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// TestMachinesOnlyThroughRelay: the owner's device and a second machine on
// the same network (here the same host, which any address reaches) find
// each other through the self-hosted relay only (工单 #252). The machine
// announces no address of its own and listens on none (only loopback, for
// its metrics); the owner's device reaches it while the relay is up, not at
// all while it is down, and again once it is back.
func TestMachinesOnlyThroughRelay(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w, vpsID, _ := farOwnerWithVPS(t, 0)
	vps := w.logs[len(w.logs)-1] // the vps-1 aided farOwnerWithVPS started
	ctx := context.Background()

	res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
	if err != nil {
		t.Fatal(err)
	}
	for _, m := range res.Machines {
		if got := m.GetStatus().GetDirectAddrs(); len(got) != 0 {
			t.Fatalf("%s announces addresses to dial it by: %v", m.MachineName, got)
		}
	}
	if runtime.GOOS == "linux" {
		for _, p := range []*proc{vps, w.owner} {
			if open := tcpListeners(t, p.cmd.Process.Pid); len(open) != 0 {
				t.Fatalf("%s listens on the network: %v", p.name, open)
			}
		}
	}

	addProject := func(id string, timeout time.Duration) error {
		ctx, cancel := context.WithTimeout(ctx, timeout)
		defer cancel()
		_, err := w.app.client.AddProject(ctx, &localv1.AddProjectRequest{MachineId: vpsID, ProjectId: id, Path: gitRepo(t, map[string]string{"README.md": "# " + id + "\n"})})
		return err
	}
	// Each tunnel vps-1 serves is one the relay spliced (the owner's
	// device reaches its own machine in process, not by a tunnel).
	throughRelay := func(when string) {
		t.Helper()
		eventually(t, 30*time.Second, "vps-1's tunnels all through the relay, "+when, func() bool {
			at := metric(t, w.vpsDebug, "aide_machine_tunnels_active")
			return at > 0 && metric(t, w.relayDebug, "aide_relay_tunnels_active") >= at
		})
	}
	if err := addProject("up", 30*time.Second); err != nil {
		t.Fatalf("vps-1 through the relay: %v", err)
	}
	throughRelay("the relay up")

	// The relay down: vps-1 is out of reach, though it runs on the same
	// host as the owner's device.
	w.relay.stop()
	if err := addProject("down", 10*time.Second); err == nil {
		t.Fatal("the owner reached vps-1 with the relay down")
	}

	// The relay back: vps-1 is reached through it again.
	w.startRelay()
	eventually(t, time.Minute, "vps-1 through the relay again", func() bool { return addProject("back", 10*time.Second) == nil })
	throughRelay("the relay back")
}

// tcpListeners is the TCP addresses process pid listens on other than
// loopback ones (Linux: /proc).
func tcpListeners(t *testing.T, pid int) []string {
	t.Helper()
	fds, err := os.ReadDir(fmt.Sprintf("/proc/%d/fd", pid))
	if err != nil {
		t.Fatal(err)
	}
	inodes := map[string]bool{}
	for _, fd := range fds {
		link, _ := os.Readlink(filepath.Join(fmt.Sprintf("/proc/%d/fd", pid), fd.Name()))
		if inode, ok := strings.CutPrefix(link, "socket:["); ok {
			inodes[strings.TrimSuffix(inode, "]")] = true
		}
	}
	var open []string
	for _, table := range []string{"tcp", "tcp6"} {
		b, err := os.ReadFile(fmt.Sprintf("/proc/%d/net/%s", pid, table))
		if err != nil {
			continue
		}
		for _, line := range strings.Split(string(b), "\n")[1:] {
			f := strings.Fields(line)
			if len(f) < 10 || f[3] != "0A" || !inodes[f[9]] { // 0A: LISTEN
				continue
			}
			host, port, _ := strings.Cut(f[1], ":")
			ip := procIP(host)
			if ip == nil || !ip.IsLoopback() {
				open = append(open, fmt.Sprintf("%s:%s (%s)", ip, port, table))
			}
		}
	}
	return open
}

// procIP is an address as /proc/net/tcp{,6} writes it: hex, each 32-bit
// word in host (little-endian) order.
func procIP(s string) net.IP {
	b, err := hex.DecodeString(s)
	if err != nil || len(b)%4 != 0 {
		return nil
	}
	for i := 0; i < len(b); i += 4 {
		b[i], b[i+1], b[i+2], b[i+3] = b[i+3], b[i+2], b[i+1], b[i]
	}
	return net.IP(b)
}
