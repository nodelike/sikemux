import SwiftUI

private let artifactUriPrefix = "sikemux://artifact/"
private let callUriPrefix = "sikemux://call/"
private let callTitleLimit = 240

private struct ArtifactReplyTarget {
    let agentId: String
    let name: String
    let linkedCall: PersonCall?

    var handle: String {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.hasPrefix("@") ? String(trimmed.dropFirst()) : trimmed
    }

    var hint: String {
        if linkedCall != nil {
            return handle.isEmpty
                ? String(localized: "Message about this ask")
                : String(localized: "Message @\(handle) about this ask")
        }
        return handle.isEmpty
            ? String(localized: "Message about this artifact")
            : String(localized: "Message @\(handle) about this artifact")
    }
}

private struct ArtifactSentBanner: Equatable {
    let agentId: String
    let label: String
}

struct ArtifactComposerBar: View {
    @Environment(\.palette) private var palette
    let core: String
    let id: String
    let title: String
    let item: ArtifactItem?
    let desk: String?

    @State private var draft = ComposerDraft.ephemeral()
    @StateObject private var focus = ComposerFocus()
    @State private var sending = false
    @State private var problemText: String?
    @State private var problemEdit = -1
    @State private var sentBanner: ArtifactSentBanner?
    @State private var bannerTask: Task<Void, Never>?

    private var live: HostLive { Hub.shared.live(core) }
    private var watchOnly: Bool { Hub.shared.device(core)?.access == .watch }
    private var activeProblem: String? { draft.editCount == problemEdit ? problemText : nil }

    private var target: ArtifactReplyTarget? {
        guard !watchOnly else { return nil }
        return Self.resolveTarget(
            view: live.view,
            isOpen: live.isOpen,
            id: id,
            desk: desk,
            item: item
        )
    }

    var body: some View {
        if let target {
            let isOpen = live.isOpen
            let canSend =
                isOpen
                && (!draft.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !draft.attachments.isEmpty)
            VStack(alignment: .leading, spacing: 0) {
                Hairline(color: palette.border)
                if let linked = target.linkedCall, !linked.options.isEmpty {
                    quickPickBar(linked)
                }
                if let banner = sentBanner {
                    sentPill(banner)
                        .transition(.opacity.combined(with: .move(edge: .bottom)))
                }
                DraftReplyComposer(
                    draft: draft,
                    focus: focus,
                    hint: target.hint,
                    canSend: canSend,
                    onSend: { send(to: target) },
                    onProblem: { recordProblem($0) },
                    problem: activeProblem ?? (isOpen ? nil : CallWords.notConnected),
                    busy: sending,
                    enabled: isOpen,
                    floating: false,
                    core: core,
                    topStrip: {
                        artifactContextChip(hasLinkedCall: target.linkedCall != nil)
                    }
                )
            }
            .background(palette.ground)
            .animation(.easeOut(duration: 0.16), value: sentBanner)
            .onChange(of: id) { _, _ in
                draft.clear()
                focus.clear()
                problemText = nil
                sentBanner = nil
            }
        }
    }

    private func artifactContextChip(hasLinkedCall: Bool) -> some View {
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        return HStack {
            Text(hasLinkedCall ? "On this artifact, ask stays open" : "On this artifact")
                .font(Theme.ui(11.5, .medium))
                .foregroundStyle(palette.secondary)
                .padding(.horizontal, 8)
                .padding(.vertical, 3)
                .background(shape.fill(palette.raised))
                .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
            Spacer(minLength: 4)
        }
        .padding(.horizontal, 4)
        .padding(.bottom, 4)
    }

