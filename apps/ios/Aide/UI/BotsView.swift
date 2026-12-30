import SwiftUI

/// The owner's personal agents (the Android Bot page's personal list): online first; each opens its conversation.
struct BotsView: View {
    @EnvironmentObject var model: AppModel
    @Binding var selectedBot: String?
    @State private var path: [String] = []

    var body: some View {
        let bots = personalAgents(model.world.clients, machineNames: model.world.machines.compactMap(\.machineName))
        NavigationStack(path: $path) {
            List {
                if bots.isEmpty {
                    Text(t("No personal agents yet. Connect one (Hermes, OpenClaw…) from the desktop app.", "还没有个人 agent。可以在桌面端连接一个（Hermes、OpenClaw 等）。"))
                        .foregroundStyle(.secondary)
                }
                ForEach(bots) { b in
                    NavigationLink(value: b.clientId ?? "") {
                        HStack {
                            Circle().fill((b.online ?? false) ? Fluent.success : Color.secondary.opacity(0.5)).frame(width: 8, height: 8)
                            Text(b.name)
                            Spacer()
                            if !(b.online ?? false), let seen = b.lastSeen { Text(agoText(seen)).font(.caption).foregroundStyle(.secondary) }
                        }
                    }
                }
            }
            .animation(Motion.spring, value: bots.map { "\($0.clientId ?? "") \($0.online ?? false)" })
            .navigationTitle(t("Bots", "Bot"))
            .navigationDestination(for: String.self) { id in
                DirectChatView(clientId: id, name: bots.first { $0.clientId == id }?.name ?? id,
                               mailable: bots.first { $0.clientId == id }?.mailable ?? true)
                    .id(id)
            }
            .onAppear {
                if let b = selectedBot, path.last != b { path = [b] }
            }
            .onChange(of: selectedBot) { b in
                if let b, path.last != b { path = [b] }
                else if b == nil && !path.isEmpty { path = [] }
            }
            .onChange(of: path) { p in
                if selectedBot != p.last { selectedBot = p.last }
            }
        }
    }
}

/// The conversation with a personal agent: its direct room on the host machine; each of the owner's messages says
/// what became of it, one that did not get through can be sent again in its place or, reaching nobody, taken back.
struct DirectChatView: View {
    @EnvironmentObject var model: AppModel
    let clientId: String
    let name: String
    let mailable: Bool
    @State private var room: Room?
    @State private var messages: [RoomMessage] = []
    @State private var read = false
    @State private var end = FollowEnd()
    @State private var text = ""
    @State private var sendKey = SendKey()
    @State private var light = false
    @State private var busy = false
    @State private var failure: String?
    @State private var deleting: RoomMessage?
    @State private var mutVersion = 0
    @State private var resendKeys: [String: String] = [:]

