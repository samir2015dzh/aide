import SwiftUI

/// The home page's sessions (as the Android Sessions tab): waiting on you, at work, and the recent ones, each with its
/// title, project, machine, state and when it last changed.
struct SessionsView: View {
    @EnvironmentObject var model: AppModel
    @Binding var selectedSession: String?
    @State private var path: [String] = []
    @State private var loadingOlder = false
    @State private var olderFailure: String?

    var body: some View {
        let g = model.world.groups
        NavigationStack(path: $path) {
            List {
                if !model.world.status.isConnected {
                    Section {
                        Label(t("Not connected to your server: reconnecting…", "没连上你的服务器：正在重连…"), systemImage: "wifi.exclamationmark")
                            .foregroundStyle(Fluent.warning)
                    }
                }
                if g.needsYou.isEmpty && g.working.isEmpty && g.recent.isEmpty && model.world.next == nil {
                    Section {
                        Text(t("No sessions yet. Work you send to your machines shows up here.", "还没有会话。派给机器的活会出现在这里。"))
                            .foregroundStyle(.secondary)
                    }
                }
                group(t("Needs you", "需要你"), g.needsYou)
                group(t("Working", "进行中"), g.working)
                group(t("Recent", "最近"), g.recent)
                if model.world.next != nil {
                    Section {
                        Button(loadingOlder ? t("Loading…", "加载中…") : t("Load older sessions", "加载更早的会话"), action: loadOlder)
                            .disabled(loadingOlder)
                    } footer: {
                        if let olderFailure { Text(olderFailure).foregroundStyle(Fluent.danger) }
                    }
                }
            }
            .animation(Motion.spring, value: [g.needsYou, g.working, g.recent].map { $0.map(\.sessionId) })
            .animation(Motion.spring, value: model.world.status.isConnected)
            .listStyle(.insetGrouped)
            .navigationTitle(t("Sessions", "会话"))
            .navigationDestination(for: String.self) { id in SessionView(sessionId: id).id(id) }
            .onAppear {
                if let s = selectedSession, path.last != s { path = [s] }
            }
            .onChange(of: selectedSession) { s in
                if let s, path.last != s { path = [s] }
                else if s == nil && !path.isEmpty { path = [] }
            }
            .onChange(of: path) { p in
                if selectedSession != p.last { selectedSession = p.last }
            }
        }
    }

    private func loadOlder() {
        loadingOlder = true
        Task {
            olderFailure = await model.loadOlder()
            loadingOlder = false
        }
    }

    @ViewBuilder
    private func group(_ title: String, _ sessions: [Session]) -> some View {
        if !sessions.isEmpty {
            Section(title) {
                ForEach(sessions) { s in
                    NavigationLink(value: s.sessionId) { SessionRow(s: s, world: model.world) }
                }
            }
        }
    }
}

struct SessionRow: View {
    let s: Session
    let world: World

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(title).font(.body.weight(.semibold)).lineLimit(1)
                Spacer()
                Text(agoText(s.updatedAt)).font(.caption).foregroundStyle(.secondary)
            }
            HStack(spacing: 6) {
                Text(stateWord(s)).font(.caption.weight(.medium)).foregroundStyle(color)
                Text("·").foregroundStyle(.secondary)
                Text("\(world.projectTitle(s.machineId, s.projectId)) · \(world.machineName(s.machineId))")
                    .font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
        }
        .padding(.vertical, 2)
    }

    private var title: String {
        let t0 = (s.title ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        return t0.isEmpty ? t("Untitled", "未命名") : t0
    }

    private var color: Color {
        if World.needsYou(s) { return World.turnFailed(s) ? Fluent.danger : Fluent.warning }
        if World.atWork(s) { return Fluent.accent }
        return .secondary
    }
}
