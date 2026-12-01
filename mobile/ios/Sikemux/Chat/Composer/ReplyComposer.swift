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

struct ReplyComposer: View {
    @Environment(\.palette) private var palette
    @Binding var text: String
    let hint: String
    let canSend: Bool
    let onSend: () -> Void
    var attachments: [Attachment] = []
    var onAttach: ([Attachment]) -> Void = { _ in }
    var onRemoveAttachment: (String) -> Void = { _ in }
    var onProblem: (String) -> Void = { _ in }
    var problem: String?
    var secret = false
    var secretFooter: String?
    var busy = false
    var enabled = true
    var allowSendTapWhenDim = false

    @State private var focused = false
    @State private var attaching = false

    private var room: Int { max(0, WireLimits.maxAttachments - attachments.count) }
    private var canAdd: Bool { enabled && !busy && !secret && room > 0 }
    private var sendClickable: Bool { enabled && !busy && (canSend || allowSendTapWhenDim) }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
        VStack(alignment: .leading, spacing: 6) {
            if let problem, !problem.isEmpty {
                Text(problem)
                    .font(Theme.ui(12.5))
                    .foregroundStyle(palette.danger)
                    .padding(.horizontal, 14)
            }
            VStack(alignment: .leading, spacing: 4) {
                if !secret, !attachments.isEmpty {
                    ComposerAttachments(
                        attachments: attachments,
                        onRemove: onRemoveAttachment,
                        onRetry: { if sendClickable { onSend() } },
                        lead: { EmptyView() }
                    )
                }
                HStack(alignment: .bottom, spacing: 4) {
                    if !secret {
                        Button {
                            Haptics.select()
                            attaching = true
                        } label: {
                            IconView(icon: Icons.plus, size: 17)
                                .foregroundStyle(palette.inkDim)
                                .frame(width: 32, height: 34)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(PressFade())
                        .disabled(!canAdd)
                        .opacity(canAdd ? 1 : 0.4)
                        .padding(.bottom, 2)
                        .accessibilityLabel(String(localized: "Add photos or files"))
                    }
                    field
                    Button(action: onSend) {
                        SendCircle(busy: busy, dim: !enabled || (!canSend && !busy))
                    }
                    .buttonStyle(PressFade())
                    .disabled(!sendClickable)
                    .padding(.bottom, 2)
                    .accessibilityLabel(String(localized: "Send"))
                }
                if secret, let secretFooter, !secretFooter.isEmpty {
                    Text(secretFooter)
                        .font(Theme.ui(12.5))
                        .foregroundStyle(palette.inkDim)
                        .padding(.horizontal, 8)
                        .padding(.bottom, 4)
                }
            }
            .padding(8)
            .background(shape.fill(palette.composer))
            .overlay(shape.strokeBorder(focused ? palette.borderSelected : palette.border, lineWidth: 1))
            .padding(.horizontal, 10)
            .padding(.bottom, 6)
            .disabled(!enabled)
        }
        .padding(.top, 8)
        .attachSheet(
            shown: $attaching,
            room: room,
            onAttach: { picked in
                let (fits, notice) = Uploads.fitting(held: attachments.count, picked)
                if !fits.isEmpty { onAttach(fits) }
                if let notice { onProblem(notice) }
            },
            onProblem: onProblem
        )
    }

    @ViewBuilder
    private var field: some View {
        if secret {
            SecretField(
                text: $text, focused: $focused, accent: UIColor(palette.accent), dark: !palette.isLight,
                onSubmit: { if sendClickable { onSend() } }
            )
            .font(Theme.ui(14.5))
            .frame(minHeight: ComposerInput.minHeight)
            .padding(.horizontal, 8)
            .overlay(alignment: .leading) {
                if text.isEmpty {
                    Text(hint)
                        .font(Theme.ui(14.5))
                        .foregroundStyle(palette.inkFaint)
                        .padding(.horizontal, 8)
                        .allowsHitTesting(false)
                }
            }
        } else {
            ComposerInput(text: $text, placeholder: hint, onFocus: { focused = $0 })
        }
    }
}