    var body: some View {
        VStack(spacing: 0) {
            ConversationScroll(end: end, rows: messages) {
                ForEach(messages) { m in bubble(m).id(m.messageId).transition(.rise) }
            }
            // One that comes in or goes moves; the conversation as it is first read is just there.
            .animation(read ? Motion.spring : nil, value: messages.map(\.messageId))
            .onChange(of: messages.isEmpty) { read = !$0 }
            if let failure {
                Label(failure, systemImage: "exclamationmark.circle").font(.footnote).foregroundStyle(Fluent.danger).padding(.horizontal, 16).padding(.top, 6)
                    .transition(.rise)
            }
            if !mailable {
                Text(t("\(name) can't take messages yet (its inbox isn't set up).", "\(name) 还收不了消息（它的收件箱还没开通）。"))
                    .font(.footnote).foregroundStyle(Fluent.warning).padding(.horizontal, 16).padding(.top, 6)
            }
            HStack(alignment: .bottom, spacing: 8) {
                Button { light.toggle() } label: {
                    Text(t("Light", "轻聊")).font(.caption.weight(.semibold)).padding(.horizontal, 8).padding(.vertical, 6)
                        .background(light ? Fluent.accent.opacity(0.15) : Color.clear, in: Capsule())
                }
                .accessibilityLabel(light ? t("Light chat on", "轻聊已开") : t("Light chat off", "轻聊已关"))
                TextField(light ? t("Quick chat with \(name)…", "和 \(name) 轻聊一句…") : t("Message \(name)", "给 \(name) 发消息"), text: $text, axis: .vertical)
                    .lineLimit(1 ... 6).padding(10)
                    .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 18))
                    .disabled(busy)
                Button { Task { await send() } } label: { Image(systemName: "arrow.up.circle.fill").font(.title) }
                    .disabled(busy || room == nil || !mailable || text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    .keyboardShortcut(.return, modifiers: .command)
                    .accessibilityLabel(t("Send", "发送"))
            }
            .animation(Motion.quick, value: light)
            .padding(.horizontal, 12).padding(.vertical, 8).background(.bar)
        }
        .animation(Motion.spring, value: failure)
        .navigationTitle(name)
        .navigationBarTitleDisplayMode(.inline)
        .task(id: "\(clientId):\(model.active)") {
            guard model.active else { return }
            await follow()
        }
        .confirmationDialog(
            t("Delete this message?", "删除这条消息？"),
            isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
            titleVisibility: .visible,
            presenting: deleting
        ) { m in
            Button(t("Delete", "删除"), role: .destructive) {
                if let room { Task { await remove(m, room) } }
            }
        } message: { _ in
            Text(t("It reached nobody, so nobody loses it: it goes from the conversation.", "它谁都没送到，删了不影响任何人，只是从对话里去掉。"))
        }
    }

    @ViewBuilder
    private func bubble(_ m: RoomMessage) -> some View {
        if m.mine {
            VStack(alignment: .trailing, spacing: 4) {
                HStack {
                    Spacer(minLength: 48)
                    let failed = reachedNobody(m)
                    Text(m.text ?? "").padding(.horizontal, 14).padding(.vertical, 10)
                        .background(failed ? Fluent.danger.opacity(0.12) : Fluent.accent, in: RoundedRectangle(cornerRadius: 18))
                        .overlay(RoundedRectangle(cornerRadius: 18).stroke(failed ? Fluent.danger : .clear))
                        .foregroundStyle(failed ? Color.primary : .white)
                }
                ForEach(Array((m.deliveries ?? []).enumerated()), id: \.offset) { _, d in
                    let w = deliveryWords(d, name: name)
                    Text(w.text).font(.caption2).foregroundStyle(w.bad ? Fluent.danger : .secondary)
                }
                HStack(spacing: 14) {
                    if resendable(m), let room {
                        Button(t("Send again", "重发")) { Task { await resend(m, room) } }
                            .font(.caption)
                            .disabled(busy)
                    }
                    if reachedNobody(m) {
                        Button(t("Delete message", "删除消息")) { deleting = m }
                            .font(.caption).foregroundStyle(Fluent.danger)
                            .disabled(busy)
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .trailing)
        } else {
            VStack(alignment: .leading, spacing: 4) {
                Text(m.fromName ?? name).font(.caption).foregroundStyle(.secondary)
                Text(markdown(m.text ?? "")).textSelection(.enabled)
            }
        }
    }

    private func follow() async {
        while !Task.isCancelled && model.active && room == nil {
            switch await model.openDirectRoom(clientId) {
            case let .success(r):
                room = r
                light = r.mode == "ROOM_MODE_LIGHT"
                failure = nil
            case let .failure(f):
                failure = f.text
                try? await Task.sleep(nanoseconds: 3_000_000_000)
            }
        }
        while !Task.isCancelled && model.active, let room {
            let v = mutVersion
            if let m = await model.roomMessages(room), mutVersion == v {
                messages = m
            }
            try? await Task.sleep(nanoseconds: 3_000_000_000)
        }
    }

    private func send() async {
        guard let room, !busy else { return }
        busy = true
        defer { busy = false }
        let body = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !body.isEmpty else { return }
        switch await model.post(room, text: body, light: light, idempotencyKey: sendKey.of(body)) {
        case let .success(m):
            mutVersion += 1
            end.resume()
            messages = messages.filter { $0.messageId != m.messageId } + [m]
            text = ""
            sendKey.taken()
            failure = nil
        case let .failure(f): failure = f.text
        }
    }

    /// Sent again in its place (工单 #233): the same message comes back, at the end.
    private func resend(_ m: RoomMessage, _ room: Room) async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        let key = resendKeys[m.messageId] ?? {
            let k = UUID().uuidString
            resendKeys[m.messageId] = k
            return k
        }()
        switch await model.post(room, text: m.text ?? "", light: m.lightChat ?? false, resendOf: m.messageId, idempotencyKey: key) {
        case let .success(again):
            resendKeys.removeValue(forKey: m.messageId)
            mutVersion += 1
            end.resume()
            messages = messages.filter { $0.messageId != again.messageId } + [again]
            failure = nil
        case let .failure(f): failure = f.text
        }
    }

    private func remove(_ m: RoomMessage, _ room: Room) async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        if let why = await model.deleteRoomMessage(room, m.messageId) {
            failure = why
        } else {
            mutVersion += 1
            messages.removeAll { $0.messageId == m.messageId }
            failure = nil
        }
        deleting = nil
    }
}
