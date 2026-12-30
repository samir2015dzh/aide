// Each message of the owner role's protos filled in: every field set, lists and maps with two entries, a oneof's
// first member, fields that know whether they are set given their zero.
import { create, ScalarType, type DescMessage } from "@bufbuild/protobuf";
import { reflect, type ReflectMessage } from "@bufbuild/protobuf/reflect";
import { files, hasPresence, keyOf, valueOf, type Value } from "../tools/protos.ts";

function sample(v: Value, i: number): unknown {
  if (v.kind === "enum") return v.enum.values.at(-1)!.number;
  if (v.kind === "message") throw new Error("a message is no scalar");
  switch (v.scalar) {
    case ScalarType.BOOL: return true;
    case ScalarType.STRING: return ["héllo ✓", "b", "c"][i];
    case ScalarType.BYTES: return new Uint8Array([0, 1, 2, i, 255]);
    case ScalarType.DOUBLE: return [1.5, -2.25e10, 3][i];
    case ScalarType.INT32: return [-7, 2147483647, -2147483648][i];
    case ScalarType.INT64: return [-1n, 1n << 52n, -(1n << 40n) - 3n][i];
    case ScalarType.UINT32: return [4294967295, 300, 1][i];
    case ScalarType.UINT64: return [(1n << 53n) - 1n, 1n << 33n, 5n][i];
  }
  throw new Error("no sample of the kind " + ScalarType[v.scalar]);
}

function zero(v: Value): unknown {
  if (v.kind === "enum") return 0;
  switch ((v as { scalar: ScalarType }).scalar) {
    case ScalarType.BOOL: return false;
    case ScalarType.STRING: return "";
    case ScalarType.BYTES: return new Uint8Array(0);
    case ScalarType.INT64: case ScalarType.UINT64: return 0n;
    default: return 0;
  }
}

export function filled(desc: DescMessage, depth = 0): ReflectMessage {
  const m = reflect(desc, create(desc));
  for (const f of desc.fields) {
    if (f.oneof && f.oneof.fields[0] !== f) continue;
    if (f.message && depth > 2) continue;
    const v = valueOf(f);
    const value = (i: number) => (v.kind === "message" ? filled(v.message, depth + 1) : sample(v, i));
    if (f.fieldKind === "map") {
      for (const i of [0, 1]) m.get(f).set(sample(keyOf(f), i + 1), value(i));
    } else if (f.fieldKind === "list") {
      for (const i of [0, 1]) m.get(f).add(value(i));
    } else {
      m.set(f, (v.kind !== "message" && hasPresence(f) ? zero(v) : value(0)) as never);
    }
  }
  return m;
}

export function* messages(of: DescMessage[] = files.flatMap((f) => f.file.messages)): Generator<DescMessage> {
  for (const m of of) {
    yield m;
    yield* messages(m.nestedMessages);
  }
}
