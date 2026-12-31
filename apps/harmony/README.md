# Aide for HarmonyOS NEXT

The phone app for HarmonyOS NEXT (工单 #232 P4). Route R1 (裁定记录（六）): no shared core. The owner role is the
TypeScript one in `packages/owner-ts`, in the ArkTS subset, and runs in the app's own process. The pages call it as the
Android and iPhone apps call their core (`rust/crates/aide-mobile`): the same fifteen LocalService methods, with the same messages.

## Layout

| Path | What |
|---|---|
| `AppScope/`, `build-profile.json5`, `hvigor*`, `oh-package.json5` | The project (Stage model), bundle `com.aide.app`, API 12 (HarmonyOS 5.0.0) and up |
| `entry/src/main/ets/core/` | The owner role, copied from `packages/owner-ts/src` by `scripts/sync-core.sh` (not committed) |
| `entry/src/main/ets/platform/` | What the owner role runs on: Crypto Architecture Kit, HUKS (the device key), Network Kit (HTTP, WebSocket), preferences |
| `entry/src/main/ets/model/` | The world as Watch tells it, a session's timeline, the words in both languages, the calls |
| `entry/src/main/ets/pages/`, `view/` | The pages, after the design in the handover repository (`design/232-harmony`) |

The tabs are the other phones' (会话 / Bot / 派活 / 机器 / 设置). A session or a conversation opens over them, and on
a wide window (a foldable open, a tablet: 600 vp and up) beside them (Navigation in Auto mode). The pages stay out of
the status bar's cut-out and above the gesture bar: the window is not immersive. What comes and goes on a page moves
(`view/Motion.ets`); one switch in Settings turns that off.

## Building

1. `scripts/sync-core.sh` (copies the owner role in).
2. Open `apps/harmony` in DevEco Studio and run, or `hvigorw assembleHap`. Signing is each deployer's own (裁定第 7 条):
   DevEco Studio's automatic signing with their Huawei account, or their own certificate in `build-profile.json5`.

## Checks without the build tools

The build tools need a Huawei account to download; the OpenHarmony SDK does not. `tools/check.cjs` checks the app
with it as the build would: the SDK's own TypeScript, with the ArkUI declarations and the API kits, type-checks every
page and platform file, and HarmonyOS's ArkTS checker checks them:

```sh
ARKTS_SDK=<sdk>/ets node tools/check.cjs
```

CI runs it (`.github/workflows/harmony.yml`), with `packages/owner-ts`'s tests against the real relay and machines.

## No background notifications

By ruling (裁定记录（七）, 2026-12-02), the first release has no background notifications, here as on the iPhone (no
Push Kit, no APNs): the app is up to date while it is open. Push credentials are bound to the bundle name, so a
deployer could not make their own for `com.aide.app`; push comes later, following whoever builds the app.

## Not done yet

- Built and run on a device: needs DevEco Studio or the command-line tools (a Huawei login) and a NEXT device.
- As on the iPhone's first release: attachments, rooms with several bots, the doorbell's approval page, account
  settings (password, sign out, devices).
