import SwiftUI

/// The home of a logged-in phone: sessions, assigning work, the machines, settings (the Android app's tabs, the
/// parts P2 has so far).
struct MainTabs: View {
    @Binding var section: PadRoot.Section?
    @Binding var session: String?
    @Binding var bot: String?

    var body: some View {
        TabView(selection: Binding(get: { section ?? .sessions }, set: { section = $0 })) {
            SessionsView(selectedSession: $session)
                .tabItem { Label(t("Sessions", "会话"), systemImage: "bubble.left.and.bubble.right") }
                .tag(PadRoot.Section.sessions)
            BotsView(selectedBot: $bot)
                .tabItem { Label(t("Bots", "Bot"), systemImage: "person.2") }
                .tag(PadRoot.Section.bots)
            NewTaskView(opened: { id in section = .sessions; session = id })
                .tabItem { Label(t("New Task", "派活"), systemImage: "plus.circle") }
                .tag(PadRoot.Section.newTask)
            MachinesView()
                .tabItem { Label(t("Machines", "机器"), systemImage: "desktopcomputer") }
                .tag(PadRoot.Section.machines)
            SettingsView()
                .tabItem { Label(t("Settings", "设置"), systemImage: "gearshape") }
                .tag(PadRoot.Section.settings)
        }
    }
}

/// Assigning work: a machine, one of its projects, a coding agent that can work there, and what to do; the new
/// session's page opens.
struct NewTaskView: View {
    @EnvironmentObject var model: AppModel
    var embedded: Bool = false
    /// Where a started session goes (the iPad's columns choose it, P3); nil: its page opens here.
    var opened: ((String) -> Void)? = nil
    @State private var machineId = ""
    @State private var projectId = ""
    @State private var agent = ""
    @State private var prompt = ""
    @State private var sendKey = SendKey()
    @State private var busy = false
    @State private var failure: String?
    @State private var path: [String] = []

    private var machines: [Machine] { model.world.machines.filter { $0.online ?? false } }
    private var projects: [Project] { model.world.projects.filter { $0.machineId == machineId } }
    private var agents: [AgentStatus] {
        let m = machines.first { $0.machineId == machineId }
        let allowed = projects.first { $0.projectId == projectId }?.agents ?? []
        return (m?.status?.agents ?? []).filter { ($0.available ?? false) && !($0.hidden ?? false) && (allowed.isEmpty || allowed.contains($0.name)) }
    }

    private var canStart: Bool {
        !busy
            && machines.contains(where: { $0.machineId == machineId })
            && projects.contains(where: { $0.projectId == projectId })
            && agents.contains(where: { $0.name == agent })
            && !prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    var body: some View {
        if embedded {
            formBody
        } else {
            NavigationStack(path: $path) {
                formBody
                    .navigationDestination(for: String.self) { SessionView(sessionId: $0).id($0) }
            }
        }
    }

    private var formBody: some View {
        Form {
            if machines.isEmpty {
                Text(t("No machine is online. Start Aide on a computer to assign it work.", "没有在线的机器。在电脑上打开 Aide 后就能派活。")).foregroundStyle(.secondary)
            } else {
                Picker(t("Machine", "机器"), selection: $machineId) {
                    ForEach(machines) { Text($0.machineName ?? $0.machineId).tag($0.machineId) }
                }
                Picker(t("Project", "项目"), selection: $projectId) {
                    ForEach(projects) { Text($0.title).tag($0.projectId) }
                }
                .disabled(projects.isEmpty)
                Picker(t("Agent", "Agent"), selection: $agent) {
                    ForEach(agents, id: \.name) { Text(agentTitle($0.name)).tag($0.name) }
                }
                .disabled(agents.isEmpty)
                Section(t("What to do", "要做什么")) {
                    TextField(t("Describe the task", "描述这件活"), text: $prompt, axis: .vertical).lineLimit(4 ... 12)
                }
                if let failure {
                    Label(failure, systemImage: "exclamationmark.circle").foregroundStyle(Fluent.danger)
                }
                Button {
                    Task {
                        guard canStart else { return }
                        busy = true
                        let task = prompt.trimmingCharacters(in: .whitespacesAndNewlines)
                        switch await model.start(machineId: machineId, projectId: projectId, agent: agent, prompt: task, key: sendKey.of(machineId, projectId, agent, task)) {
                        case let .success(id):
                            prompt = ""
                            sendKey.taken()
                            failure = nil
                            if let opened { opened(id) } else { path = [id] }
                        case let .failure(f): failure = f.text
                        }
                        busy = false
                    }
                } label: {
                    HStack { Spacer(); if busy { ProgressView() } else { Text(t("Start", "开始")).bold() }; Spacer() }
                }
                .disabled(!canStart)
            }
        }
        .animation(Motion.spring, value: failure)
        .animation(Motion.spring, value: machines.isEmpty)
        .navigationTitle(t("New Task", "派活"))
        .onAppear(perform: pickDefaults)
        .onChange(of: model.world.machines) { _ in pickDefaults() }
        .onChange(of: model.world.projects) { _ in pickDefaults() }
        .onChange(of: machineId) { _ in projectId = projects.first?.projectId ?? ""; agent = agents.first?.name ?? "" }
        .onChange(of: projectId) { _ in if !agents.contains(where: { $0.name == agent }) { agent = agents.first?.name ?? "" } }
    }

    private func pickDefaults() {
        if !machines.contains(where: { $0.machineId == machineId }) { machineId = machines.first?.machineId ?? "" }
        if !projects.contains(where: { $0.projectId == projectId }) { projectId = projects.first?.projectId ?? "" }
        if !agents.contains(where: { $0.name == agent }) { agent = agents.first?.name ?? "" }
    }
}

/// The owner's machines: online or when last seen, its sessions at work, its coding agents and their state.
struct MachinesView: View {
    @EnvironmentObject var model: AppModel
    var embedded: Bool = false