    private func quickPickBar(_ call: PersonCall) -> some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                Text("Pick:").font(Theme.meta).foregroundStyle(palette.tertiary)
                ForEach(call.options, id: \.id) { option in
                    let isPick = option.id == call.pick
                    let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
                    Button {
                        Haptics.select()
                        StoryDeckSession.shared.selectFromArtifact(core: core, callId: call.id, optionId: option.id)
                        Router.shared.back()
                    } label: {
                        Text(StoryDeckRules.shortLabel(option))
                            .font(Theme.ui(12.5, .medium))
                            .foregroundStyle(isPick ? palette.accent : palette.ink)
                            .lineLimit(1)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 5)
                            .background(shape.fill(isPick ? palette.accentSoft : palette.raised))
                            .overlay(shape.strokeBorder(isPick ? palette.accent : palette.border, lineWidth: 1))
                    }
                    .buttonStyle(PressFade())
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 7)
        }
    }

    private func recordProblem(_ message: String) {
        problemText = message
        problemEdit = draft.editCount
    }

    private func sentPill(_ banner: ArtifactSentBanner) -> some View {
        let shape = RoundedRectangle(cornerRadius: 10, style: .continuous)
        return Button {
            Haptics.tap()
            sentBanner = nil
            Router.shared.push(.chat(core: core, agent: banner.agentId))
        } label: {
            HStack(spacing: 8) {
                IconView(icon: Icons.check, size: 14)
                    .foregroundStyle(palette.live)
                Text(banner.label)
                    .font(Theme.ui(13, .medium))
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                Spacer(minLength: 8)
                Text(CallWords.openChat)
                    .font(Theme.ui(12.5, .medium))
                    .foregroundStyle(palette.accent)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 7)
            .background(shape.fill(palette.raised))
            .overlay(shape.strokeBorder(palette.border, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(PressFade())
        .padding(.horizontal, 10)
        .padding(.top, 8)
    }

    private func send(to target: ArtifactReplyTarget) {
        let heldText = draft.text
        let trimmed = heldText.trimmingCharacters(in: .whitespacesAndNewlines)
        let heldTokens = draft.tokens
        let heldAttachments = draft.attachments
        guard !sending, !trimmed.isEmpty || !heldAttachments.isEmpty else { return }
        guard let connection = live.connection else {
            recordProblem(CallWords.notConnected)
            Haptics.failure()
            return
        }
        sending = true
        problemText = nil
        draft.clear()
        focus.clear()
        Haptics.tap()
        Keyboard.dismiss()

        let currentId = id
        let currentTitle = title
        Task {
            let uploaded = await Uploads.send(
                to: connection,
                agentId: target.agentId,
                attachments: heldAttachments,
                onUpdate: { _ in }
            )
            guard let paths = uploaded.paths else {
                if draft.text.isEmpty && draft.attachments.isEmpty {
                    draft.restore(text: heldText, tokens: heldTokens, attachments: uploaded.updated)
                }
                if let failure = uploaded.problem { recordProblem(failure) }
                sending = false
                Haptics.failure()
                return
            }
            do {
                let contexts = Self.buildContexts(id: currentId, title: currentTitle, linkedCall: target.linkedCall)
                _ = try await connection.call(
                    PhoneCall.PromptChat.self,
                    PromptChatParams(
                        agentId: target.agentId,
                        text: trimmed,
                        paths: paths.isEmpty ? nil : paths,
                        context: contexts
                    )
                )
                sending = false
                Haptics.success()
                let label =
                    target.handle.isEmpty
                    ? String(localized: "Sent")
                    : String(localized: "Sent to @\(target.handle)")
                showSentBanner(ArtifactSentBanner(agentId: target.agentId, label: label))
            } catch {
                if draft.text.isEmpty && draft.attachments.isEmpty {
                    draft.restore(text: heldText, tokens: heldTokens, attachments: uploaded.updated)
                }
                recordProblem(problem(error))
                sending = false
                Haptics.failure()
            }
        }
    }

    private func showSentBanner(_ banner: ArtifactSentBanner) {
        bannerTask?.cancel()
        sentBanner = banner
        bannerTask = Task {
            try? await Task.sleep(for: .milliseconds(3200))
            if !Task.isCancelled { sentBanner = nil }
        }
    }

    private static func resolveTarget(
        view: DeviceView?,
        isOpen: Bool,
        id: String,
        desk: String?,
        item: ArtifactItem?
    ) -> ArtifactReplyTarget? {
        if let linked = (view?.calls ?? []).first(where: { call in
            call.state == .open && call.kind != .look && CallWords.pages(call).contains { $0.id == id }
        }) {
            return ArtifactReplyTarget(agentId: linked.asker.agentId, name: linked.asker.name, linkedCall: linked)
        }
        let candidateDesk = desk?.trimmingCharacters(in: .whitespacesAndNewlines)
        let candidateItem = item?.agentId?.trimmingCharacters(in: .whitespacesAndNewlines)
        let ownerId =
            (candidateDesk?.isEmpty == false ? candidateDesk : nil)
            ?? (candidateItem?.isEmpty == false ? candidateItem : nil)
        guard let ownerId else { return nil }
        let openChat = (view?.chats ?? []).first { $0.agentId == ownerId }
        if isOpen && view != nil && openChat == nil { return nil }
        let chatName = openChat?.name?.trimmingCharacters(in: .whitespacesAndNewlines)
        let name = (chatName?.isEmpty == false ? chatName : nil) ?? item?.agent ?? ""
        return ArtifactReplyTarget(agentId: ownerId, name: name, linkedCall: nil)
    }

    private static func buildContexts(id: String, title: String, linkedCall: PersonCall?) -> [ChatContext] {
        var contexts = [
            ChatContext(
                uri: "\(artifactUriPrefix)\(id)",
                title: title,
                text: "Written over the artifact \"\(title)\" (page id \(id))."
            )
        ]
        if let linkedCall {
            contexts.append(callContext(linkedCall))
        }
        return contexts
    }

    private static func callContext(_ call: PersonCall) -> ChatContext {
        let raw = CallWords.title(call)
            .replacingOccurrences(of: "\r", with: " ")
            .replacingOccurrences(of: "\n", with: " ")
            .trimmingCharacters(in: .whitespacesAndNewlines)
        let about = raw.isEmpty ? "Call" : raw
        let title: String
        if about.count > callTitleLimit {
            let prefix = about.prefix(callTitleLimit)
            let trimmed = String(prefix).replacingOccurrences(of: "\\s+$", with: "", options: .regularExpression)
            title = "\(trimmed)…"
        } else {
            title = about
        }
        let text = "\(title)\nOn your call \(call.id) \"\(title)\", which stays open."
            .replacingOccurrences(of: "</context", with: "&lt;/context")
        return ChatContext(uri: "\(callUriPrefix)\(call.id)", title: title, text: text)
    }
}
