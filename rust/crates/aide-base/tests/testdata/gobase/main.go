// Command gobase answers, for aide-base's tests (tests/gobase.rs), what Go
// gives for each case it reads: one JSON case a line on stdin, one JSON
// answer a line on stdout. A case is {"fn": ..., "in": ..., "arg": ...,
// "env": {...}}; env is set around the call, and put back afterwards.
package main

import (
	"bufio"
	"encoding/json"
	"net"
	"net/netip"
	"net/url"
	"os"
	"path"
	"strconv"

	"github.com/samir2015dzh/aide/internal/brandenv"
	"github.com/samir2015dzh/aide/internal/connaddr"
	"github.com/samir2015dzh/aide/internal/legacy"
	"github.com/samir2015dzh/aide/internal/netif"
	"github.com/samir2015dzh/aide/internal/paths"
)

type kase struct {
	Fn  string            `json:"fn"`
	In  string            `json:"in"`
	Arg string            `json:"arg"`
	Env map[string]string `json:"env"`
}

func errText(err error) string {
	if err == nil {
		return ""
	}
	return err.Error()
}

func answer(c kase) any {
	switch c.Fn {
	case "url":
		u, err := url.Parse(c.In)
		if err != nil {
			return map[string]any{"err": err.Error()}
		}
		user := ""
		if u.User != nil {
			user = u.User.String()
		}
		return map[string]any{"scheme": u.Scheme, "opaque": u.Opaque, "user": user, "hasUser": u.User != nil,
			"host": u.Host, "path": u.Path, "rawPath": u.RawPath, "escapedPath": u.EscapedPath(), "rawQuery": u.RawQuery,
			"fragment": u.Fragment, "string": u.String(), "hostname": u.Hostname(), "port": u.Port(), "requestURI": u.RequestURI()}
	case "query":
		v, err := url.ParseQuery(c.In)
		return map[string]any{"encoded": v.Encode(), "bad": err != nil, "escaped": url.QueryEscape(c.In), "clean": path.Clean(c.In)}
	case "addr":
		a, err := netip.ParseAddr(c.In)
		if err != nil {
			return map[string]any{"err": err.Error()}
		}
		ip := ""
		if p := net.ParseIP(c.In); p != nil {
			ip = p.String()
		}
		return map[string]any{"addr": a.String(), "is4": a.Is4(), "zone": a.Zone(), "parseIP": ip}
	case "quote":
		return strconv.Quote(c.In)
	case "netif":
		ip := ""
		usable := false
		if p := net.ParseIP(c.In); p != nil {
			ip, usable = p.String(), netif.UsableInterfaceIP(p)
		}
		return map[string]any{"name": netif.UsableInterface(c.In), "ip": ip, "ipUsable": usable}
	case "parse":
		r, o, err := connaddr.Parse(c.In)
		return map[string]any{"relay": r, "owner": o, "err": errText(err)}
	case "parseAny":
		r, o, err := connaddr.ParseAny(c.In)
		return map[string]any{"relay": r, "owner": o, "err": errText(err)}
	case "format":
		return connaddr.Format(c.In, c.Arg)
	case "server":
		return connaddr.Server(c.In)
	case "center":
		return connaddr.Center(c.In)
	case "brandenv":
		return map[string]any{"get": brandenv.Get(c.In), "both": brandenv.Both(c.In, c.Arg)}
	case "paths":
		return map[string]any{"dataDir": paths.DataDir(), "cliHome": paths.CLIHome(), "local": paths.Local(c.In),
			"localAPI": paths.LocalAPI(c.In), "control": paths.Control(c.In), "tools": paths.Tools(c.In, c.Arg),
			"link": paths.Link(c.In), "linkLock": paths.LinkLock(c.In), "folderKey": paths.FolderKey(c.In)}
	case "legacy":
		return map[string]any{"signedType": legacy.SignedType(c.In), "consts": []string{
			legacy.SignPrefix, legacy.Admit, legacy.Notice, legacy.Message, legacy.Audit, legacy.AgentSecretEntropy,
			legacy.PasswordKey, legacy.MCPKey, legacy.MCPDoorbell, legacy.MCPInbox, legacy.MCPSecret, legacy.WakeLink,
			legacy.DataDir, legacy.DataDirTitle, legacy.Daemon, legacy.DaemonWindowless, legacy.CLI, legacy.SystemdUnit,
			legacy.LaunchAgent, legacy.LogonTask, legacy.Branch, legacy.DSHBridgeDir, legacy.DSHRequest, legacy.EnvPrefix,
			brandenv.Prefix, brandenv.OldPrefix, connaddr.ErrNoServer.Error(), connaddr.DiscoveryPath}}
	}
	return map[string]any{"unknown": c.Fn}
}

func main() {
	in := bufio.NewScanner(os.Stdin)
	in.Buffer(make([]byte, 1<<20), 1<<20)
	out := json.NewEncoder(os.Stdout)
	for in.Scan() {
		var c kase
		if err := json.Unmarshal(in.Bytes(), &c); err != nil {
			panic(err)
		}
		was := map[string]*string{}
		for k, v := range c.Env {
			if old, ok := os.LookupEnv(k); ok {
				was[k] = &old
			} else {
				was[k] = nil
			}
			os.Setenv(k, v)
		}
		a := answer(c)
		for k, old := range was {
			if old != nil {
				os.Setenv(k, *old)
			} else {
				os.Unsetenv(k)
			}
		}
		if err := out.Encode(a); err != nil {
			panic(err)
		}
	}
}
