// Command protogen writes packages/owner-ts/src/gen: a TypeScript class for each message of the protos the owner role
// speaks (identity, relay, session, machine, local), with encode and decode, in the ArkTS subset (typed fields, no
// any, no object literals). Enums become classes of numeric constants. Run from the repository root:
//
//	go run ./packages/owner-ts/tools/protogen
package main

import (
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"

	"google.golang.org/protobuf/reflect/protoreflect"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// The files to write, each from one proto file, under the name the TypeScript imports.
var files = []struct {
	module string
	file   protoreflect.FileDescriptor
}{
	{"wkt", timestamppb.File_google_protobuf_timestamp_proto},
	{"identity", identityv1.File_aide_identity_v1_identity_proto},
	{"session", sessionv1.File_aide_session_v1_session_proto},
	{"machine", machinev1.File_aide_machine_v1_machine_proto},
	{"relay", relayv1.File_aide_relay_v1_relay_proto},
	{"local", localv1.File_aide_local_v1_local_proto},
}

// What the owner role calls (PORT-SPEC §3.2) and the messages it reads besides: only these, and what they reach,
// are generated.
var rootMethods = map[string][]string{
	"aide.local.v1.LocalService": {"GetStatus", "Watch", "LogIn", "Setup", "GetLogin", "StreamSessionEvents", "MarkSessionSeen",
		"SendMessage", "AnswerQuestion", "InterruptSession", "StartSession", "OpenDirectRoom", "ListRoomMessages", "PostRoomMessage", "DeleteRoomMessage"},
	"aide.machine.v1.MachineService":      {"GetInfo", "ListProjects", "Watch"},
	"aide.machine.v1.MachineAdminService": {"ListRooms", "OpenDirectRoom", "ListRoomMessages", "PostRoomMessage", "DeleteRoomMessage"},
	"aide.session.v1.SessionService": {"StartSession", "ListSessions", "WatchSessions", "StreamEvents", "MarkSessionSeen", "SendMessage",
		"AnswerQuestion", "InterruptSession"},
	"aide.relay.v1.RelayPublicService":  {"GetInfo", "LogIn", "SetUp"},
	"aide.relay.v1.OwnerControlService": {"GetLogin", "ListMachines", "ListClients", "ListDevices", "WatchOwner"},
}

var rootMessages = []string{
	"aide.relay.v1.Challenge", "aide.relay.v1.Hello", "aide.relay.v1.HelloResult", "aide.relay.v1.StreamHeader",
	"aide.identity.v1.Signed", "aide.identity.v1.RootChain", "aide.identity.v1.OwnerDeviceCert", "aide.identity.v1.MachineCert",
	"aide.identity.v1.Grant", "aide.identity.v1.Credentials",
}

// wanted: every message and enum reachable from the roots.
var wanted = map[protoreflect.FullName]bool{}

func want(m protoreflect.MessageDescriptor) {
	if wanted[m.FullName()] {
		return
	}
	wanted[m.FullName()] = true
	fs := m.Fields()
	for i := 0; i < fs.Len(); i++ {
		f := fs.Get(i)
		if f.Enum() != nil {
			wanted[f.Enum().FullName()] = true
		}
		if f.Message() != nil {
			want(f.Message())
		}
	}
}

func findMessage(name string) protoreflect.MessageDescriptor {
	for _, f := range files {
		if d := f.file.Messages().ByName(protoreflect.Name(strings.TrimPrefix(name, string(f.file.Package())+"."))); d != nil && string(d.FullName()) == name {
			return d
		}
	}
	panic("protogen: no message " + name)
}

func collect() {
	for _, f := range files {
		svcs := f.file.Services()
		for i := 0; i < svcs.Len(); i++ {
			svc := svcs.Get(i)
			for _, name := range rootMethods[string(svc.FullName())] {
				m := svc.Methods().ByName(protoreflect.Name(name))
				if m == nil {
					panic("protogen: no method " + string(svc.FullName()) + "." + name)
				}
				want(m.Input())
				want(m.Output())
			}
		}
	}
	for _, n := range rootMessages {
		want(findMessage(n))
	}
}

func moduleOf(fd protoreflect.FileDescriptor) string {
	for _, f := range files {
		if f.file.Path() == fd.Path() {
			return f.module
		}
	}
	panic("protogen: no module for " + fd.Path())
}

// tsName is a message's or enum's class name: its nested path joined with _.
func tsName(d protoreflect.Descriptor) string {
	full := string(d.FullName())
	pkg := string(d.ParentFile().Package())
	return strings.ReplaceAll(strings.TrimPrefix(full, pkg+"."), ".", "_")
}

type gen struct {
	module  string
	b       strings.Builder
	imports map[string]map[string]bool
	local   map[string]bool // this file's class names: another file's of the same name is imported under an alias
	names   []string        // message classes, for the registry
}

func (g *gen) p(format string, args ...any) {
	fmt.Fprintf(&g.b, format, args...)
	g.b.WriteByte('\n')
}

// ref is how this file names d, importing it when it is another file's.
func (g *gen) ref(d protoreflect.Descriptor) string {
	n := tsName(d)
	if m := moduleOf(d.ParentFile()); m != g.module {
		if g.imports[m] == nil {
			g.imports[m] = map[string]bool{}
		}
		g.imports[m][n] = true
		if g.local[n] {
			return m + "_" + n
		}
	}
	return n
}

func fieldName(f protoreflect.FieldDescriptor) string {
	n := f.JSONName()
	switch n {
	case "constructor", "encode", "write", "decode":
		return n + "_"
	}
	return n
}

// scalarType is a non-message, non-map field's element type in TypeScript.
func scalarType(f protoreflect.FieldDescriptor) string {
	switch f.Kind() {
	case protoreflect.BoolKind:
		return "boolean"
	case protoreflect.StringKind:
		return "string"
	case protoreflect.BytesKind:
		return "Uint8Array"
	default:
		return "number"
	}
}

func zero(f protoreflect.FieldDescriptor) string {
	switch f.Kind() {
	case protoreflect.BoolKind:
		return "false"
	case protoreflect.StringKind:
		return `""`
	case protoreflect.BytesKind:
		return "new Uint8Array(0)"
	default:
		return "0"
	}
}

// nullable: a message field, or a scalar with presence (proto3 optional, a oneof member).
func nullable(f protoreflect.FieldDescriptor) bool {
	return f.Message() != nil || f.HasPresence()
}

func (g *gen) elemType(f protoreflect.FieldDescriptor) string {
	if f.Message() != nil {
		return g.ref(f.Message())
	}
	return scalarType(f)
}

func (g *gen) fieldType(f protoreflect.FieldDescriptor) (typ, init string) {
	switch {
	case f.IsMap():
		k, v := f.MapKey(), f.MapValue()
		t := fmt.Sprintf("Map<%s, %s>", scalarType(k), g.elemType(v))
		return t, "new " + t + "()"
	case f.IsList():
		t := g.elemType(f) + "[]"
		return t, "[]"
	case nullable(f):
		return g.elemType(f) + " | null", "null"
	default:
		return scalarType(f), zero(f)
	}
}

// writeOne is the statement writing value v of (non-repeated) field f, number n, always (present).
func (g *gen) writeOne(f protoreflect.FieldDescriptor, n int, v string) string {
	switch f.Kind() {
	case protoreflect.MessageKind:
		return fmt.Sprintf("w.message(%d, %s.encode());", n, v)
	case protoreflect.BoolKind:
		return fmt.Sprintf("w.tagged(%d, WIRE_VARINT).varint(%s ? 1 : 0);", n, v)
	case protoreflect.StringKind:
		return fmt.Sprintf("w.bytes(%d, utf8(%s), true);", n, v)
	case protoreflect.BytesKind:
		return fmt.Sprintf("w.bytes(%d, %s, true);", n, v)
	case protoreflect.DoubleKind:
		return fmt.Sprintf("w.tagged(%d, WIRE_FIXED64).double(%s);", n, v)
	case protoreflect.Int32Kind, protoreflect.Int64Kind, protoreflect.EnumKind:
		return fmt.Sprintf("w.tagged(%d, WIRE_VARINT).int64(%s);", n, v)
	case protoreflect.Uint32Kind, protoreflect.Uint64Kind:
		return fmt.Sprintf("w.tagged(%d, WIRE_VARINT).varint(%s);", n, v)
	}
	panic("protogen: kind " + f.Kind().String())
}

// isZero is the condition under which an implicit-presence scalar is left out.
func isZero(f protoreflect.FieldDescriptor, v string) string {
	switch f.Kind() {
	case protoreflect.BoolKind:
		return "!" + v
	case protoreflect.StringKind:
		return v + ` === ""`
	case protoreflect.BytesKind:
		return v + ".length === 0"
	case protoreflect.DoubleKind:
		return v + " === 0 && 1 / " + v + " > 0"
	default:
		return v + " === 0"
	}
}

// readOne is the expression reading one value of f from reader r (its wire type already checked).
func (g *gen) readOne(f protoreflect.FieldDescriptor, r string) string {
	switch f.Kind() {
	case protoreflect.MessageKind:
		return g.ref(f.Message()) + ".decode(" + r + ".bytes())"
	case protoreflect.BoolKind:
		return r + ".varint() !== 0"
	case protoreflect.StringKind:
		return r + ".string()"
	case protoreflect.BytesKind:
		return "copy(" + r + ".bytes())"
	case protoreflect.DoubleKind:
		return r + ".double()"
	case protoreflect.Int32Kind:
		return r + ".int32()"
	case protoreflect.Int64Kind, protoreflect.EnumKind:
		return r + ".int64()"
	case protoreflect.Uint32Kind:
		return r + ".uint32()"
	case protoreflect.Uint64Kind:
		return r + ".varint()"
	}
	panic("protogen: kind " + f.Kind().String())
}

func packable(f protoreflect.FieldDescriptor) bool {
	switch f.Kind() {
	case protoreflect.MessageKind, protoreflect.StringKind, protoreflect.BytesKind:
		return false
	}
	return true
}

func wireOf(f protoreflect.FieldDescriptor) string {
	switch f.Kind() {
	case protoreflect.MessageKind, protoreflect.StringKind, protoreflect.BytesKind:
		return "WIRE_BYTES"
	case protoreflect.DoubleKind:
		return "WIRE_FIXED64"
	}
	return "WIRE_VARINT"
}

func (g *gen) enum(e protoreflect.EnumDescriptor) {
	if !wanted[e.FullName()] {
		return
	}
	g.p("export class %s {", tsName(e))
	vals := e.Values()
	for i := 0; i < vals.Len(); i++ {
		v := vals.Get(i)
		g.p("  static readonly %s: number = %d;", v.Name(), v.Number())
	}
	g.p("}")
	g.p("")
}

func sortedFields(m protoreflect.MessageDescriptor) []protoreflect.FieldDescriptor {
	var out []protoreflect.FieldDescriptor
	fs := m.Fields()
	for i := 0; i < fs.Len(); i++ {
		out = append(out, fs.Get(i))
	}
	// Go's order (as protobuf-go marshals generated messages): fields outside a oneof by number, then each oneof's.
	key := func(f protoreflect.FieldDescriptor) int {
		if od := f.ContainingOneof(); od != nil && !od.IsSynthetic() {
			return 1<<29 + od.Index()<<20 + int(f.Number())
		}
		return int(f.Number())
	}
	sort.Slice(out, func(i, j int) bool { return key(out[i]) < key(out[j]) })
	return out
}

func (g *gen) message(m protoreflect.MessageDescriptor) {
	if m.IsMapEntry() {
		return
	}
	for i := 0; i < m.Enums().Len(); i++ {
		g.enum(m.Enums().Get(i))
	}
	for i := 0; i < m.Messages().Len(); i++ {
		g.message(m.Messages().Get(i))
	}
	if !wanted[m.FullName()] {
		return
	}
	name := tsName(m)
	g.names = append(g.names, name)
	fields := sortedFields(m)
	g.p("export class %s {", name)
	for _, f := range fields {
		t, init := g.fieldType(f)
		g.p("  %s: %s = %s;", fieldName(f), t, init)
	}
	g.p("")
	g.p("  encode(): Uint8Array {")
	g.p("    const w = new ProtoWriter();")
	for _, f := range fields {
		n := int(f.Number())
		v := "this." + fieldName(f)
		switch {
		case f.IsMap():
			k, val := f.MapKey(), f.MapValue()
			g.p("    for (const k of sortedKeys(%s)) {", v)
			g.p("      const e = new ProtoWriter();")
			g.p("      %s", strings.Replace(g.writeOne(k, 1, "k"), "w.", "e.", 1))
			g.p("      const x = %s.get(k);", v)
			g.p("      if (x !== undefined) %s", strings.Replace(g.writeOne(val, 2, "x"), "w.", "e.", 1))
			g.p("      w.message(%d, e.finish());", n)
			g.p("    }")
		case f.IsList() && packable(f):
			g.p("    if (%s.length > 0) {", v)
			g.p("      const e = new ProtoWriter();")
			switch f.Kind() {
			case protoreflect.BoolKind:
				g.p("      for (const x of %s) e.varint(x ? 1 : 0);", v)
			case protoreflect.DoubleKind:
				g.p("      for (const x of %s) e.double(x);", v)
			case protoreflect.Uint32Kind, protoreflect.Uint64Kind:
				g.p("      for (const x of %s) e.varint(x);", v)
			default:
				g.p("      for (const x of %s) e.int64(x);", v)
			}
			g.p("      w.message(%d, e.finish());", n)
			g.p("    }")
		case f.IsList():
			g.p("    for (const x of %s) %s", v, g.writeOne(f, n, "x"))
		case nullable(f):
			g.p("    const f%d = %s;", n, v)
			g.p("    if (f%d !== null) %s", n, g.writeOne(f, n, fmt.Sprintf("f%d", n)))
		default:
			g.p("    if (!(%s)) %s", isZero(f, v), g.writeOne(f, n, v))
		}
	}
	g.p("    return w.finish();")
	g.p("  }")
	g.p("")
	g.p("  static decode(b: Uint8Array): %s {", name)
	g.p("    const m = new %s();", name)
	g.p("    const r = new ProtoReader(b);")
	g.p("    while (r.next()) {")
	g.p("      switch (r.field) {")
	for _, f := range fields {
		n := int(f.Number())
		v := "m." + fieldName(f)
		g.p("        case %d:", n)
		switch {
		case f.IsMap():
			k, val := f.MapKey(), f.MapValue()
			g.p("          if (r.wire === WIRE_BYTES) {")
			g.p("            const e = new ProtoReader(r.bytes());")
			_, kinit := g.fieldType(k)
			vt := g.elemType(val)
			vinit := zero(val)
			if val.Message() != nil {
				vinit = "new " + vt + "()"
			}
			g.p("            let k: %s = %s;", scalarType(k), kinit)
			g.p("            let x: %s = %s;", vt, vinit)
			g.p("            while (e.next()) {")
			g.p("              if (e.field === 1 && e.wire === %s) k = %s;", wireOf(k), g.readOne(k, "e"))
			g.p("              else if (e.field === 2 && e.wire === %s) x = %s;", wireOf(val), g.readOne(val, "e"))
			g.p("              else e.skip();")
			g.p("            }")
			g.p("            %s.set(k, x);", v)
			g.p("          } else r.skip();")
		case f.IsList() && packable(f):
			g.p("          if (r.wire === WIRE_BYTES) {")
			g.p("            const e = new ProtoReader(r.bytes());")
			g.p("            while (e.more()) %s.push(%s);", v, g.readOne(f, "e"))
			g.p("          } else if (r.wire === %s) %s.push(%s);", wireOf(f), v, g.readOne(f, "r"))
			g.p("          else r.skip();")
		case f.IsList():
			g.p("          if (r.wire === %s) %s.push(%s);", wireOf(f), v, g.readOne(f, "r"))
			g.p("          else r.skip();")
		default:
			g.p("          if (r.wire === %s) {", wireOf(f))
			g.p("            %s = %s;", v, g.readOne(f, "r"))
			if od := f.ContainingOneof(); od != nil && !od.IsSynthetic() {
				for i := 0; i < od.Fields().Len(); i++ {
					o := od.Fields().Get(i)
					if o != f {
						g.p("            m.%s = null;", fieldName(o))
					}
				}
			}
			g.p("          } else r.skip();")
		}
		g.p("          break;")
	}
	g.p("        default:")
	g.p("          r.skip();")
	g.p("      }")
	g.p("    }")
	g.p("    return m;")
	g.p("  }")
	g.p("}")
	g.p("")
}

func write(dir, module string, fd protoreflect.FileDescriptor) []string {
	g := &gen{module: module, imports: map[string]map[string]bool{}, local: map[string]bool{}}
	var names func(protoreflect.MessageDescriptors)
	names = func(ms protoreflect.MessageDescriptors) {
		for i := 0; i < ms.Len(); i++ {
			g.local[tsName(ms.Get(i))] = true
			for j := 0; j < ms.Get(i).Enums().Len(); j++ {
				g.local[tsName(ms.Get(i).Enums().Get(j))] = true
			}
			names(ms.Get(i).Messages())
		}
	}
	names(fd.Messages())
	for i := 0; i < fd.Enums().Len(); i++ {
		g.local[tsName(fd.Enums().Get(i))] = true
	}
	for i := 0; i < fd.Enums().Len(); i++ {
		g.enum(fd.Enums().Get(i))
	}
	for i := 0; i < fd.Messages().Len(); i++ {
		g.message(fd.Messages().Get(i))
	}
	var head strings.Builder
	fmt.Fprintf(&head, "// Code generated by packages/owner-ts/tools/protogen from %s. DO NOT EDIT.\n\n", fd.Path())
	fmt.Fprintf(&head, "import { ProtoReader, ProtoWriter, WIRE_BYTES, WIRE_FIXED64, WIRE_VARINT, copy, sortedKeys, utf8 } from \"../bytes\";\n")
	var mods []string
	for m := range g.imports {
		mods = append(mods, m)
	}
	sort.Strings(mods)
	for _, m := range mods {
		var ns []string
		for n := range g.imports[m] {
			if g.local[n] {
				n += " as " + m + "_" + n
			}
			ns = append(ns, n)
		}
		sort.Strings(ns)
		fmt.Fprintf(&head, "import { %s } from \"./%s\";\n", strings.Join(ns, ", "), m)
	}
	head.WriteString("\n")
	body := head.String() + g.b.String()
	if err := os.WriteFile(filepath.Join(dir, module+".ts"), []byte(strings.TrimRight(body, "\n")+"\n"), 0o644); err != nil {
		panic(err)
	}
	return g.names
}

func main() {
	dir := filepath.Join("packages", "owner-ts", "src", "gen")
	testDir := filepath.Join("packages", "owner-ts", "test")
	collect()
	if err := os.MkdirAll(dir, 0o755); err != nil {
		panic(err)
	}
	// The registry (tests only): each message's full name → a re-encoding of bytes through its class.
	var reg strings.Builder
	reg.WriteString("// Code generated by packages/owner-ts/tools/protogen. DO NOT EDIT.\n// Each message's full name → decode then encode (the tests check it gives Go's bytes back).\n\n")
	var lines []string
	for _, f := range files {
		names := write(dir, f.module, f.file)
		fmt.Fprintf(&reg, "import * as %s from \"../src/gen/%s\";\n", f.module, f.module)
		pkg := string(f.file.Package())
		for _, n := range names {
			lines = append(lines, fmt.Sprintf("  REENCODE.set(%q, (b: Uint8Array): Uint8Array => %s.%s.decode(b).encode());", pkg+"."+strings.ReplaceAll(n, "_", "."), f.module, n))
		}
	}
	reg.WriteString("\nexport const REENCODE: Map<string, (b: Uint8Array) => Uint8Array> = new Map<string, (b: Uint8Array) => Uint8Array>();\n")
	reg.WriteString("export function registerAll(): void {\n" + strings.Join(lines, "\n") + "\n}\n")
	if err := os.WriteFile(filepath.Join(testDir, "registry.ts"), []byte(reg.String()), 0o644); err != nil {
		panic(err)
	}
}
