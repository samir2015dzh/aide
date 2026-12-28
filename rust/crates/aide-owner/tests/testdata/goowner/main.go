// Command goowner answers, for aide-owner's tests (tests/goowner.rs), what
// Go's internal/owner reads of a data directory and what it writes: one
// JSON case a line on stdin, one JSON answer a line on stdout.
//
// Cases ({"op": ...}):
//
//   - open {dir}: owner.Open(dir), its profiles and current file, or the
//     error it opened with; then Close.
//   - db {path}: an owner.db's schema (sqlite_master), user_version and kv
//     rows (hex).
//   - setup {path, keys, account, signedOut, machineOnly, break}: makes the
//     profile whose owner.db is path (made already) one that is set up: an
//     owner with its root chain, this device's key (in keys) and
//     certificate, as logging in leaves it, and a few rows load reads or
//     forgets. break leaves one part out or bad: root_chain, chain_empty,
//     root_key, device_key.
//   - images: pictures Go's encoders make, for grant icons.
//   - boundary {data}: boundary.json (data, hex) read as internal/owner
//     reads it: {rules} or {err}, and whether identity.CheckBoundaryRules
//     takes the rules: {check}.
package main

import (
	"bufio"
	"bytes"
	"encoding/hex"
	"encoding/json"
	"image"
	"image/color"
	"image/jpeg"
	"image/png"
	"io"
	"log/slog"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/internal/owner"
	"github.com/samir2015dzh/aide/internal/sqlitedb"
	"github.com/samir2015dzh/aide/pkg/identity"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"
)

type kase struct {
	Op          string `json:"op"`
	Dir         string `json:"dir"`
	Path        string `json:"path"`
	Keys        string `json:"keys"`
	Account     string `json:"account"`
	SignedOut   bool   `json:"signedOut"`
	MachineOnly bool   `json:"machineOnly"`
	Break       string `json:"break"`
	Data        string `json:"data"`
}

// boundaryFile is internal/owner's (boundary.go), which it reads
// boundary.json into; its errors name it as owner's.
type boundaryFile struct {
	Rules []struct {
		Category       string   `json:"category"`
		Patterns       []string `json:"patterns"`
		RecipientKinds []string `json:"recipient_kinds"`
	} `json:"rules"`
}

func boundary(data string) map[string]any {
	b, err := hex.DecodeString(data)
	if err != nil {
		panic(err)
	}
	var f boundaryFile
	if err := json.Unmarshal(b, &f); err != nil {
		return map[string]any{"err": strings.ReplaceAll(err.Error(), "main.boundaryFile", "owner.boundaryFile")}
	}
	rules := []*identityv1.BoundaryRule{}
	out := []map[string]any{}
	for _, r := range f.Rules {
		rules = append(rules, &identityv1.BoundaryRule{Category: r.Category, Patterns: r.Patterns, RecipientKinds: r.RecipientKinds})
		out = append(out, map[string]any{"category": r.Category, "patterns": nonNil(r.Patterns), "recipient_kinds": nonNil(r.RecipientKinds)})
	}
	return map[string]any{"rules": out, "check": errText(identity.CheckBoundaryRules(rules))}
}

func nonNil(s []string) []string {
	if s == nil {
		return []string{}
	}
	return s
}

type profile struct {
	ID          string `json:"id"`
	OwnerID     string `json:"ownerId"`
	RelayURL    string `json:"relayUrl"`
	Account     string `json:"account"`
	Current     bool   `json:"current"`
	SignedOut   bool   `json:"signedOut"`
	MachineOnly bool   `json:"machineOnly"`
}

func errText(err error) string {
	if err == nil {
		return ""
	}
	return err.Error()
}

func open(dir string) any {
	log := slog.New(slog.NewTextHandler(io.Discard, nil))
	d, err := owner.Open(owner.Config{DataDir: dir, Logger: log, NoLocalMachine: true})
	if err != nil {
		return map[string]any{"err": err.Error()}
	}
	defer d.Close()
	profiles := []profile{}
	for _, p := range d.ListProfiles() {
		profiles = append(profiles, profile{p.Id, p.OwnerId, p.RelayUrl, p.Account, p.Current, p.SignedOut, p.MachineOnly})
	}
	cur, _ := os.ReadFile(filepath.Join(dir, "current"))
	return map[string]any{"err": "", "profiles": profiles, "current": strings.TrimSpace(string(cur))}
}

type master struct {
	Type string `json:"type"`
	Name string `json:"name"`
	Tbl  string `json:"tbl"`
	SQL  string `json:"sql"`
}

