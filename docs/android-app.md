# The Android app

> Status: first build (2026-11-16, WO #1); notifications through the app's
> own connection, kept in the background by a foreground service
> (2026-11-17, §4.1; Xiaomi's Mi Push was given up the same day and removed
> on 2026-11-18, §4.2). A Kotlin + Jetpack Compose app for Android 11 and later, with
> the iPhone app's core features; the rest is listed in §8.

The Android phone is one of its owner's **devices**: it logs in to the
owner's server with the account and password, and the server signs it in at
once ([accounts.md](accounts.md)). It holds no root key, approves nothing
and signs nothing, and sees every machine's sessions. It is never a machine.

## 1. What it does

| Place | What it shows |
|---|---|
| Logging in | The server, the owner's account and password ([accounts.md](accounts.md)): nothing to approve or compare. Or a new server, with the setup code it printed and the account and password it will keep |
| Sessions | Every machine's sessions by state (Needs You, In Progress, Recent), each with who sent the work (the agent's grant name, "Her", or "You", and the name it started under), the coding agent, project, machine and state; older pages on request. One put off (「稍后再看」, §1.2) waits in a folded group of its own. Under them, the past year's tokens by coding agent or by machine (工单 #142) |
| A session | Its conversation, live: the owner's messages, the agent's replies (a reply being written shows as it is written), tool calls folded into one line a run, opening to each call and its result, questions and how they were resolved. At the bottom the agent's question to answer (options, multi-select, free text, secrets hidden) or leave to the agent, or Interrupt while it works. More in §1.1 |
| Hand work | Sessions' 派活 button: the owner's contacts ([personas.md](personas.md)); one picked, a message to it goes on in its session or starts one with its presets, which then opens. Contacts are added, changed and deleted here too |
| Needs you | The sessions waiting for an answer |
| A coding agent | How it stands in the bar, under its name; a tap there says it in full (what an unknown state means, its avatar, the way to the Machines tab). Its conversations in one list, each once: the one the next message goes to first, marked Current, then the newest, with what each does now, its project and when; a tap opens one, its ⋯ sends the next message there, archives or deletes it; New conversation is on the heading. Tasks only for what other agents handed it that waits, runs or was not opened. Its own app's sessions fold under their count. What stands in the way (signing in, DSH's plugin) shows only while it does, the plugin as one line with its install and Why |
| A room | Its messages, opened at the newest. How it is run is one button in the bar: a sheet with the six modes and what each does, a round table's limit and speaking order, a designated speaker. Its members and their states are behind its name, or in the ⋯. A line over the messages only while it runs, is paused, stopped at its limit, or holds back a blind review's answers, with what can be done (pause, stop, resume, reveal). Whom the next message wakes is said in the empty box; members are named from the box's own row |
| Machines | How many agents are ready, not known or at work (a count of none is not said). Each machine: updating, unreachable or offline (online is the dot on its face), platform, sessions running of its limit, its coding agents (version, signed in), its projects, its Aide's version with updating it, Check Agents Again |
| Settings | The account (§3): its name and server; changing the name or the password, and turning logging in off or on, each with the current password. The devices, each but this phone with Sign Out. This phone: server, account, the app's version with Check for Updates (§6.2), the connection (connected, reconnecting, disconnected), the switch for staying connected in the background, notifications (§4), Motion (on or off, kept on this phone) |
| Notifications | Through the app's own connection (§4.1): a new session, a question, a failure, Her; a tap opens what it is about |
| Her | The machines that run Her (§5) |

Nothing is signed on the phone, and nothing waits for it: no pairing codes,
verification codes or digits, no approvals of machines, agents or devices,
and no approvals of what agents (Her included) do (the owner's rulings of
2026-11-20, [accounts.md](accounts.md)).

Words are English, or Chinese on a phone set to Chinese (`ui/Words.kt`).

### 1.1 On a session's page

- **The next question.** Answered (or declined) here, the page goes on by
  itself to the latest other session that asks, with 「已回答，这是下一个」 and
  the way back over it. It stays when the answer failed or the session's
  message box holds something not sent. For a second the new question takes no
  tap: it may have been meant for the one before (`nextAsking`,
  `ui/SessionPage.kt`).
