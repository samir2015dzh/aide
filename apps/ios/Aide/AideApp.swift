import SwiftUI

/// The iPhone app (工单 #232 P2): the owner role runs in this process (the Go core), the pages talk to it on
/// 127.0.0.1; in front it follows the owner's world, in the background iOS suspends it.
@main
struct AideApp: App {
    @StateObject private var model = AppModel()
    @Environment(\.scenePhase) private var phase

    var body: some Scene {
        WindowGroup {
            RootView()
                .environmentObject(model)
                .tint(Fluent.accent)
                .onAppear { model.start() }
        }
        .onChange(of: phase) { p in
            switch p {
            case .active: model.resume()
            case .background: model.pause()
            default: break
            }
        }
    }
}

/// Fluent's few colours this app uses (#106: the Android app's Fluent look), light and dark.
enum Fluent {
    static let accent = Color(red: 0x0F / 255, green: 0x6C / 255, blue: 0xBD / 255)
    static let danger = Color(red: 0xC5 / 255, green: 0x0F / 255, blue: 0x1F / 255)
    static let warning = Color(red: 0xBC / 255, green: 0x4B / 255, blue: 0x09 / 255)
    static let success = Color(red: 0x10 / 255, green: 0x7C / 255, blue: 0x10 / 255)
}

/// The first page: why the core can't start, the login while this phone is not the owner's, else the home page.
struct RootView: View {
    @EnvironmentObject var model: AppModel
    /// Regular on an iPad in full screen and ½ / ⅔ Split View: the columns (P3); compact on an iPhone, and on an iPad in
    /// ⅓ Split View or Slide Over: the iPhone's tabs.
    @Environment(\.horizontalSizeClass) private var width

    var body: some View {
        if let why = model.startFailure {
            VStack(spacing: 12) {
                Image(systemName: "exclamationmark.triangle").font(.largeTitle).foregroundStyle(Fluent.danger)
                Text(why).multilineTextAlignment(.center)
            }
            .padding(32)
        } else if !model.started || !model.world.watched {
            ProgressView(t("Starting…", "正在启动…"))
        } else if !model.world.status.isInitialized {
            LoginView()
        } else if width == .regular {
            PadRoot()
        } else {
            MainTabs()
        }
    }
}
