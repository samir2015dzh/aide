// Writes src/gen: a TypeScript class for each message of the protos the owner role speaks (identity, relay, session,
// machine, local), with encode and decode, in the ArkTS subset (typed fields, no any, no object literals). Enums
// become classes of numeric constants. `make generate` runs it, or `npm run generate` here.
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { ScalarType, type DescEnum, type DescField, type DescFile, type DescMessage } from "@bufbuild/protobuf";
import { files, hasPresence, keyOf, valueOf, type Value } from "./protos.ts";

// What the owner role calls (PORT-SPEC §3.2) and the messages it reads besides: only these, and what they reach,
// are generated.
const ROOT_METHODS: Record<string, string[]> = {
  "aide.local.v1.LocalService": ["GetStatus", "Watch", "LogIn", "Setup", "GetLogin", "StreamSessionEvents", "MarkSessionSeen",
    "SendMessage", "AnswerQuestion", "InterruptSession", "StartSession", "OpenDirectRoom", "ListRoomMessages", "PostRoomMessage",
    "DeleteRoomMessage"],
  "aide.machine.v1.MachineService": ["GetInfo", "ListProjects", "Watch"],
  "aide.machine.v1.MachineAdminService": ["ListRooms", "OpenDirectRoom", "ListRoomMessages", "PostRoomMessage", "DeleteRoomMessage"],
  "aide.session.v1.SessionService": ["StartSession", "ListSessions", "WatchSessions", "StreamEvents", "MarkSessionSeen", "SendMessage",
    "AnswerQuestion", "InterruptSession"],
  "aide.relay.v1.RelayPublicService": ["GetInfo", "LogIn", "SetUp"],
  "aide.relay.v1.OwnerControlService": ["GetLogin", "ListMachines", "ListClients", "ListDevices", "WatchOwner"],
};
const ROOT_MESSAGES = [
  "aide.relay.v1.Challenge", "aide.relay.v1.Hello", "aide.relay.v1.HelloResult", "aide.relay.v1.StreamHeader",
  "aide.identity.v1.Signed", "aide.identity.v1.RootChain", "aide.identity.v1.OwnerDeviceCert", "aide.identity.v1.MachineCert",
  "aide.identity.v1.Grant", "aide.identity.v1.Credentials",
];

/** Every message and enum reachable from the roots. */
const wanted = new Set<string>();

function want(m: DescMessage): void {
  if (wanted.has(m.typeName)) return;
  wanted.add(m.typeName);
  for (const f of m.fields) {
    if (f.enum) wanted.add(f.enum.typeName);
    if (f.message) want(f.message);
  }
}

function collect(): void {
  const services = files.flatMap((f) => f.file.services);
  for (const [service, methods] of Object.entries(ROOT_METHODS)) {
    for (const name of methods) {
      const m = services.find((s) => s.typeName === service)?.methods.find((m) => m.name === name);
      if (!m) throw new Error(`no method ${service}.${name}`);
      want(m.input);
      want(m.output);
    }
  }
  for (const name of ROOT_MESSAGES) {
    const m = files.flatMap((f) => f.file.messages).find((m) => m.typeName === name);
    if (!m) throw new Error("no message " + name);
    want(m);
  }
}

function moduleOf(file: DescFile): string {
  const f = files.find((f) => f.file === file);
  if (!f) throw new Error("no module for " + file.name);
  return f.module;
}

/** A message's or enum's class name: its nested path joined with _. */
function tsName(d: DescMessage | DescEnum): string {
  return d.typeName.slice(d.file.proto.package.length + 1).replaceAll(".", "_");
}

function fieldName(f: DescField): string {
  return ["constructor", "encode", "write", "decode"].includes(f.jsonName) ? f.jsonName + "_" : f.jsonName;
}