- **Find** (「在会话里查找」 in the ⋯). What was written and answered, not the
  tools' steps; over the whole conversation, whose earlier parts are read
  while the bar is open. It starts at the latest match, or from the row in
  view when scrolled up (`model/Find.kt`, `ui/FindInSession.kt`; the
  desktop's twin finds the same).
- **「从这里开始是新的」** stands over the first row that came since the
  session was last read: on this phone (the last event shown, kept here), or
  on any device (the turns seen,
  [session-states.md](session-states.md) §7). With more than a screen of it
  the page opens there, else at the end. None for a session never opened,
  after only the owner's own message, or for what comes while the page is in
  front (`model/NewSince.kt`).
- **Quote** (「引用」 on an agent's reply's long press, and for a part of it in
  the menu of text selected in 「选择文字」): into the message box as a Markdown
  quote, after what it holds. Only where the owner can write
  (`model/Quote.kt`, `ui/QuoteSelection.kt`).
- **What a turn came to** (#325), one quiet line under its reply, as on the
  desktop: how long it went, the files it changed, the lines added and
  removed (「用时 1 分 24 秒 · 改了 3 个文件 +48 −7」). Only for a turn that went
  well and changed files or went on for a minute or more; a tap opens its
  changes. It is worked out from the turn's own start and end events: with
  its start not read yet, no time (`Item.TurnSum` in `model/Transcript.kt`).

### 1.2 稍后再看

A session is put off from its long press in any list, or its ⋯ (a
conversation's, its page's), to one of the desktop's four times (in an hour,
tonight at 8, tomorrow at 9, next Monday at 9), said at the foot with an
undo. Its machine keeps the time ([session-states.md](session-states.md) §7,
"Put off"). Until then it is in no count, badge or list of what needs the
owner, and tells nothing; Home lists it under 「稍后再看」, folded, with when
it comes back and 「现在就看」. Then it is in Needs You (「到点了，该看了」),
told once (§4.1), until it is opened on some device. The rules are
`model/Later.kt`, the twin of `packages/core` `later.ts`, `LaterTest` with the
same cases. As on the desktop the entry always shows: an older machine does
not know the call, and the app says that Aide there needs updating.

## 2. How it is built

```
apps/android/
├── app/src/main/java/io/aide/android/
│   ├── AideApp.kt, MainActivity.kt   the core started with the process; the window
│   ├── api/       Connect client (JSON codec) for LocalService, its messages
│   ├── model/     AppModel (state, actions, Watch, lifecycle), World, Transcript, links, answers, the account's checks
│   ├── connection/ the foreground service that keeps the connection in the background, its switch (§4.1)
│   ├── push/      notifications: what the Watch brings as notices (LiveNotices), showing them
│   ├── update/    the app's updates: the release's signed feed, the APK, Android's installer (§6.2)
│   └── ui/        Compose screens
├── app/src/test/  JVM unit tests
├── scripts/build-core.sh   the Rust core → build/core/aidecore.aar
├── scripts/build.sh        the core, the app and its tests → build/Aide-<version>.apk
└── scripts/feed.mjs        the release's update feed beside the APK, signed (§6.2)
rust/crates/aide-mobile/  the core as the phone apps bind it (libaidecore; android/java: its Java classes)
```

- **The same core as the iPhone's.** `rust/crates/aide-mobile` wraps
  `aide_owner::mobile` (the owner role without a local machine) in a few
  calls: `start(dataDir)` (port and token), `resume`, `pause`,
  `networkChanged`, `pathChanged`. Android reaches them through JNI
  (`src/jvm.rs`, the class `io.aide.android.aidecore.Aidecore`), the iPhone
  app through a C interface wrapped in Objective-C (`src/ffi.rs`, `ios/`).
- **LocalService on loopback.** As on the iPhone: `127.0.0.1` at a random
  port, a bearer token made at each launch. The app speaks Connect with the
  JSON codec over OkHttp (`api/Connect.kt`: unary calls, server streams'
  envelopes); `network_security_config.xml` allows plain HTTP to
  `127.0.0.1` alone. The core's own connections (the relay, the machines)
  are the core's own.
- **In front and behind.** `ProcessLifecycleOwner`: in front the core runs
  (`Resume`) and the app follows the owner's world through one `Watch` and a
  session's events through `StreamSessionEvents` (follow, drafts); behind,
  the connection service keeps the core and the `Watch` running (§4.1), or,
  with it switched off, the core pauses (`Pause`: no relay), as
  the iPhone does. A change of network (`ConnectivityManager`) connects
  again at once.
- **Motion.** One set of durations, curves and springs (`Motion` in
  `ui/Theme.kt`) and one small set of ways to move (`ui/Fx.kt`: a list's row,
  what folds open, what comes and goes in a line, words that change). One
  switch decides whether anything moves (`ui/MotionSetting.kt`): the window's
  composition, its dialogs, sheets and menus with it, runs on its duration
  scale, so off makes everything arrive at once; what loops asks
  `reducedMotion()`. Never chosen, Android's "remove animations" counts as
  off. Nothing loops while a list scrolls, and what moves is read where it is
  drawn or placed, not where it is composed.
  What comes, goes or takes another's place does so through `Reveal` or
  `RevealOf` (the rest moves along), `Appear` (nothing else moves), `Swap`
  (one in the other's place), `WordFade`, `itemMotion` (every keyed row of a
  list) and `easedFill` (a state's colour, eased in the drawing alone).
  Material's sheets and snackbar move as they are, under the same switch.
- **Data.** `filesDir/aide` (the owner role's), no backup or device
  transfer (`data_extraction_rules.xml`): it holds this phone's device key,
  which another phone must not take over (it logs in itself).

## 3. Logging in and the account

- **Onboarding** (`ui/Onboarding.kt`), two ways: **登录 / Log in** (server,
  account, password: `LogIn`, platform `android`, the phone's name as its
  label) and **设置新的服务器 / Set up a new server** (server, the setup code
  it printed, the account and the password it will keep, at least 8
  characters and not the account name, checked as the server checks them:
  `Setup`). A server typed as `http://` or a bare IP address is warned of:
  the password and setup code would cross the network readable. A phone
  that another device signed out says so, forgets that owner (`Leave`) and
  logs in again.
- **Settings › Account** (`ui/Settings.kt`, `GetLogin`, `SetLogin`): the
  account and the server to type on a new device; the name or the password
  changed, or logging in turned off or on, each with the current password.
  A new password signs out the other devices and every agent that logged
  in (the phone says so before, and how many after); this phone and the
  machines stay. An old password login waiting to be converted is
  converted with its password.
- **Settings › Devices** (`ListDevices`, the `Watch`'s devices,
  `RemoveDevice`): every device of the owner; any but this phone can be
  signed out (登出), Her's data on its machine erased first if asked.

## 4. Notifications

The owner's phone is a Xiaomi 15 Pro on HyperOS's Chinese ROM, without
Google Play services, so FCM cannot reach it; Xiaomi's Mi Push now
takes only enterprise developers, which the owner decided against
(2026-11-17). So the app hears of what needs the owner the way the desktop
app does: through its own connection to the relay, kept up in the
background by a foreground service.

### 4.1 The app's own connection (in use)

1. **What is notified.** The core's `Watch` brings every change of the
   owner's world (sessions, machines and their Her).
   `push/LiveNotices.kt` compares each with what it saw before, by the
   desktop's rules (`packages/core` `notices.ts`, `apps/desktop` `notify.ts`),
   and says what is new as the notices a machine seals for a phone
   (`session.v1.Notice`): a session started by someone other than the owner
   after the app first looked; a question (also one still waiting when the
   app starts); a failure (not an interruption); an assistant's newer
   message in Her, unless muted; a session the owner put off (§1.2) whose
   time has come, which tells nothing before that. The kinds are
   the iPhone's defaults (`noticeKinds`; finished turns are not notified).
   They are shown by `Push.notify` (`Notices.kt` `show`):
   one notification a session (and one per assistant), a tap opening the
   session or Her; on a locked
   screen only the generic "Something needs you" (`VISIBILITY_PRIVATE`).
   What is no longer pending is taken back: a question answered here or
   elsewhere, a session due and opened, Her read everywhere.
   A question of one single choice, or one that takes words, is answered
   from its notification (`push/QuestionActions.kt`): its options as
   buttons, and **Reply** for a typed answer (Android shows three buttons
   at most: with more options, two of them, and Reply or the session's
   page). A button needs the phone unlocked. `AnswerReceiver` sends the
   answer, its process started for it when the app was not running: the
   core is kept up until the answer went (25 seconds at most), for that
   question alone. The notification says how it goes: sending, already
   taken care of, or why it was not sent, its buttons still there.
   Nothing new reaches the relay or the machines: no registration, no push
   service, nothing for Xiaomi.
2. **Staying connected.** Once the phone is joined to an owner, and while
   **Settings › This phone › Stay connected in the background** is on (the
   default), the app starts `ConnectionService`, a foreground service
   (`foregroundServiceType="specialUse"`: none of the other types fits a
   connection to one's own server, and `dataSync` is limited to 6 hours a
   day from Android 15) with a quiet ongoing notification ("Aide is
   connected", its channel of low importance). While it runs, the core
   stays resumed and the `Watch` goes on when the app goes behind, so
   notices come while the app is in the background or the screen is locked.
   Switched off, the service stops and the app is as before: the core
   pauses behind, and notices come only while the app is open.
3. **Reconnecting.** The core already tries the relay again with
   exponential backoff (1 s, doubling, at most 10 s) and at once when the
   network changes (Wi-Fi to cellular and back: `NetworkChanged`,
   `PathChanged`). The app shows the connection as **connected**,
   **reconnecting** (a network but no relay) or **disconnected** (no
   network) on Settings › This phone, under each page's title, and in the
   service's notification. Back online, the `Watch` brings the world again:
   a question that waits, a session started meanwhile
   is notified then; a failure, or a Her message already read, that came
   and went while disconnected is not.
4. **When the system ends it.** `START_STICKY`: the system starts the
   service again when it reclaimed it, when Android allows it then (12+
   may refuse a start from the background; the service then stops). Nothing
   goes around the system's limits: no wake locks, no second process, no
   alarms. On HyperOS, swiping Aide away from Recents or a force stop
   ends it; notices then wait until the app is opened. To keep it alive
   longer the app asks once (skippable, not again) to set **Battery saver:
   No restrictions** and **Autostart: on** (§4.2), with a button to the
   app's settings page; the same button stays on Settings › This phone.
5. **Permissions.** `POST_NOTIFICATIONS` (asked on Android 13+, now in
   every build), `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_SPECIAL_USE`.

The limits, accepted by the owner: it is not a push service. A service
HyperOS killed hears nothing until the app runs again, and the phone keeps
a connection open (and the core's `Watch`, compared each second) while it
runs.

### 4.2 HyperOS settings

Mi Push, built in the second round and given up on 2026-11-17 (Xiaomi's
developer platform registers enterprises only), was removed on 2026-11-18
with the fork's subtraction (C4): the relay's sender, the app's receiver
and its notice key are gone; the relay refuses a registration for it.


HyperOS stops apps in the background and keeps them from starting
themselves. For notices while Aide is closed (these also keep §4.1's
connection service alive longer, and are what its guide asks for):

- **Notifications**: Settings › Notifications & status bar › App
  notifications › Aide: allowed, with lock screen and banners
  (悬浮通知、锁屏通知).
- **Autostart** (自启动): Settings › Apps › Manage apps › Aide ›
  Autostart: on, so that the system may start the connection service again.
- **Battery** (省电策略): Settings › Apps › Manage apps › Aide › Battery
  saver: **No restrictions** (无限制).
- Optionally lock Aide in Recents (pull its card down, 锁定), so
  clearing Recents spares it.

### 4.3 Not yet

Choosing which kinds come (fixed as the iPhone's defaults), FCM for phones with
Google Play services (a `Pusher` beside APNs, with the owner's own
Firebase project), notices for a phone whose app is not running at all.

## 5. Her

> **Gone (2026-11-21):** Aide no longer has Her (work order #17); the
> app's Her panel was removed. Kept as the record.

The core already carries everything Her needs (`HerOpen`, `HerCall`,
`HerSend`, docs/her-server.md), so the app has a minimal Her panel without
any change to it: the machines that run Her (any platform her runs on), and
on each, her default assistant's

- **conversation**: its snapshot and events (`bots/open`), the owner's
  messages and what Her sent (`send_to_user`), a task that failed; sending
  words (`HerSend`, kept on the phone until the machine is back); Her acts
  without asking for approvals;
- **routines**, read-only (from `bots/subscribe`);
- **memory**, read-only (`bots/memory`).

Turning Her on or off and connectors are set from the desktop app. Not there: pictures and files, quoting a
message, other assistants, secure cards, sub-agents' progress, settings
(§8).

## 6. Building and installing

Needs Rust with the Android targets, a JDK 17 or later, and the Android SDK
with `platforms;android-36`, `build-tools;35.0.0` and an NDK:

```
rustup target add aarch64-linux-android x86_64-linux-android
sdkmanager --sdk_root="$ANDROID_HOME" "platform-tools" "platforms;android-36" "build-tools;35.0.0" "ndk;27.3.13750724"
ANDROID_HOME=<sdk> apps/android/scripts/build.sh          # → apps/android/build/Aide-0.0.0-dev.apk
adb install -r apps/android/build/Aide-0.0.0-dev.apk
```

`build.sh` runs Gradle (`./gradlew`, its wrapper fetches Gradle 8.14.3),
whose `preBuild` runs `build-core.sh` (`rust/crates/aide-mobile`, built by
cargo with the NDK's clang for `arm64-v8a` and `x86_64`, skipped when
nothing under `rust/` changed; `FORCE=1` builds again), then
`assembleRelease` and the unit tests (`SKIP_TESTS=1` skips them).
`VERSION=0.1.2` stamps the version, and the `versionCode` Android compares
before installing over the app: `major×1 000 000 + minor×1 000 + patch`
(1 002 003 for 1.2.3; a pre-release such as `1.2.3-rc1` takes its base
version's), 1 for a development build (`0.0.0-dev`, and the `android`
workflow's `0.0.0-<commit>`) or a version it can't read; a minor or patch of
1000 or more fails the build rather than number it wrongly
(`app/build.gradle.kts`, the same as `versionCodeOf` in `model/AppUpdate.kt`,
which a unit test holds them to). Android refuses to install a lower
`versionCode` over a higher one, so a development build installs over a
release only once the release is uninstalled (logging in again), or when built
with a `VERSION` above it. The APK is the release build — not
debuggable, so the system compiles it and Compose's own profiles apply (a
debuggable build scrolls far worse on a phone, 工单 #55) — with the application
id the published APKs have always had (`io.aide.android.debug`), so it installs
over them. `-Pshots` with the unit-test task renders each main page as a
picture instead (`app/build/outputs/roborazzi`, Robolectric). Outputs and caches stay out of git
(`apps/android/.gitignore`).

### 6.1 The app's signing key

Android installs a new version over the old only when both are signed with
the same key. Every APK GitHub builds (the `android` workflow's, on each
change, and the release's) is therefore signed with one fixed key, the app's
own: a PKCS #12 keystore, alias `aide`, whose certificate's SHA-256 is

```
DE:97:97:AE:37:45:09:54:6B:D5:34:DF:69:C5:91:21:0B:33:D9:61:20:E0:8C:38:09:2C:3C:8E:15:2D:D1:79
```

- The keystore and its passwords are never in the repository. The workflows
  read them from the repository secrets `ANDROID_KEYSTORE_BASE64` (the
  keystore, base64), `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS` and
  `ANDROID_KEY_PASSWORD`, and give them to Gradle as `AIDE_ANDROID_KEYSTORE`
  (a path), `AIDE_ANDROID_KEYSTORE_PASSWORD`, `AIDE_ANDROID_KEY_ALIAS` and
  `AIDE_ANDROID_KEY_PASSWORD` (`app/build.gradle.kts`). The same variables
  sign a build made elsewhere; without them Gradle signs with its own debug
  key, which no other build shares.
- `scripts/check-signature.sh <apk>` checks, with `apksigner`, that every
  signature an APK carries is this certificate. Both workflows run it
  after building; the release uploads nothing it fails. A run without the
  secrets fails, except a pull request from a fork (given no secrets), which
  builds with a throwaway key and says so.
- Losing the key means no later version can install over the app; it is kept
  outside GitHub as well. Do not generate another.
- An APK signed before the key (each CI run had its own throwaway key) does
  not take an update: uninstall it once, then install; later versions install
  over it, staying logged in.

### 6.2 Updates

The app checks for updates itself (工单 #192), as the Windows app does
([windows.md](windows.md) §6.2), from the **latest** release on GitHub:
nothing until a release is promoted (`promote.yml`), so a prerelease is never
offered.

- **The feed.** The release workflow's `android` job, after building the APK
  and checking its signature (§6.1), runs `apps/android/scripts/feed.mjs` on
  it: `RELEASES-android.json`, beside the APK, says
  `{version, url, sha256, size, notesUrl}` (the APK's download address, its
  SHA-256 and size, the release's page), and `RELEASES-android.json.sig` is
  its signature by the release key (`RELEASE_SIGNING_KEY`, ECDSA P-256 with
  SHA-256, DER), made as the Windows feed's is. Both are uploaded with the APK;
  `release-check.sh` (with `android` in `RELEASE_APPS`, as the release
  workflow sets it; `promote.yml -f apps="win32-x64 android"` checks it again)
  checks the signature, the version, the APK's name, SHA-256 and size.
- **The check.** The app reads
  `https://github.com/samir2015dzh/aide/releases/latest/download/RELEASES-android.json`
  and its `.sig` with OkHttp, and reads the feed only once the signature is
  the release key's: its public half is `scripts/release-pubkey.pem`, which
  the build puts in `BuildConfig.RELEASE_PUBLIC_KEY` (so
  `scripts/release-usekey.sh` changes it for the app too), checked with
  `java.security` (`SHA256withECDSA`, an X.509 SubjectPublicKeyInfo). A
  missing or wrong signature, or a feed whose fields aren't a version, HTTPS
  addresses, a SHA-256 and a size, is a failure, never an update. The feed's
  version is compared with the app's (`BuildConfig.VERSION_NAME`) as the
  desktop compares versions. A development build (version `0.0.0-…`) never
  checks: Settings says so.
- **When.** Quietly when the app opens, at most once a day (the time is kept
  in the app's preferences, `updates`): only a newer version is said (a
  notice, and Settings shows it); a failure waits for the next day. Asked for
  with **Check for Updates** (检查更新) beside the version in Settings › This
  phone, which then says what came of it: up to date, the new version with
  its release notes (the release's page), or why it failed (GitHub
  unreachable, no feed for Android in the latest release, not signed, not
  readable), with the detail under it. While the quiet check runs, Settings
  says it is checking and Check for Updates waits.
- **Download and Install** (下载并安装) downloads the APK into the app's cache
  (`cacheDir/update`, the old one removed first) with its progress, stops as
  soon as it is larger than the feed's size, and keeps it only if its size and
  SHA-256 are the feed's. It then hands it to Android's installer in a
  `PackageInstaller` session (`REQUEST_INSTALL_PACKAGES`); the installer's
  answer comes to a receiver of the app's that isn't exported
  (`update.InstallStatus`), which shows Android's confirmation. **Android
  always asks the owner to confirm the install**, and the app says so; the
  new version replaces the app, keeping its data and login (same key, §6.1,
  and a higher `versionCode`). Cancelled, the downloaded APK waits under
  **Install** (安装). Android shows the confirmation only to an app in front,
  so a download that ends in the background also waits under Install; while
  the app waits on the confirmation, **Install Again** (重新安装) hands the
  same APK over in a new session, for a confirmation that never showed or
  was left unanswered. The APK is checked again (size, SHA-256) before each
  install, and **Try Again** after a failed install uses it without
  downloading it again. When the app starts, the cache keeps only an APK of a
  version newer than the running one. Any error of the download is a failure
  to try again, never a crash.
- **Install unknown apps.** Until the owner allows Aide to install apps
  (`canRequestPackageInstalls`), Download and Install explains it and opens
  Android's "Install unknown apps" setting at Aide's switch
  (`ACTION_MANAGE_UNKNOWN_APP_SOURCES`); they come back and press it again.
- An APK installed before this (`versionCode` 1) updates to a release's
  like any other; one built from source keeps version `0.0.0-dev` and never
  checks.

## 7. Tests

- `apps/android/scripts/build.sh` (or `./gradlew :app:testDebugUnitTest`):
  JVM unit tests of the Connect client against a server playing the core
  (unary, streams, errors, what requests carry), the protojson models (as
  the core writes them), the world (resets, merges, buckets, who sent
  a session), transcripts, answers, links, the account's checks (a new
  account and password, plain HTTP, what failures say) and its requests
  (`LogIn`, `Setup`, `GetLogin`, `SetLogin`, `ListDevices`, `RemoveDevice`),
  Her's protocol, and notices: each kind as shown in English
  and Chinese, what a tap opens; the
  notices the `Watch` brings (`LiveNoticesTest`: Watch messages as the core
  writes them in, the notices and what is taken back out: the first look,
  new sessions not the owner's, failures but not interruptions, questions,
  Her muted or read, nothing before logging in or once signed out) and the
  connection as shown.
- Updates (§6.2): `AppUpdateTest` (the `versionCode` of versions, which
  versions check, comparing versions, the feed read only with the release
  key's signature, both a feed signed in the test and the fixture
  `feed.mjs` wrote and signed with a throwaway key, in
  `app/src/test/resources/update`; each field checked; a download kept only
  with the feed's size and SHA-256; the quiet check once a day);
  `ReleaseSourceTest` (the feed, its signature and the APK fetched from a
  server playing GitHub, its redirect too: refused without the signature, with
  another key's or with the feed changed, and what the server gets wrong said
  apart; a wrong download leaves nothing); `UpdateBuildTest` (the build's
  `versionCode` is `versionCodeOf`'s, its key is `release-pubkey.pem`'s, what
  Settings says in both languages). Android's installer itself is tried on a
  phone.
- `cargo test -p aide-mobile` in `rust/`: the binding (start), and the Java
  classes against it on this computer's JVM (skipped without a JDK).
- `make e2e RUN=TestAndroidCore`: the bound core end to end, driven
  as the app drives it: logs in to the owner's server with the account and
  password (platform `android`) and is among the owner's devices at once;
  an agent logs in with the account, and the phone follows its session
  live, gets its question, answers it, and the session ends with the
  answer. Beside it the
  test follows the core's `Watch` as the app does (the JSON codec): the
  agent and the question show there before the phone answers;
  then the owner starts a session of their own, Muse one that fails, and
  one that asks while the relay is stopped: the `Watch` shows the relay
  gone, then back (the core reconnecting by itself), then the question.
  With `AIDE_ANDROID_WATCH_RECORD=<file>` it writes that `Watch` out,
  for `LiveNoticesReplayTest`, which plays it through `World` and
  `LiveNotices` as `AppModel` does (`app/src/test/resources/watch-recorded.jsonl`
  is one such recording, from before accounts: the request to connect it
  also carries is no longer read; the env var makes it play a fresh one):
  Muse's three sessions but not the owner's, both questions (the second
  only once reconnected), the failure, and what is taken back.
- `make e2e RUN=TestPutOffSession`: a session put off, due and opened,
  between the desktop and the bound core, which asks as the app does. With
  `AIDE_ANDROID_LATER_RECORD=<file>` it writes what the phone read for
  `LaterTest` (`later-recorded.json`).
- `make e2e RUN=TestPushNotices` also checks that the relay refuses
  a registration for a push service it doesn't know (Mi Push's, since its
  removal).
- Not yet: UI tests on a device or emulator, so the connection service
  itself (started, kept, restarted, switched off) is checked on the phone
  (§4.1).

## 8. Not yet (compared with the iPhone app)

- Notifications: answering from them, choosing their kinds (§4.3).
- The public demo; Overview (work counts, charts); search; grouping, sorting
  and archived sessions in the list; archive, rename, delete a session; the
  diff and session info; Markdown, code colours, math and diagrams in
  replies (shown as plain text); a tool call's whole output
  (`ReadToolOutput`); conversations kept on the phone (`world.pb`).
- Grants: renew, change scope, rename, disconnect, pause (an agent that
  logs in gets every project and coding agent, until revoked).
- Machines: rename, remove, pause; coding agents' defaults and projects;
  profiles (more than one owner); sign out,
  leave, erase everything.
- Joining or setting up through the official service (sign-in in a
  browser); QR codes; a hosted center's `.well-known` connect URL.
- Her beyond §5.
- Words in Android resources (they are in code, English and Chinese).
