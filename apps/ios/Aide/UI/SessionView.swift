import SwiftUI

/// A session's page (as the Android session page, basic view): its conversation as it goes, the question waiting for
/// the owner, and the box to write the next message in; Stop while it works.
struct SessionView: View {
    @EnvironmentObject var model: AppModel
    let sessionId: String
    @State private var timeline = Timeline()
    @State private var end = FollowEnd()
    @State private var text = ""
    @State private var sendKey = SendKey()
    @State private var sending = false
    @State private var failure: String?

    private var session: Session? { model.world.sessions[sessionId] }
    private var archived: Bool { session?.state == SessionStatus.archived }
    private var canSend: Bool {
        guard !archived else { return false }
        let by = session?.createdBy ?? ""
        return by.isEmpty || by == "owner"
    }

    var body: some View {
        VStack(spacing: 0) {
            ConversationScroll(end: end, rows: timeline.items) {
                ForEach(timeline.items) { item in row(item).id(item.id) }
                if let q = timeline.question, let qid = q.questionId {
                    QuestionCard(question: q) { answers, decline in
                        failure = await model.answer(sessionId, qid, answers, decline: decline)
                    }
                    .id(qid)
                    .transition(.rise)
                }
            }
            .animation(Motion.spring, value: timeline.question?.questionId)
            if let failure {
                Label(failure, systemImage: "exclamationmark.circle").font(.footnote).foregroundStyle(Fluent.danger)
                    .padding(.horizontal, 16).padding(.top, 6)
                    .transition(.rise)
            }
            if canSend {
                composer
            } else {
                Text(archived ? t("This conversation is archived (read-only).", "这条对话已归档（只读）。")
                              : t("Started by another agent (read-only).", "由其他 agent 发起（只读）。"))
                    .font(.footnote).foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 16).padding(.vertical, 10)
                    .background(.bar)
            }
        }
        .animation(Motion.spring, value: failure)
        .animation(Motion.spring, value: canSend)
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
        .onChange(of: session?.progress?.pendingQuestion) { q in
            timeline.syncPending(q, snapshotSeq: session?.progress?.lastSeqNumber)
        }
        .onChange(of: session?.state) { st in
            if st == SessionStatus.crashed || st == SessionStatus.idle || st == SessionStatus.archived {
                timeline.syncPending(session?.progress?.pendingQuestion, snapshotSeq: session?.progress?.lastSeqNumber)
            }
        }
        .task(id: "\(sessionId):\(model.active)") {
            guard model.active else { return }
            timeline.syncPending(session?.progress?.pendingQuestion, snapshotSeq: session?.progress?.lastSeqNumber)
            await follow()
        }
    }

    private var title: String {
        let s = (session?.title ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        return s.isEmpty ? t("Untitled", "未命名") : s
    }

    private var working: Bool { session.map(World.atWork) ?? false }

    @ViewBuilder
    private func row(_ item: Timeline.Item) -> some View {
        switch item {
        case let .mine(_, text):
            HStack {
                Spacer(minLength: 48)
                Text(text).padding(.horizontal, 14).padding(.vertical, 10)
                    .background(Fluent.accent, in: RoundedRectangle(cornerRadius: 18)).foregroundStyle(.white)
            }
        case let .agent(_, text, writing):
            VStack(alignment: .leading, spacing: 4) {
                Text(markdown(text)).textSelection(.enabled)
                if writing { ProgressView().scaleEffect(0.7) }
            }
        case let .tool(_, title, result, failed):
            VStack(alignment: .leading, spacing: 2) {
                Label(title, systemImage: failed ? "xmark.circle" : "wrench.and.screwdriver").font(.footnote).lineLimit(2)
                    .foregroundStyle(failed ? Fluent.danger : .secondary)
                if !result.isEmpty { Text(result).font(.caption).foregroundStyle(.secondary).lineLimit(2) }
            }
            .padding(10).frame(maxWidth: .infinity, alignment: .leading)
            .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
        case let .note(_, text, bad):
            Label(text, systemImage: bad ? "exclamationmark.triangle" : "bubble.left").font(.footnote)
                .foregroundStyle(bad ? Fluent.danger : .secondary)
        }
    }

    private var composer: some View {
        HStack(alignment: .bottom, spacing: 8) {
            TextField(t("Message", "发消息"), text: $text, axis: .vertical)
                .lineLimit(1 ... 6).padding(10)
                .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 18))
                .disabled(sending)
            if working && text.isEmpty {
                Button {
                    Task { failure = await model.interrupt(sessionId) }
                } label: { Image(systemName: "stop.circle.fill").font(.title) }
                    .keyboardShortcut(".", modifiers: .command)
                    .accessibilityLabel(t("Stop", "打断"))
                    .transition(.scale.combined(with: .opacity))
            } else {
                Button {
                    let body = text.trimmingCharacters(in: .whitespacesAndNewlines)
                    guard !body.isEmpty && !sending else { return }
                    Task {
                        sending = true
                        end.resume()
                        failure = await model.send(sessionId, body, id: sendKey.of(body))
                        if failure == nil { text = ""; sendKey.taken() }
                        sending = false
                    }
                } label: { Image(systemName: "arrow.up.circle.fill").font(.title) }
                    .disabled(sending || text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    .keyboardShortcut(.return, modifiers: .command)
                    .accessibilityLabel(t("Send", "发送"))
                    .transition(.scale.combined(with: .opacity))
            }
        }
        .animation(Motion.spring, value: working && text.isEmpty)
        .padding(.horizontal, 12).padding(.vertical, 8)
        .background(.bar)
    }

    /// Follows the session's events while the page is open and app is active, from where it was.
    private func follow() async {
        var seenTask: Task<Void, Never>? = Task { await model.markSeen(sessionId) }
        defer { seenTask?.cancel() }
        var seenSeq = max(timeline.lastSeq, session?.progress?.lastSeqNumber ?? 0)
        while !Task.isCancelled && model.active {
            guard let stream = model.events(sessionId, after: timeline.lastSeq) else { return }
            do {
                for try await e in stream {
                    let prev = timeline.lastSeq
                    timeline.add(e)
                    failure = nil
                    if timeline.lastSeq > prev,
                       timeline.lastSeq > seenSeq,
                       (e.turnCompleted != nil || e.agentMessage != nil || e.questionAsked != nil) {
                        seenSeq = timeline.lastSeq
                        seenTask?.cancel()
                        seenTask = Task {
                            try? await Task.sleep(nanoseconds: 250_000_000)
                            if !Task.isCancelled { await model.markSeen(sessionId) }
                        }
                    }
                }
                if archived { return }
            } catch let e as ApiError {
                failure = humanError(e)
                if e.code == "not_found" || e.code == "permission_denied" { return }
            } catch {
                NSLog("aide: events: \(error)")
            }
            try? await Task.sleep(nanoseconds: 2_000_000_000)
        }
    }
}