function kindOf(v: Value): "message" | "bool" | "string" | "bytes" | "double" | "int32" | "int64" | "uint32" | "uint64" | "enum" {
  if (v.kind !== "scalar") return v.kind;
  switch (v.scalar) {
    case ScalarType.BOOL: return "bool";
    case ScalarType.STRING: return "string";
    case ScalarType.BYTES: return "bytes";
    case ScalarType.DOUBLE: return "double";
    case ScalarType.INT32: return "int32";
    case ScalarType.INT64: return "int64";
    case ScalarType.UINT32: return "uint32";
    case ScalarType.UINT64: return "uint64";
  }
  throw new Error("no code for the kind " + ScalarType[v.scalar]);
}

function zero(v: Value): string {
  switch (kindOf(v)) {
    case "bool": return "false";
    case "string": return `""`;
    case "bytes": return "new Uint8Array(0)";
    default: return "0";
  }
}

function wireOf(v: Value): string {
  switch (kindOf(v)) {
    case "message": case "string": case "bytes": return "WIRE_BYTES";
    case "double": return "WIRE_FIXED64";
    default: return "WIRE_VARINT";
  }
}

/** The condition under which a scalar that does not know whether it is set is left out. */
function isZero(v: Value, x: string): string {
  switch (kindOf(v)) {
    case "bool": return "!" + x;
    case "string": return x + ` === ""`;
    case "bytes": return x + ".length === 0";
    case "double": return `${x} === 0 && 1 / ${x} > 0`;
    default: return x + " === 0";
  }
}

/** The statement writing x as field n to the writer w, whatever it is. */
function writeOne(w: string, v: Value, n: number, x: string): string {
  switch (kindOf(v)) {
    case "message": return `${w}.message(${n}, ${x}.encode());`;
    case "bool": return `${w}.tagged(${n}, WIRE_VARINT).varint(${x} ? 1 : 0);`;
    case "string": return `${w}.bytes(${n}, utf8(${x}), true);`;
    case "bytes": return `${w}.bytes(${n}, ${x}, true);`;
    case "double": return `${w}.tagged(${n}, WIRE_FIXED64).double(${x});`;
    case "int32": case "int64": case "enum": return `${w}.tagged(${n}, WIRE_VARINT).int64(${x});`;
    case "uint32": case "uint64": return `${w}.tagged(${n}, WIRE_VARINT).varint(${x});`;
  }
}

/** The statement writing x to a packed list. */
function writePacked(v: Value, x: string): string {
  switch (kindOf(v)) {
    case "bool": return `e.varint(${x} ? 1 : 0);`;
    case "double": return `e.double(${x});`;
    case "uint32": case "uint64": return `e.varint(${x});`;
    default: return `e.int64(${x});`;
  }
}

// Fields outside a oneof by number, then each oneof's.
function sortedFields(m: DescMessage): DescField[] {
  const key = (f: DescField) => (f.oneof ? 2 ** 29 + m.oneofs.indexOf(f.oneof) * 2 ** 20 : 0) + f.number;
  return [...m.fields].sort((a, b) => key(a) - key(b));
}

class Module {
  lines: string[] = [];
  imports = new Map<string, Set<string>>();
  /** This file's class names: another file's of the same name is imported under an alias. */
  local = new Set<string>();
  /** Its message classes, for the registry. */
  names: string[] = [];
  module: string;
  file: DescFile;

  constructor(module: string, file: DescFile) {
    this.module = module;
    this.file = file;
    const declare = (m: DescMessage) => {
      for (const d of [m, ...m.nestedEnums]) this.local.add(tsName(d));
      m.nestedMessages.forEach(declare);
    };
    file.messages.forEach(declare);
    for (const e of file.enums) this.local.add(tsName(e));
    file.enums.forEach((e) => this.enum(e));
    file.messages.forEach((m) => this.message(m));
  }

  p(line: string): void { this.lines.push(line); }

  /** How this file names m, importing it when it is another file's. */
  ref(m: DescMessage): string {
    const name = tsName(m);
    const from = moduleOf(m.file);
    if (from === this.module) return name;
    if (!this.imports.has(from)) this.imports.set(from, new Set());
    this.imports.get(from)!.add(name);
    return this.local.has(name) ? from + "_" + name : name;
  }

