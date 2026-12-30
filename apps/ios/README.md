# Aide for iPhone and iPad (工单 #232 P2, P3)

The owner's app for iPhone: SwiftUI, with the same core as the Android app (`rust/crates/aide-mobile`, here
`Aidecore.xcframework`) running in the app's process and serving LocalService on 127.0.0.1.

- `scripts/build-core.sh` builds `build/Aidecore.xcframework` (macOS with Xcode, and Rust with the
  targets `aarch64-apple-ios`, `aarch64-apple-ios-sim` and `x86_64-apple-ios`).
- `project.yml` is the Xcode project's spec: `xcodegen generate` makes `Aide.xcodeproj` (not kept here).
- `.github/workflows/ios.yml` builds the core, runs the unit tests on a simulator and makes an unsigned IPA.

The app is given as an IPA that people sign themselves with their own certificate (工单 #232 裁定记录（二）): no App
Store, no TestFlight for now. One app for both: on an iPad at regular width it has its own columns (`UI/PadRoot.swift`,
the handover's design/232-ipad); at compact width (an iPhone, or an iPad in ⅓ Split View or Slide Over) the tabs.

What changes on a page moves there (`UI/Motion.swift`): a view asks for `Motion.spring`, and one switch in Settings,
the phone's own Reduce Motion until it is touched, turns all of it off around the whole app.