/// Markdown as SwiftUI reads it (inline: emphasis, code, links), the text as it is where it does not parse.
func markdown(_ s: String) -> AttributedString {
    (try? AttributedString(markdown: s, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(s)
}

/// The question an agent asked the owner (as the Android question card): each item's options (one or several), an
/// answer of their own where allowed, a secret one hidden; answered, or declined.
struct QuestionCard: View {
    let question: FullQuestion
    let submit: ([Answer], Bool) async -> Void
    @State private var picked: [String: Set<String>] = [:]
    @State private var own: [String: String] = [:]
    @State private var busy = false

    private var items: [QuestionItem] { question.items ?? [] }

    private var ready: Bool {
        items.allSatisfy { i in (i.optional ?? false) || !(picked[i.id] ?? []).isEmpty || !(own[i.id] ?? "").trimmingCharacters(in: .whitespaces).isEmpty }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Label(t("Waiting for your answer", "在等你回答"), systemImage: "questionmark.bubble").font(.footnote.weight(.semibold)).foregroundStyle(Fluent.warning)
            ForEach(items) { item in
                VStack(alignment: .leading, spacing: 6) {
                    if let h = item.header, !h.isEmpty { Text(h).font(.caption).foregroundStyle(.secondary) }
                    Text(markdown(item.text ?? "")).font(.body)
                    ForEach(Array((item.options ?? []).enumerated()), id: \.offset) { _, o in
                        let label = o.label ?? ""
                        let on = picked[item.id]?.contains(label) ?? false
                        Button {
                            var set = (item.multiSelect ?? false) ? (picked[item.id] ?? []) : []
                            if on { set.remove(label) } else { set.insert(label) }
                            picked[item.id] = set
                        } label: {
                            HStack(alignment: .top) {
                                Image(systemName: on ? "checkmark.circle.fill" : "circle")
                                VStack(alignment: .leading) {
                                    Text(label)
                                    if let d = o.description, !d.isEmpty { Text(d).font(.caption).foregroundStyle(.secondary) }
                                }
                            }
                        }
                        .buttonStyle(.plain)
                    }
                    if (item.allowOther ?? false) || (item.options ?? []).isEmpty {
                        let binding = Binding(get: { own[item.id] ?? "" }, set: { own[item.id] = $0 })
                        if item.secret ?? false {
                            SecureField(t("Your answer", "你的回答"), text: binding).textFieldStyle(.roundedBorder)
                        } else {
                            TextField(t("Your answer", "你的回答"), text: binding).textFieldStyle(.roundedBorder)
                        }
                    }
                }
            }
            HStack {
                Button(t("Decline", "不回答")) { go(decline: true) }.disabled(busy)
                Spacer()
                Button(t("Answer", "回答")) { go(decline: false) }.buttonStyle(.borderedProminent).disabled(busy || !ready)
            }
        }
        .animation(Motion.quick, value: picked)
        .padding(14)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 14))
    }

    private func go(decline: Bool) {
        let answers = items.map { Answer(itemId: $0.id, selected: Array(picked[$0.id] ?? []), text: own[$0.id] ?? "") }
        Task {
            busy = true
            await submit(decline ? [] : answers, decline)
            busy = false
        }
    }
}