func readDB(path string) (any, error) {
	db, err := sqlitedb.OpenReader(path)
	if err != nil {
		return nil, err
	}
	defer db.Close()
	rows, err := db.Query("SELECT type, name, tbl_name, COALESCE(sql, '') FROM sqlite_master")
	if err != nil {
		return nil, err
	}
	ms := []master{}
	for rows.Next() {
		var m master
		if err := rows.Scan(&m.Type, &m.Name, &m.Tbl, &m.SQL); err != nil {
			return nil, err
		}
		ms = append(ms, m)
	}
	rows.Close()
	sort.Slice(ms, func(i, j int) bool { return ms[i].Type+" "+ms[i].Name < ms[j].Type+" "+ms[j].Name })
	var v int
	if err := db.QueryRow("PRAGMA user_version").Scan(&v); err != nil {
		return nil, err
	}
	kv := map[string]string{}
	rows, err = db.Query("SELECT key, value FROM kv")
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	for rows.Next() {
		var k string
		var b []byte
		if err := rows.Scan(&k, &b); err != nil {
			return nil, err
		}
		kv[k] = hex.EncodeToString(b)
	}
	return map[string]any{"master": ms, "userVersion": v, "kv": kv}, rows.Err()
}

func setup(c kase) (any, error) {
	db, err := sqlitedb.Open(c.Path, nil)
	if err != nil {
		return nil, err
	}
	defer db.Close()
	set := func(k string, v []byte) {
		if err == nil {
			_, err = db.Exec("INSERT INTO kv(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", k, v)
		}
	}
	machines, _ := proto.Marshal(&localv1.ListMachinesResponse{Machines: []*localv1.Machine{{MachineId: "m_studio", MachineName: "studio"}}})
	set("account", []byte(c.Account))
	set("last_machines", machines)
	set("direct_addrs", []byte("kept before #252"))
	set("workflows_v1", []byte("[]"))
	ownerID := ""
	if c.MachineOnly {
		set("machine_only", []byte("1"))
	} else {
		root, _ := identity.GenerateKey()
		spki := identity.MarshalPublicKey(root.Public())
		ownerID = identity.OwnerID(spki)
		now := timestamppb.New(time.Now())
		rc, _ := identity.Sign(&identityv1.RootCert{OwnerId: ownerID, Version: 1, IssuedAt: now,
			RootKeys: []*identityv1.RootKey{{PublicKey: spki, Label: "server", Platform: "server"}}}, root)
		chain, _ := proto.Marshal(&identityv1.RootChain{Certs: []*identityv1.Signed{rc}})
		dev, _ := identity.GenerateKey()
		dc, _ := identity.Sign(&identityv1.OwnerDeviceCert{OwnerId: ownerID, Label: "phone", IssuedAt: now,
			DevicePublicKey: identity.MarshalPublicKey(dev.Public())}, root)
		cert, _ := proto.Marshal(dc)
		set("owner_id", []byte(ownerID))
		set("relay_url", []byte("https://relay.example"))
		switch c.Break {
		case "root_key":
			set("root_public_key", []byte("not a key"))
		default:
			set("root_public_key", spki)
		}
		switch c.Break {
		case "root_chain":
		case "chain_empty":
			set("root_chain", []byte{})
		default:
			set("root_chain", chain)
		}
		set("device_cert", cert)
		if c.SignedOut {
			set("signed_out", []byte("1"))
		}
		if c.Break != "device_key" && err == nil {
			err = identity.SaveKey(filepath.Join(c.Keys, "device.key"), dev)
		}
	}
	return map[string]any{"ownerId": ownerID}, err
}

// images: the pictures TestGrantImage makes, as Go encodes them.
func images() any {
	enc := func(w, h int, f func(*bytes.Buffer, image.Image) error) string {
		img := image.NewRGBA(image.Rect(0, 0, w, h))
		for i := range img.Pix {
			img.Pix[i] = uint8(i)
		}
		img.Set(0, 0, color.RGBA{255, 0, 0, 255})
		var b bytes.Buffer
		if err := f(&b, img); err != nil {
			panic(err)
		}
		return hex.EncodeToString(b.Bytes())
	}
	asPNG := func(b *bytes.Buffer, m image.Image) error { return png.Encode(b, m) }
	asJPEG := func(b *bytes.Buffer, m image.Image) error { return jpeg.Encode(b, m, nil) }
	return map[string]string{
		"png128": enc(128, 128, asPNG) + hex.EncodeToString([]byte("GPS 31.2N 121.5E")),
		"jpeg96": enc(96, 96, asJPEG),
		"png300": enc(300, 300, asPNG),
		"png8":   enc(8, 8, asPNG),
	}
}

func answer(c kase) any {
	var a any
	var err error
	switch c.Op {
	case "open":
		return open(c.Dir)
	case "db":
		a, err = readDB(c.Path)
	case "setup":
		a, err = setup(c)
	case "images":
		return images()
	case "boundary":
		return boundary(c.Data)
	default:
		return map[string]any{"err": "unknown op " + c.Op}
	}
	if err != nil {
		return map[string]any{"err": errText(err)}
	}
	return a
}

func main() {
	in := bufio.NewScanner(os.Stdin)
	in.Buffer(nil, 1<<20)
	out := json.NewEncoder(os.Stdout)
	for in.Scan() {
		var c kase
		if err := json.Unmarshal(in.Bytes(), &c); err != nil {
			panic(err)
		}
		if err := out.Encode(answer(c)); err != nil {
			panic(err)
		}
	}
}
