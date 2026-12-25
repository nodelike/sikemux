import SwiftUI

/// The bottom of a chat: the composer with what waits on the person docked above it, and the recent prompts.
struct ChatBottom: View {
    let session: ChatSession
    let context: ChatBottomContext
    @ObservedObject private var focus: ComposerFocus

    init(session: ChatSession, context: ChatBottomContext) {
        self.session = session
        self.context = context
        focus = context.focus
    }

    var body: some View {
        let rows = session.rows
        Composer(
            session: session,
            core: context.core,
            provider: context.provider,
            running: rows.running && !session.stoppingTurn,
            steers: context.steers,
            placeholder: placeholder(rows),
            modeLocked: rows.running || !session.permissions.isEmpty || rows.head.connection != .ready
                || context.offline,
            watchOnly: context.watchOnly,
            offline: context.offline,
            hostName: context.hostName,
            onSent: context.onSent,
            strip: context.strip,
            onRecent: !context.watchOnly && RecentSheet.offered(rows) ? { focus.recent = true } : nil,
            focus: focus,
            place: context.place
        )
        .liftedSheet(shown: $focus.recent, scrolls: false) {
            RecentSheet(prompts: focus.recent ? RecentSheet.sent(rows.messages, queued: rows.queued.map(\.text)) : []) {
                text in
                session.setDraft(text)
                focus.recent = false
            }
        }
    }

    private func placeholder(_ rows: ChatRows) -> String {
        if context.offline {
            return Hub.shared.phoneOffline
                ? String(localized: "Phone offline — message sends when back online")
                : String(localized: "Host offline — message sends when back online")
        }
        if rows.running {
            return context.steers
                ? String(localized: "Send to steer this turn")
                : String(localized: "Send to queue behind the running turn")
        }
        if let to = to(rows) {
            return to.commands && !rows.commands.isEmpty
                ? String(localized: "\(to.words), / for commands, $ for skills") : to.words
        }
        return rows.commands.isEmpty
            ? String(localized: "Ask about this project")
            : String(localized: "Ask about this project, / for commands, $ for skills")
    }

    /// Who an idle chat's words go to, as the Mac says it: the chief in its own chat, a worker by name while the
    /// chief hears what it is told.
    private func to(_ rows: ChatRows) -> (words: String, commands: Bool)? {
        if rows.head.chief == true { return (CallWords.tellChief, true) }
        guard rows.head.chiefHears != nil,
            let name = Hub.shared.live(context.core).view?.chats.first(where: { $0.agentId == context.agentId })?.name
        else { return nil }
        return (CallWords.sendToTold(name), false)
    }
}

/// The files a sent message carried, as this phone picked them or as the host keeps them.
struct SentAttachments: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var transcript
    let paths: [String]

    var body: some View {
        let sent =
            transcript.core.flatMap { core in
                transcript.agentId.map { ChatSession.of(core: core, agentId: $0).sentFiles }
            } ?? [:]
        FlowRight(spacing: 6) {
            ForEach(paths, id: \.self) { path in
                let picked = sent[path]
                let name = picked?.name ?? (path as NSString).lastPathComponent
                if picked.map({ $0.kind == .image }) ?? (HostFiles.imagePath(path) != nil) {
                    SentImage(path: path, picked: picked, name: name)
                } else {
                    FileChip(name: name, size: picked?.size)
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel(String(localized: "File \(name)"))
                }
            }
        }
        .containerRelativeFrame(.horizontal, alignment: .trailing) { width, _ in width * 0.84 }
        .padding(.bottom, 6)
    }
}

/// A picture a message carried: a thumbnail once it is on this phone, and the picture over the whole screen on a tap.
private struct SentImage: View {
    @Environment(\.palette) private var palette
    @Environment(TranscriptContext.self) private var transcript
    let path: String
    let picked: Attachment?
    let name: String
    @State private var image: UIImage?

    var body: some View {
        Button {
            if let image { transcript.picture = ShownPicture(image: image, name: name) }
        } label: {
            if let image {
                Image(uiImage: image)
                    .resizable()
                    .scaledToFill()
                    .frame(width: 132, height: 99)
                    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(
                            palette.border, lineWidth: 1))
            } else {
                FileChip(name: name, size: picked?.size, image: true)
            }
        }
        .buttonStyle(PressFade())
        .accessibilityLabel(String(localized: "\(name), open"))
        .task(id: path) {
            let local = picked.flatMap { $0.onHostOnly ? nil : $0.uri }
            var url = local
            if url == nil, let core = transcript.core { url = await HostFiles.shared.read(core: core, path: path) }
            guard let url else { return }
            image = await Task.detached { UIImage(contentsOfFile: url.path) }.value
        }
    }
}