  type(v: Value): string {
    switch (kindOf(v)) {
      case "message": return this.ref((v as { message: DescMessage }).message);
      case "bool": return "boolean";
      case "string": return "string";
      case "bytes": return "Uint8Array";
      default: return "number";
    }
  }

  /** A field's type and what it starts as. */
  field(f: DescField): [string, string] {
    const t = this.type(valueOf(f));
    if (f.fieldKind === "map") {
      const map = `Map<${this.type(keyOf(f))}, ${t}>`;
      return [map, `new ${map}()`];
    }
    if (f.fieldKind === "list") return [t + "[]", "[]"];
    return hasPresence(f) ? [t + " | null", "null"] : [t, zero(valueOf(f))];
  }

  /** The expression reading one value from the reader r, its wire type already checked. */
  readOne(v: Value, r: string): string {
    switch (kindOf(v)) {
      case "message": return `${this.type(v)}.decode(${r}.bytes())`;
      case "bool": return r + ".varint() !== 0";
      case "string": return r + ".string()";
      case "bytes": return `copy(${r}.bytes())`;
      case "double": return r + ".double()";
      case "int32": return r + ".int32()";
      case "int64": case "enum": return r + ".int64()";
      case "uint32": return r + ".uint32()";
      case "uint64": return r + ".varint()";
    }
  }

  enum(e: DescEnum): void {
    if (!wanted.has(e.typeName)) return;
    this.p(`export class ${tsName(e)} {`);
    for (const v of e.values) this.p(`  static readonly ${v.name}: number = ${v.number};`);
    this.p("}");
    this.p("");
  }

  message(m: DescMessage): void {
    m.nestedEnums.forEach((e) => this.enum(e));
    m.nestedMessages.forEach((n) => this.message(n));
    if (!wanted.has(m.typeName)) return;
    const name = tsName(m);
    this.names.push(name);
    const fields = sortedFields(m);
    this.p(`export class ${name} {`);
    for (const f of fields) {
      const [type, init] = this.field(f);
      this.p(`  ${fieldName(f)}: ${type} = ${init};`);
    }
    this.p("");
    this.p("  encode(): Uint8Array {");
    this.p("    const w = new ProtoWriter();");
    for (const f of fields) this.encodeField(f);
    this.p("    return w.finish();");
    this.p("  }");
    this.p("");
    this.p(`  static decode(b: Uint8Array): ${name} {`);
    this.p(`    const m = new ${name}();`);
    this.p("    const r = new ProtoReader(b);");
    this.p("    while (r.next()) {");
    this.p("      switch (r.field) {");
    for (const f of fields) this.decodeField(f);
    this.p("        default:");
    this.p("          r.skip();");
    this.p("      }");
    this.p("    }");
    this.p("    return m;");
    this.p("  }");
    this.p("}");
    this.p("");
  }

  encodeField(f: DescField): void {
    const n = f.number;
    const v = valueOf(f);
    const x = "this." + fieldName(f);
    if (f.fieldKind === "map") {
      this.p(`    for (const k of sortedKeys(${x})) {`);
      this.p("      const e = new ProtoWriter();");
      this.p(`      ${writeOne("e", keyOf(f), 1, "k")}`);
      this.p(`      const x = ${x}.get(k);`);
      this.p(`      if (x !== undefined) ${writeOne("e", v, 2, "x")}`);
      this.p(`      w.message(${n}, e.finish());`);
      this.p("    }");
    } else if (f.fieldKind === "list" && f.packed) {
      this.p(`    if (${x}.length > 0) {`);
      this.p("      const e = new ProtoWriter();");
      this.p(`      for (const x of ${x}) ${writePacked(v, "x")}`);
      this.p(`      w.message(${n}, e.finish());`);
      this.p("    }");
    } else if (f.fieldKind === "list") {
      this.p(`    for (const x of ${x}) ${writeOne("w", v, n, "x")}`);
    } else if (hasPresence(f)) {
      this.p(`    const f${n} = ${x};`);
      this.p(`    if (f${n} !== null) ${writeOne("w", v, n, "f" + n)}`);
    } else {
      this.p(`    if (!(${isZero(v, x)})) ${writeOne("w", v, n, x)}`);
    }
  }

