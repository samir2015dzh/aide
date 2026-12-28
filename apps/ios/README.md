# Aide for iPhone and iPad (工单 #232 P2, P3)

The owner's app for iPhone: SwiftUI, with the same Go core as the Android app (`cmd/aide-mobile/android`, bound with
gomobile as `Aidecore.xcframework`) running in the app's process and serving LocalService on 127.0.0.1.

- `scripts/build-core.sh` builds `build/Aidecore.xcframework` (macOS with Xcode); with `AIDE_CORE=rust`, from the Rust
  core (`rust/crates/aide-mobile`, 工单 #320 O2) under the same Objective-C names, so the app is unchanged. Go's stays
  the default.
- `project.yml` is the Xcode project's spec: `xcodegen generate` makes `Aide.xcodeproj` (not kept here).
- `.github/workflows/ios.yml` builds the core, runs the unit tests on a simulator and makes an unsigned IPA.

The app is given as an IPA that people sign themselves with their own certificate (工单 #232 裁定记录（二）): no App
Store, no TestFlight for now. One app for both: on an iPad at regular width it has its own columns (`UI/PadRoot.swift`,
the handover's design/232-ipad); at compact width (an iPhone, or an iPad in ⅓ Split View or Slide Over) the tabs.
