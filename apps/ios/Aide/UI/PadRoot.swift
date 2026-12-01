import SwiftUI

/// The iPad's home (工单 #232 P3; design/232-ipad in the handover): a sidebar of the app's sections and the machines,
/// the section's list, and the chosen item; a session gets an inspector beside it on a wide screen. At compact width
/// (Split View ⅓, Slide Over) RootView uses the iPhone's tabs instead: the columns are never squeezed.
struct PadRoot: View {
    enum Section: String, CaseIterable, Identifiable {
        case sessions, bots, newTask, machines, settings
        var id: String { rawValue }
        var title: String {
            switch self {
            case .sessions: return t("Sessions", "会话")
            case .bots: return t("Bots", "Bot")
            case .newTask: return t("New Task", "派活")
            case .machines: return t("Machines", "机器")
            case .settings: return t("Settings", "设置")
            }
        }
        var icon: String {
            switch self {
            case .sessions: return "bubble.left.and.bubble.right"
            case .bots: return "person.2"
            case .newTask: return "plus.circle"
            case .machines: return "desktopcomputer"
            case .settings: return "gearshape"
            }
        }
        var key: KeyEquivalent { KeyEquivalent(Character(String((Self.allCases.firstIndex(of: self) ?? 0) + 1))) }
    }

    @EnvironmentObject var model: AppModel
    @State private var section: Section? = .sessions
    @State private var session: String?
    @State private var bot: String?

    var body: some View {
        NavigationSplitView {
            sidebar
        } content: {
            content
        } detail: {
            detail
        }
        .background(shortcuts)
    }

    private var sidebar: some View {
        List(selection: $section) {
            ForEach(Section.allCases) { s in
                Label(s.title, systemImage: s.icon).tag(s)
                    .badge(s == .sessions ? model.world.groups.needsYou.count : 0)
            }
            SwiftUI.Section(t("Machines", "机器")) {
                ForEach(model.world.machines) { m in
                    HStack {
                        Circle().fill((m.online ?? false) ? Fluent.success : Color.secondary.opacity(0.5)).frame(width: 8, height: 8)
                        Text(m.machineName ?? m.machineId)
                    }
                }
            }
        }
        .navigationTitle("Aide")
    }

    @ViewBuilder
    private var content: some View {
        switch section ?? .sessions {
        case .sessions: PadSessionList(selection: $session)
        case .bots: PadBotList(selection: $bot)
        case .newTask: NewTaskView(opened: { id in section = .sessions; session = id })
        case .machines: MachinesView()
        case .settings: SettingsView()
        }
    }

    @ViewBuilder
    private var detail: some View {
        switch section ?? .sessions {
        case .sessions:
            if let session {
                GeometryReader { g in
                    HStack(spacing: 0) {
                        NavigationStack { SessionView(sessionId: session) }
                        if PadLayout.inspectorShown(width: g.size.width) {
                            Divider()
                            SessionInspector(sessionId: session).frame(width: PadLayout.inspectorWidth)
                        }
                    }
                }
                .id(session)
            } else {
                hint(t("Choose a session", "选一个会话"))
            }
        case .bots:
            if let bot, let b = model.world.clients.first(where: { $0.clientId == bot }) {
                NavigationStack { DirectChatView(clientId: bot, name: b.name, mailable: b.mailable ?? true) }.id(bot)
            } else {
                hint(t("Choose a bot", "选一个 Bot"))
            }
        default:
            hint("")
        }
    }

    private func hint(_ s: String) -> some View {
        Text(s).foregroundStyle(.secondary).frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    /// ⌘1–5 the sections, ⌘N a new task (the hardware keyboard's list shows them).
    private var shortcuts: some View {
        ZStack {
            ForEach(Section.allCases) { s in
                Button(s.title) { section = s }.keyboardShortcut(s.key, modifiers: .command)
            }
            Button(t("New Task", "派活")) { section = .newTask }.keyboardShortcut("n", modifiers: .command)
        }
        .opacity(0)
        .accessibilityHidden(true)
    }
}

/// The iPad's columns' widths (design/232-ipad): the inspector beside a session only where it leaves the conversation
/// room (the detail column at least this wide).
enum PadLayout {
    static let inspectorWidth: CGFloat = 260
    static func inspectorShown(width: CGFloat) -> Bool { width >= 760 }
}

/// The sessions, as the iPhone's list, with the one chosen.
struct PadSessionList: View {
    @EnvironmentObject var model: AppModel
    @Binding var selection: String?

    var body: some View {
        let g = model.world.groups
        List(selection: $selection) {
            if !model.world.status.isConnected {
                Label(t("Not connected to your server: reconnecting…", "没连上你的服务器：正在重连…"), systemImage: "wifi.exclamationmark")
                    .foregroundStyle(Fluent.warning)
            }
            group(t("Needs you", "需要你"), g.needsYou)
            group(t("Working", "进行中"), g.working)
            group(t("Recent", "最近"), g.recent)
        }
        .navigationTitle(t("Sessions", "会话"))
    }

    @ViewBuilder
    private func group(_ title: String, _ sessions: [Session]) -> some View {
        if !sessions.isEmpty {
            Section(title) {
                ForEach(sessions) { s in SessionRow(s: s, world: model.world).tag(s.sessionId) }
            }
        }
    }
}

/// The personal agents, as the iPhone's Bot page, with the one chosen.
struct PadBotList: View {
    @EnvironmentObject var model: AppModel
    @Binding var selection: String?

    var body: some View {
        let bots = personalAgents(model.world.clients, machineNames: model.world.machines.compactMap(\.machineName))
        List(selection: $selection) {
            ForEach(bots) { b in
                HStack {
                    Circle().fill((b.online ?? false) ? Fluent.success : Color.secondary.opacity(0.5)).frame(width: 8, height: 8)
                    Text(b.name)
                    Spacer()
                    if !(b.online ?? false), let seen = b.lastSeen { Text(agoText(seen)).font(.caption).foregroundStyle(.secondary) }
                }
                .tag(b.clientId ?? "")
            }
        }
        .navigationTitle(t("Bots", "Bot"))
    }
}

/// Beside a session on a wide iPad: its state, agent, project, machine and when it last changed.
struct SessionInspector: View {
    @EnvironmentObject var model: AppModel
    let sessionId: String

    var body: some View {
        let s = model.world.sessions[sessionId]
        VStack(alignment: .leading, spacing: 12) {
            Text(t("Session", "会话信息")).font(.headline)
            item(t("State", "状态"), s.map(stateWord) ?? "")
            item("Agent", agentTitle(s?.agent ?? ""))
            item(t("Project", "项目"), model.world.projectTitle(s?.machineId, s?.projectId))
            item(t("Machine", "机器"), model.world.machineName(s?.machineId))
            item(t("Last change", "最近变化"), agoText(s?.updatedAt))
            Spacer()
        }
        .padding(16)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(Color(.secondarySystemBackground))
    }

    private func item(_ k: String, _ v: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(k).font(.caption).foregroundStyle(.secondary)
            Text(v.isEmpty ? "—" : v)
        }
    }
}
