import SikemuxCore
import SwiftUI
import UIKit

extension Uploads {
    @MainActor
    static func send(
        to connection: ConnectionProtocol,
        agentId: String,
        attachments: [Attachment],
        onUpdate: ([Attachment]) -> Void
    ) async -> (paths: [String]?, updated: [Attachment], problem: String?) {
        guard !attachments.isEmpty else { return ([], [], nil) }
        var current = attachments
        let (sent, failure) = await Uploads.each(
            current,
            put: { file in
                let bytes = try await Task.detached { try Data(contentsOf: file.uri) }.value
                return try await connection.attachFile(
                    agentId: agentId, name: file.name, mime: file.mime, bytes: bytes)
            },
            mark: { id, change in
                if let at = current.firstIndex(where: { $0.id == id }) {
                    change(&current[at])
                    onUpdate(current)
                }
            })
        if let sent {
            return (Uploads.paths(sent), sent, nil)
        }
        return (nil, current, failure ?? String(localized: "Could not send every file to the host"))
    }
}

struct ComposerCard<Content: View>: View {
    @Environment(\.palette) private var palette
    let focused: Bool
    var borderColor: Color? = nil
    @ViewBuilder let content: Content

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 10, style: .continuous)
        let edge = borderColor ?? (focused ? palette.borderSelected : palette.border)
        VStack(spacing: 0) { content }
            .padding(8)
            .background(shape.fill(palette.composer))
            .overlay(shape.strokeBorder(edge, lineWidth: 1))
    }
}

/// The composer that answers something from its own page, such as an ask or an artifact.
struct DraftReplyComposer: View {
    @Environment(\.palette) private var palette
    let draft: ComposerDraft
    let focus: ComposerFocus
    let target: DictationTarget
    let hint: String
    let canSend: Bool
    let onSend: () -> Void
    let onProblem: (String) -> Void
    var problem: String?
    var busy = false
    var enabled = true
    var allowSendTapWhenDim = false
    /// Whether the person is writing here: the keyboard is on it, or it already holds something.
    var onEngagedChange: (Bool) -> Void = { _ in }
    var topStrip: AnyView?
    /// Answers an ask: while written in, `Ask in chat` and `Answer` take the send button's place.
    var askInChat: AskInChat?

    @State private var focused = false
    @State private var attaching = false

    private var room: Int { max(0, WireLimits.maxAttachments - draft.attachments.count) }
    private var editable: Bool { enabled && !busy }
    private var canAdd: Bool { editable && room > 0 }
    private var sendClickable: Bool { editable && (canSend || allowSendTapWhenDim) }
    private var hasContent: Bool { !draft.text.isEmpty || !draft.attachments.isEmpty || !draft.chips.isEmpty }
    private var engaged: Bool { focused || hasContent }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let problem, !problem.isEmpty {
                Text(problem)
                    .font(Theme.ui(12.5))
                    .foregroundStyle(palette.danger)
                    .padding(.horizontal, 4)
            }
            ComposerBox(
                draft: draft, focus: focus, target: target, placeholder: hint, onSend: sendIfReady,
                onAdd: { attaching = true }, editable: editable, canAdd: canAdd, onFocus: { focused = $0 },
                topStrip: topStrip
            ) {
                EmptyView()
            } primary: {
                if let askInChat {
                    if engaged {
                        AnswerButtons(
                            ask: askInChat, dim: !enabled || (!canSend && !busy), enabled: sendClickable,
                            onAnswer: onSend)
                    }
                } else {
                    SendButton(
                        label: String(localized: "Send"), busy: busy, dim: !enabled || (!canSend && !busy),
                        enabled: sendClickable, action: onSend)
                }
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.horizontal, 10)
        .padding(.top, 8)
        .padding(.bottom, 6)
        .onChange(of: engaged, initial: true) { _, now in onEngagedChange(now) }
        .attachSheet(
            shown: $attaching,
            room: room,
            onAttach: { picked in
                if let notice = draft.attach(picked, at: focus.caret) { onProblem(notice) }
            },
            onProblem: onProblem
        )
    }

    /// Words spoken and sent at once may leave the draft as empty as it was. `onSend` checks what it holds.
    private func sendIfReady() {
        if editable { onSend() }
    }
}

/// What `Ask in chat` does on an ask's composer, and whether there is anything to ask with.
struct AskInChat {
    let enabled: Bool
    let action: () -> Void
}

/// `Ask in chat`, which leaves the ask open, then the filled `Answer`, which settles it.
private struct AnswerButtons: View {
    @Environment(\.palette) private var palette
    let ask: AskInChat
    let dim: Bool
    let enabled: Bool
    let onAnswer: () -> Void

    var body: some View {
        // Each button is 32pt tall to look at and 44pt tall to touch, with the gap between them shared out.
        HStack(spacing: 0) {
            Button(action: ask.action) {
                Text("Ask in chat")
                    .font(Theme.ui(13.5, .medium))
                    .foregroundStyle(palette.secondary)
                    .padding(.horizontal, 12)
                    .frame(height: 32)
                    .overlay(Capsule().strokeBorder(palette.borderStrong, lineWidth: 1))
                    .padding(.vertical, 6)
                    .padding(.horizontal, 3)
                    .contentShape(Rectangle())
            }
            .buttonStyle(PressFade())
            .disabled(!ask.enabled)
            .opacity(ask.enabled ? 1 : 0.38)
            Button(action: onAnswer) {
                HStack(spacing: 5) {
                    Text("Answer")
                    IconView(icon: Icons.arrowUp, size: 14)
                }
                .font(Theme.ui(13.5, .semibold))
                .foregroundStyle(palette.ground)
                .padding(.leading, 13)
                .padding(.trailing, 11)
                .frame(height: 32)
                .background(Capsule().fill(palette.ink))
                .padding(.vertical, 6)
                .padding(.horizontal, 3)
                .contentShape(Rectangle())
            }
            .buttonStyle(PressFade())
            .disabled(!enabled)
            .opacity(dim ? 0.38 : 1)
        }
        .padding(.vertical, -6)
        .padding(.horizontal, -3)
        .padding(.leading, 2)
    }
}
