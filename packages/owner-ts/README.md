# owner-ts

The phone's owner role in TypeScript, for the HarmonyOS app (工单 #232 P4, route R1: the protocol stack rewritten
in ArkTS instead of loading the shared core as a `.so`). It speaks to the relay and the machines exactly as the core
in the Android and iPhone apps does (`rust/crates/aide-owner`), and gives the app the same fifteen LocalService methods, in process.

The code is written in the ArkTS subset of TypeScript (typed classes, no `any`, no object literals as types, no
structural typing), so the same files build in the HarmonyOS app and run under Node for the tests. The port's
specification is `PORT-SPEC-232-R1-OWNER.md` in the handover repository.

## Layout

| Module | What |
|---|---|
| `src/bytes.ts` | UTF-8, base32, protobuf reading and writing |
| `src/gen/*.ts` | Message classes, generated from the protos (`tools/protogen`) |
| `src/identity.ts` | Ids, the Signed envelope, the owner's root chain and the certificates it signs |
| `src/relay.ts`, `src/relaymsg.ts` | Log in and set up (public Connect calls), the WebSocket, admission |
| `src/stream.ts`, `src/yamux.ts` | The byte stream and its length-prefixed frames; yamux (client) |
| `src/hpack.ts`, `src/h2.ts`, `src/connect.ts` | HTTP/2 client and Connect (unary and server streams) |
| `src/x509.ts`, `src/tls13.ts`, `src/tunnel.ts` | The tunnel certificate, TLS 1.3 with mutual auth, the machine checked |
| `src/link.ts` | Staying connected to the relay; the control client; one tunnel per machine |
| `src/replica.ts` | What the device knows: the relay's lists (WatchOwner), each machine's Watch |
| `src/owner.ts` | The fifteen methods, Watch assembled for the screens, the platform interfaces |

The platform comes in through interfaces (`Platform` in `src/owner.ts`, `TlsCrypto` and `DeviceKey` in
`src/crypto.ts`, `Http` and `WsDialer` in `src/relay.ts`): HarmonyOS's in the app, Node's in `test/`.

## Checks

```sh
pnpm install           # at the repository's root, once
npm test               # Node 22+, Rust: against the real relay, machines and TLS peer built from this repository
npm run lint:arkts     # HarmonyOS's ArkTS checker over src (needs the OpenHarmony SDK; ARKTS_SDK=<sdk>/ets)
npm run generate       # src/gen and test/registry.ts, after a .proto changes (`make generate` does it too)
```

The tests check each layer against another implementation: message bytes against protobuf-es, signatures and chains
against samples `aide-identity` reads too (`testdata/identity.json`), TLS with a machine's own end of the tunnel
(`aide-peer`'s `tlspeer` example), and the whole role against `aide-relay` and `aided`.
