import SwiftUI
import UIKit

/// The iPhone app (工单 #232 P2): the owner role runs in this process (the core, rust/crates/aide-mobile), the pages talk to it on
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
                .modifier(FollowsMotion())
                .onAppear { model.start() }
                .onOpenURL { model.openURL($0) }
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
    @State private var section: PadRoot.Section? = .sessions
    @State private var session: String?
    @State private var bot: String?
    @State private var leaving = false
    @State private var leaveError: String?

    private var canPresentWake: Bool {
        model.started
            && model.world.watched
            && model.world.status.isInitialized
            && !model.world.status.isSignedOut
            && !model.world.status.isRemoved
    }

    var body: some View {
        Group {
            if let why = model.startFailure {
                VStack(spacing: 12) {
                    Image(systemName: "exclamationmark.triangle").font(.largeTitle).foregroundStyle(Fluent.danger)
                    Text(why).multilineTextAlignment(.center)
                }
                .padding(32)
            } else if !model.started || !model.world.watched {
                ProgressView(t("Starting…", "正在启动…"))
            } else if model.world.status.isRemoved {
                VStack(spacing: 16) {
                    Image(systemName: "person.crop.circle.badge.xmark").font(.largeTitle).foregroundStyle(Fluent.danger)
                    Text(t("This device was removed from the account.", "这台设备已被移出账号。")).font(.headline)
                    Text(t("Sign in again with your account to reconnect.", "重新登录你的账号即可恢复连接。"))
                        .font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center)
                    if let leaveError {
                        Text(leaveError).font(.footnote).foregroundStyle(Fluent.danger).multilineTextAlignment(.center)
                    }
                    Button {
                        Task {
                            leaving = true
                            leaveError = await model.leave()
                            if leaveError == nil { session = nil; bot = nil }
                            leaving = false
                        }
                    } label: {
                        if leaving { ProgressView() } else { Text(t("Sign in again", "重新登录")).bold() }
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(leaving)
                }
                .padding(32)
            } else if model.world.status.isInitialized && model.world.status.isSignedOut {
                SignedOutView(onReset: { session = nil; bot = nil })
            } else if !model.world.status.isInitialized {
                LoginView()
            } else if width == .regular {
                PadRoot(section: $section, session: $session, bot: $bot)
            } else {
                MainTabs(section: $section, session: $session, bot: $bot)
            }
        }
        .onChange(of: model.world.status) { st in
            if !st.isInitialized || st.isSignedOut || st.isRemoved {
                session = nil
                bot = nil
                model.pendingWakeCode = nil
            }
        }
        .sheet(isPresented: Binding(get: { canPresentWake && model.pendingWakeCode != nil }, set: { if !$0 { model.pendingWakeCode = nil } })) {
            if let code = model.pendingWakeCode {
                WakeLinkSheet(code: code)
                    .environmentObject(model)
            }
        }
    }
}

/// Shown when the current profile is initialized but signed out: restores keys via SignIn or opens a fresh profile.
struct SignedOutView: View {
    @EnvironmentObject var model: AppModel
    let onReset: () -> Void
    @State private var busy = false
    @State private var failure: String?

    var body: some View {
        let account = model.world.status.account ?? ""
        VStack(spacing: 16) {
            Image(systemName: "person.crop.circle.badge.exclamationmark").font(.largeTitle).foregroundStyle(Fluent.accent)
            Text(t("Signed out", "已退出登录")).font(.headline)
            Text(account.isEmpty
                 ? t("You signed out on this device. Sign in again to reconnect.", "你已在这台设备上退出登录，重新登录即可恢复连接。")
                 : t("You signed out of \(account) on this device. Sign in again to reconnect.", "你已在这台设备上退出账号 \(account)，重新登录即可恢复连接。"))
                .font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center)
            if let failure {
                Text(failure).font(.footnote).foregroundStyle(Fluent.danger).multilineTextAlignment(.center)
            }
            Button {
                Task {
                    busy = true
                    failure = await model.signIn()
                    busy = false
                }
            } label: {
                if busy { ProgressView() } else { Text(t("Sign in again", "重新登录")).bold() }
            }
            .buttonStyle(.borderedProminent)
            .disabled(busy)
            Button(t("Use another account…", "使用其他账号…")) {
                Task {
                    busy = true
                    failure = await model.addProfile()
                    if failure == nil { onReset() }
                    busy = false
                }
            }
            .disabled(busy)
        }
        .padding(32)
    }
}

/// Approves a doorbell link opened via aide://wake?code=...
struct WakeLinkSheet: View {
    @EnvironmentObject var model: AppModel
    @Environment(\.dismiss) private var dismiss
    let code: String
    @State private var info: OpenWakeLinkResponse?
    @State private var failure: String?
    @State private var check: WakeCheck?
    @State private var saved = false
    @State private var signingSecret: String?
    @State private var copiedSecret = false
    @State private var busy = false