    var body: some View {
        if embedded {
            listBody
        } else {
            NavigationStack { listBody }
        }
    }

    private var listBody: some View {
        List {
            if model.world.machines.isEmpty {
                Text(t("No machines yet. Install Aide on a computer and log in with the same account.", "还没有机器。在电脑上装 Aide 并用同一个账号登录。")).foregroundStyle(.secondary)
            }
            ForEach(model.world.machines) { m in
                Section {
                    ForEach((m.status?.agents ?? []).filter { !($0.hidden ?? false) }, id: \.name) { a in
                        HStack {
                            Text(agentTitle(a.name))
                            Spacer()
                            Text(agentState(a)).font(.caption).foregroundStyle(.secondary)
                        }
                    }
                } header: {
                    HStack {
                        Circle().fill((m.online ?? false) ? Fluent.success : Color.secondary).frame(width: 8, height: 8)
                        Text(m.machineName ?? m.machineId)
                        Spacer()
                        Text((m.online ?? false) ? t("\(m.status?.runningSessions ?? 0) at work", "\(m.status?.runningSessions ?? 0) 个在干活") : t("Offline · \(agoText(m.lastSeen))", "离线 · \(agoText(m.lastSeen))"))
                            .font(.caption)
                    }
                }
            }
        }
        .animation(Motion.spring, value: model.world.machines)
        .navigationTitle(t("Machines", "机器"))
    }

    private func agentState(_ a: AgentStatus) -> String {
        if !(a.available ?? false) { return t("Not installed", "未安装") }
        if a.loggedIn ?? false { return [t("Logged in", "已登录"), a.version ?? ""].filter { !$0.isEmpty }.joined(separator: " · ") }
        if a.loginUnconfirmed ?? false { return t("Login not confirmed", "登录未确认") }
        return t("Not logged in", "未登录")
    }
}

/// The account this phone is logged in with, the server, the connection and the version.
struct SettingsView: View {
    @EnvironmentObject var model: AppModel
    var embedded: Bool = false
    @State private var login: GetLoginResponse?
    @State private var leaving = false
    @State private var leaveError: String?

    var body: some View {
        if embedded {
            formBody
        } else {
            NavigationStack { formBody }
        }
    }

    private var formBody: some View {
        Form {
            Section(t("Account", "账号")) {
                row(t("Account", "账号"), login?.account ?? model.world.status.account ?? "")
                row(t("Server", "服务器"), login?.server ?? model.world.status.relayUrl ?? "")
                row(t("Connection", "连接"), model.world.status.isConnected ? t("Connected", "已连接") : t("Reconnecting…", "正在重连…"))
            }
            MotionSetting()
            Section(t("About", "关于")) {
                row(t("Version", "版本"), model.world.status.version ?? "")
            }
            if let leaveError {
                Section { Label(leaveError, systemImage: "exclamationmark.circle").foregroundStyle(Fluent.danger) }
            }
            Section {
                Button(role: .destructive) {
                    Task {
                        leaving = true
                        leaveError = await model.leave()
                        leaving = false
                    }
                } label: {
                    HStack {
                        Spacer()
                        if leaving { ProgressView() } else { Text(t("Sign out", "退出登录")) }
                        Spacer()
                    }
                }
                .disabled(leaving)
            }
        }
        .navigationTitle(t("Settings", "设置"))
        .task { login = await model.login() }
    }

    private func row(_ k: String, _ v: String) -> some View {
        HStack { Text(k); Spacer(); Text(v).foregroundStyle(.secondary).lineLimit(1) }
    }
}
