# owner-ts

The phone's owner role in TypeScript, for the HarmonyOS app (工单 #232 P4, route R1: the protocol stack rewritten
in ArkTS instead of loading the Go core as a `.so`). It speaks to the relay and the machines exactly as the Go core
in the Android and iPhone apps does, and gives the app the same fifteen LocalService methods, in process.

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
npm test               # Node 22+, Go: against the real relay, machines and TLS peer built from this repository
npm run lint:arkts     # HarmonyOS's ArkTS checker over src (needs the OpenHarmony SDK; ARKTS_SDK=<sdk>/ets)
go run ./packages/owner-ts/tools/protogen   # from the repository root, after a .proto changes
```

The tests check each layer against what Go makes: message bytes (`testdata/protofill`), signatures and chains
(`testdata/gen`), TLS with Go's `crypto/tls` (`testdata/tlspeer`), and the whole role against a relay and machines
(`testdata/world`).