    private func approve(keep: Bool) {
        Task {
            busy = true
            failure = nil
            switch await model.approveWake(code: code, keep: keep) {
            case let .success(res):
                check = res.check
                saved = res.wake != nil || (res.check?.ok ?? false)
                let secret = (res.signingSecret ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
                signingSecret = secret.isEmpty ? nil : secret
                if saved && signingSecret == nil && (res.check?.ok ?? false) {
                    model.pendingWakeCode = nil
                    dismiss()
                }
            case let .failure(f):
                failure = f.text
            }
            busy = false
        }
    }

    private func checkFailureText(_ c: WakeCheck) -> String {
        if let reason = c.reason, !reason.isEmpty {
            if let status = c.status, status > 0 { return "HTTP \(status) · \(reason)" }
            return reason
        }
        if let status = c.status, status > 0 {
            return t("The webhook answered HTTP \(status).", "Webhook 返回了 HTTP \(status)。")
        }
        return t("The test ring could not reach the webhook.", "试叫没能连上这个 Webhook。")
    }

    var body: some View {
        NavigationStack {
            Form {
                if saved {
                    Section {
                        if check?.ok ?? false {
                            Label(t("Doorbell is on and answered the test ring.", "门铃已开启，试叫已收到回应。"), systemImage: "checkmark.circle.fill")
                                .foregroundStyle(Fluent.success)
                        } else {
                            Label(t("Doorbell saved, though the test ring failed.", "门铃已保存，但试叫未通过。"), systemImage: "exclamationmark.triangle")
                                .foregroundStyle(Fluent.warning)
                            if let check {
                                Text(checkFailureText(check)).font(.footnote).foregroundStyle(.secondary)
                            }
                        }
                    }
                    if let secret = signingSecret {
                        Section(t("Signing secret (shown once)", "签名密钥（仅显示这一次）")) {
                            Text(secret).font(.footnote.monospaced()).textSelection(.enabled)
                            Button {
                                UIPasteboard.general.string = secret
                                copiedSecret = true
                            } label: {
                                Label(copiedSecret ? t("Copied", "已复制") : t("Copy signing secret", "复制签名密钥"), systemImage: copiedSecret ? "checkmark" : "doc.on.doc")
                            }
                        }
                    }
                    Section {
                        Button {
                            model.pendingWakeCode = nil
                            dismiss()
                        } label: {
                            HStack { Spacer(); Text(t("Done", "完成")).bold(); Spacer() }
                        }
                    }
                } else if let info {
                    Section(t("Doorbell request", "门铃请求")) {
                        if let name = info.name, !name.isEmpty { LabeledContent(t("Agent", "Agent"), value: name) }
                        if let url = info.url, !url.isEmpty { LabeledContent("URL", value: url) }
                        if let hint = info.authorizationHint, !hint.isEmpty { LabeledContent(t("Key", "密钥"), value: hint) }
                        if let shint = info.signingSecretHint, !shint.isEmpty { LabeledContent(t("Signing secret", "签名密钥"), value: shint) }
                        if let problems = info.problems, !problems.isEmpty {
                            ForEach(Array(problems.enumerated()), id: \.offset) { _, p in
                                Label(p.message ?? t("Invalid doorbell configuration", "门铃配置无效"), systemImage: "exclamationmark.triangle")
                                    .foregroundStyle(Fluent.danger)
                            }
                        }
                    }
                    if let check, !(check.ok ?? false) {
                        Section {
                            Label(checkFailureText(check), systemImage: "exclamationmark.triangle").foregroundStyle(Fluent.danger)
                            Button {
                                approve(keep: true)
                            } label: {
                                HStack { Spacer(); if busy { ProgressView() } else { Text(t("Keep anyway", "仍要保留")) }; Spacer() }
                            }
                            .disabled(busy)
                        }
                    }
                    if let failure {
                        Section { Label(failure, systemImage: "exclamationmark.circle").foregroundStyle(Fluent.danger) }
                    }
                    Section {
                        Button {
                            approve(keep: false)
                        } label: {
                            HStack { Spacer(); if busy { ProgressView() } else { Text(t("Approve", "批准")).bold() }; Spacer() }
                        }
                        .disabled(busy || !(info.problems ?? []).isEmpty)
                    }
                } else if let failure {
                    Label(failure, systemImage: "exclamationmark.circle").foregroundStyle(Fluent.danger)
                } else {
                    HStack { Spacer(); ProgressView(); Spacer() }
                }
            }
            .navigationTitle(t("Doorbell", "门铃"))
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(t("Close", "关闭")) {
                        model.pendingWakeCode = nil
                        dismiss()
                    }
                }
            }
            .task(id: code) {
                info = nil
                failure = nil
                check = nil
                saved = false
                signingSecret = nil
                copiedSecret = false
                switch await model.openWakeLink(code: code) {
                case let .success(r): info = r
                case let .failure(f): failure = f.text
                }
            }
        }
    }
}
