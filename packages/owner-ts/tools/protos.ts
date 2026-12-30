// The protos as `make generate` keeps them for the Rust code (rust/crates/aide-proto/aide.binpb), and the files of
// them the owner role speaks, under the names src/gen has them.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { createFileRegistry, fromBinary, ScalarType, type DescEnum, type DescField, type DescFile, type DescMessage } from "@bufbuild/protobuf";
import { FeatureSet_FieldPresence, FileDescriptorSetSchema } from "@bufbuild/protobuf/wkt";

export const repo = resolve(import.meta.dirname, "../../..");

const registry = createFileRegistry(
  fromBinary(FileDescriptorSetSchema, readFileSync(resolve(repo, "rust/crates/aide-proto/aide.binpb"))));

function file(name: string): DescFile {
  const f = registry.getFile(name);
  if (!f) throw new Error("aide.binpb has no " + name);
  return f;
}

export const files: { module: string; file: DescFile }[] = [
  { module: "wkt", file: file("google/protobuf/timestamp.proto") },
  ...["identity", "session", "machine", "relay", "local"].map((m) => ({ module: m, file: file(`aide/${m}/v1/${m}.proto`) })),
];

/** One value of a field: a list's element, a map's key or value. */
export type Value =
  | { kind: "message"; message: DescMessage }
  | { kind: "enum"; enum: DescEnum }
  | { kind: "scalar"; scalar: ScalarType };

export function valueOf(f: DescField): Value {
  if (f.message) return { kind: "message", message: f.message };
  if (f.enum) return { kind: "enum", enum: f.enum };
  return { kind: "scalar", scalar: f.scalar! };
}

export function keyOf(f: DescField & { fieldKind: "map" }): Value {
  return { kind: "scalar", scalar: f.mapKey };
}

/** A field that knows whether it is set: a message, proto3's optional, a oneof's member. */
export function hasPresence(f: DescField): boolean {
  return f.presence === FeatureSet_FieldPresence.EXPLICIT;
}
