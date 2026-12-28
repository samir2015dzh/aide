// Command gomcpgw is the Go end of aide-relay's MCP gateway tests
// (rust/crates/aide-relay/tests/mcpgw.rs): the Go relay with its gateway,
// as `aide-relay serve --mcp` runs them, for the tests to ask what the Rust
// one is asked and compare the answers; and the owner's first device, which
// sets a relay up.
//
//	gomcpgw serve KEY        a Go relay, set up, serving its gateway at /mcp/KEY:
//	                         prints {"url": …, "dir": …}, serves until stdin closes
//	gomcpgw setup URL CODE   sets the relay at URL up
package main

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"os"
	"path/filepath"

	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/relay/v1/relayv1connect"
	"github.com/samir2015dzh/aide/internal/sqlitedb"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/mcpgw"
	"github.com/samir2015dzh/aide/pkg/relay"
)

const (
	account  = "owner@example.com"
	password = "correct horse battery staple"
)

func must(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, "gomcpgw:", err)
		os.Exit(1)
	}
}

func main() {
	if len(os.Args) < 2 {
		fmt.Fprintln(os.Stderr, "usage: gomcpgw serve KEY | setup URL CODE")
		os.Exit(2)
	}
	switch os.Args[1] {
	case "serve":
		serve(os.Args[2])
	case "setup":
		must(setUp(os.Args[2], os.Args[3]))
	default:
		fmt.Fprintln(os.Stderr, "unknown mode", os.Args[1])
		os.Exit(2)
	}
}

// setUp sets the relay at url up, as the owner's first device does.
func setUp(url, code string) error {
	device, err := identity.GenerateKey()
	if err != nil {
		return err
	}
	_, err = relayv1connect.NewRelayPublicServiceClient(http.DefaultClient, url).SetUp(context.Background(), &relayv1.SetUpRequest{SetupCode: code,
		Account: account, Password: password, Joiner: &relayv1.Joiner{Kind: relayv1.JoinKind_JOIN_KIND_DEVICE,
			PublicKey: identity.MarshalPublicKey(device.Public()), Label: "pc"}})
	return err
}

// serve runs the Go relay and its gateway as cmd/aide-relay's startMCP does.
func serve(key string) {
	tmp, err := os.MkdirTemp("", "aide-gomcpgw-")
	must(err)
	defer os.RemoveAll(tmp)
	quiet := slog.New(slog.NewTextHandler(io.Discard, nil))
	rs, err := relay.New(relay.Config{DataDir: tmp, Logger: quiet})
	must(err)
	defer rs.Close()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	must(err)
	url := "http://" + ln.Addr().String()
	db, err := sqlitedb.Open(filepath.Join(tmp, "mcp.db"), []string{mcpgw.Schema(false)})
	must(err)
	vault, err := mcpgw.KeyFileVault(filepath.Join(tmp, "mcp-vault.key"), true)
	must(err)
	gw, err := mcpgw.New(mcpgw.Config{Issuer: url, ResourceURL: url + "/mcp/" + key, KeyedResource: true, Relay: rs,
		Backend: &mcpgw.SQLBackend{DB: db}, Vault: vault, Accounts: mcpgw.SingleOwner{Relay: rs}, Logger: quiet})
	must(err)
	defer gw.Close()
	mux := http.NewServeMux()
	rs.Mount(mux)
	gw.Mount(mux)
	go http.Serve(ln, mux)
	code, _ := rs.SetupCode()
	must(setUp(url, code))
	must(json.NewEncoder(os.Stdout).Encode(map[string]string{"url": url, "dir": tmp}))
	io.Copy(io.Discard, os.Stdin)
}