  decodeField(f: DescField): void {
    const v = valueOf(f);
    const x = "m." + fieldName(f);
    this.p(`        case ${f.number}:`);
    if (f.fieldKind === "map") {
      const k = keyOf(f);
      const type = this.type(v);
      this.p("          if (r.wire === WIRE_BYTES) {");
      this.p("            const e = new ProtoReader(r.bytes());");
      this.p(`            let k: ${this.type(k)} = ${zero(k)};`);
      this.p(`            let x: ${type} = ${v.kind === "message" ? `new ${type}()` : zero(v)};`);
      this.p("            while (e.next()) {");
      this.p(`              if (e.field === 1 && e.wire === ${wireOf(k)}) k = ${this.readOne(k, "e")};`);
      this.p(`              else if (e.field === 2 && e.wire === ${wireOf(v)}) x = ${this.readOne(v, "e")};`);
      this.p("              else e.skip();");
      this.p("            }");
      this.p(`            ${x}.set(k, x);`);
      this.p("          } else r.skip();");
    } else if (f.fieldKind === "list" && f.packed) {
      this.p("          if (r.wire === WIRE_BYTES) {");
      this.p("            const e = new ProtoReader(r.bytes());");
      this.p(`            while (e.more()) ${x}.push(${this.readOne(v, "e")});`);
      this.p(`          } else if (r.wire === ${wireOf(v)}) ${x}.push(${this.readOne(v, "r")});`);
      this.p("          else r.skip();");
    } else if (f.fieldKind === "list") {
      this.p(`          if (r.wire === ${wireOf(v)}) ${x}.push(${this.readOne(v, "r")});`);
      this.p("          else r.skip();");
    } else {
      this.p(`          if (r.wire === ${wireOf(v)}) {`);
      this.p(`            ${x} = ${this.readOne(v, "r")};`);
      for (const other of f.oneof?.fields ?? []) {
        if (other !== f) this.p(`            m.${fieldName(other)} = null;`);
      }
      this.p("          } else r.skip();");
    }
    this.p("          break;");
  }

  text(): string {
    const head = [
      `// Code generated by packages/owner-ts/tools/protogen from ${this.file.name}.proto. DO NOT EDIT.`,
      "",
      `import { ProtoReader, ProtoWriter, WIRE_BYTES, WIRE_FIXED64, WIRE_VARINT, copy, sortedKeys, utf8 } from "../bytes";`,
    ];
    for (const from of [...this.imports.keys()].sort()) {
      const names = [...this.imports.get(from)!].map((n) => (this.local.has(n) ? `${n} as ${from}_${n}` : n)).sort();
      head.push(`import { ${names.join(", ")} } from "./${from}";`);
    }
    return [...head, "", ...this.lines].join("\n").trimEnd() + "\n";
  }
}

collect();
const root = join(import.meta.dirname, "..");
mkdirSync(join(root, "src/gen"), { recursive: true });
// The registry (tests only): each message's full name → a re-encoding of bytes through its class.
const registry = [
  "// Code generated by packages/owner-ts/tools/protogen. DO NOT EDIT.",
  "// Each message's full name → decode then encode (the tests check it gives the same bytes back).",
  "",
];
const lines: string[] = [];
for (const f of files) {
  const m = new Module(f.module, f.file);
  writeFileSync(join(root, "src/gen", f.module + ".ts"), m.text());
  registry.push(`import * as ${f.module} from "../src/gen/${f.module}";`);
  for (const n of m.names) {
    lines.push(`  REENCODE.set("${f.file.proto.package}.${n.replaceAll("_", ".")}", (b: Uint8Array): Uint8Array => ${f.module}.${n}.decode(b).encode());`);
  }
}
registry.push("", "export const REENCODE: Map<string, (b: Uint8Array) => Uint8Array> = new Map<string, (b: Uint8Array) => Uint8Array>();",
  "export function registerAll(): void {", ...lines, "}", "");
writeFileSync(join(root, "test/registry.ts"), registry.join("\n"));
