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
    var floating = false
    var borderColor: Color? = nil
    @ViewBuilder let content: Content

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: floating ? Radius.card : 10, style: .continuous)
        let edge =
            borderColor ?? (focused ? palette.borderSelected : (floating ? palette.borderStrong : palette.border))
        VStack(spacing: 0) { content }
            .padding(8)
            .background(shape.fill(palette.composer))
            .overlay(shape.strokeBorder(edge, lineWidth: 1))
            .shadow(
                color: floating ? Color.black.opacity(palette.isLight ? 0.16 : 0.48) : .clear,
                radius: floating ? 18 : 0,
                y: floating ? 8 : 0
            )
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
    var floating = false

    @State private var focused = false
    @State private var attaching = false

    private var room: Int { max(0, WireLimits.maxAttachments - attachments.count) }
    private var canAdd: Bool { enabled && !busy && !secret && room > 0 }
    private var sendClickable: Bool { enabled && !busy && (canSend || allowSendTapWhenDim) }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let problem, !problem.isEmpty {
                problemNotice(problem)
            }
            ComposerCard(focused: focused, floating: floating) {
                if !secret, !attachments.isEmpty {
                    ComposerAttachments(
                        attachments: attachments,
                        onRemove: onRemoveAttachment,
                        onRetry: { if sendClickable { onSend() } },
                        lead: { EmptyView() }
                    )
                }
                field
                actionBar
            }
            .disabled(!enabled)
        }
        .padding(.horizontal, floating ? 12 : 10)
        .padding(.top, floating ? 0 : 8)
        .padding(.bottom, floating ? 8 : 6)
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
    private func problemNotice(_ message: String) -> some View {
        if floating {
            let shape = RoundedRectangle(cornerRadius: 10, style: .continuous)
            Text(message)
                .font(Theme.ui(12.5))
                .foregroundStyle(palette.danger)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 12)
                .padding(.vertical, 7)
                .background(shape.fill(palette.overlay))
                .overlay(shape.strokeBorder(palette.danger.opacity(0.5), lineWidth: 1))
                .shadow(color: Color.black.opacity(palette.isLight ? 0.14 : 0.42), radius: 12, y: 4)
        } else {
            Text(message)
                .font(Theme.ui(12.5))
                .foregroundStyle(palette.danger)
                .padding(.horizontal, 4)
        }
    }

    private var actionBar: some View {
        HStack(spacing: 4) {
            if !secret {
                Button {
                    Haptics.select()
                    attaching = true
                } label: {
                    IconView(icon: Icons.plus, size: 17)
                        .foregroundStyle(palette.inkDim)
                        .frame(width: 32, height: 34)
                        .contentShape(Circle())
                }
                .buttonStyle(ActiveFill(radius: 17))
                .disabled(!canAdd)
                .opacity(canAdd ? 1 : 0.4)
                .accessibilityLabel(String(localized: "Add photos or files"))
                .fixedSize()
            }
            if secret, let secretFooter, !secretFooter.isEmpty {
                Text(secretFooter)
                    .font(Theme.ui(12.5))
                    .foregroundStyle(palette.inkDim)
                    .lineLimit(1)
                    .padding(.leading, 8)
            }
            Spacer(minLength: 4)
            Button(action: onSend) {
                SendCircle(busy: busy, dim: !enabled || (!canSend && !busy))
            }
            .buttonStyle(PressFade())
            .disabled(!sendClickable)
            .accessibilityLabel(String(localized: "Send"))
            .fixedSize()
        }
        .padding(.top, 4)
    }

    @ViewBuilder
    private var field: some View {
        if secret {
            SecretField(
                text: $text, focused: $focused, accent: UIColor(palette.accent), dark: !palette.isLight,
                onSubmit: { if sendClickable { onSend() } }
            )
            .font(Theme.ui(14.5))
            .frame(minHeight: ComposerInput.minHeight + 4)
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
            ComposerInput(text: $text, placeholder: hint, editable: enabled && !busy, onFocus: { focused = $0 })
                .padding(.vertical, 2)
        }
    }
}

struct DraftReplyComposer: View {
    @Environment(\.palette) private var palette
    let draft: ComposerDraft
    @ObservedObject var focus: ComposerFocus
    let hint: String
    let canSend: Bool
    let onSend: () -> Void
    var onProblem: (String) -> Void = { _ in }
    var problem: String?
    var busy = false
    var enabled = true
    var allowSendTapWhenDim = false
    var floating = false
    var core: String?
    var footerNote: String?
    var compactWhenIdle = false
    var compactChip: AnyView? = nil
    var onExpandedChange: (Bool) -> Void = { _ in }
    var topStrip: AnyView? = nil

    init(
        draft: ComposerDraft,
        focus: ComposerFocus,
        hint: String,
        canSend: Bool,
        onSend: @escaping () -> Void,
        onProblem: @escaping (String) -> Void = { _ in },
        problem: String? = nil,
        busy: Bool = false,
        enabled: Bool = true,
        allowSendTapWhenDim: Bool = false,
        floating: Bool = false,
        core: String? = nil,
        footerNote: String? = nil,
        compactWhenIdle: Bool = false,
        onExpandedChange: @escaping (Bool) -> Void = { _ in }
    ) {
        self.draft = draft
        self.focus = focus
        self.hint = hint
        self.canSend = canSend
        self.onSend = onSend
        self.onProblem = onProblem
        self.problem = problem
        self.busy = busy
        self.enabled = enabled
        self.allowSendTapWhenDim = allowSendTapWhenDim
        self.floating = floating
        self.core = core
        self.footerNote = footerNote
        self.compactWhenIdle = compactWhenIdle
        self.compactChip = nil
        self.onExpandedChange = onExpandedChange
        self.topStrip = nil
    }

    init<TopStrip: View>(
        draft: ComposerDraft,
        focus: ComposerFocus,
        hint: String,
        canSend: Bool,
        onSend: @escaping () -> Void,
        onProblem: @escaping (String) -> Void = { _ in },
        problem: String? = nil,
        busy: Bool = false,
        enabled: Bool = true,
        allowSendTapWhenDim: Bool = false,
        floating: Bool = false,
        core: String? = nil,
        footerNote: String? = nil,
        compactWhenIdle: Bool = false,
        compactChip: AnyView? = nil,
        onExpandedChange: @escaping (Bool) -> Void = { _ in },
        @ViewBuilder topStrip: () -> TopStrip
    ) {
        self.draft = draft
        self.focus = focus
        self.hint = hint
        self.canSend = canSend
        self.onSend = onSend
        self.onProblem = onProblem
        self.problem = problem
        self.busy = busy
        self.enabled = enabled
        self.allowSendTapWhenDim = allowSendTapWhenDim
        self.floating = floating
        self.core = core
        self.footerNote = footerNote
        self.compactWhenIdle = compactWhenIdle
        self.compactChip = compactChip
        self.onExpandedChange = onExpandedChange
        self.topStrip = AnyView(topStrip())
    }

    @State private var focused = false
    @State private var expandedOnTap = false
    @State private var attaching = false

    private var room: Int { max(0, WireLimits.maxAttachments - draft.attachments.count) }
    private var canAdd: Bool { enabled && !busy && room > 0 }
    private var sendClickable: Bool { enabled && !busy && (canSend || allowSendTapWhenDim) }
    private var hasContent: Bool { !draft.text.isEmpty || !draft.attachments.isEmpty }
    private var expanded: Bool {
        !compactWhenIdle || focused || expandedOnTap || hasContent || !(problem?.isEmpty ?? true) || busy
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let problem, !problem.isEmpty {
                Text(problem)
                    .font(Theme.ui(12.5))
                    .foregroundStyle(palette.danger)
                    .padding(.horizontal, 4)
            }
            if !expanded {
                compactIdleBar
                    .disabled(!enabled)
            } else {
                ComposerCard(focused: focused, floating: floating) {
                    if let topStrip {
                        topStrip
                    }
                    if !draft.attachments.isEmpty {
                        ComposerAttachments(
                            attachments: draft.attachments,
                            core: core,
                            onRemove: { _ = draft.removeAttachment($0) },
                            onRetry: { if sendClickable { onSend() } },
                            lead: { EmptyView() }
                        )
                    }
                    ComposerInput(
                        text: Binding(get: { draft.text }, set: { draft.write($0) }),
                        tokens: draft.tokens,
                        placeholder: hint,
                        editable: enabled && !busy,
                        focus: focus,
                        focusOnShow: expandedOnTap,
                        onFocus: { focused = $0 },
                        attachments: draft.attachments,
                        core: core
                    )
                    .padding(.vertical, 2)
                    HStack(spacing: 4) {
                        Button {
                            Haptics.select()
                            attaching = true
                        } label: {
                            IconView(icon: Icons.plus, size: 17)
                                .foregroundStyle(palette.inkDim)
                                .frame(width: 32, height: 34)
                                .contentShape(Circle())
                        }
                        .buttonStyle(ActiveFill(radius: 17))
                        .disabled(!canAdd)
                        .opacity(canAdd ? 1 : 0.4)
                        .accessibilityLabel(String(localized: "Add photos or files"))
                        .fixedSize()
                        if let footerNote, !footerNote.isEmpty {
                            Text(footerNote)
                                .font(Theme.ui(12))
                                .foregroundStyle(palette.tertiary)
                                .lineLimit(1)
                                .truncationMode(.tail)
                                .padding(.leading, 4)
                        }
                        Spacer(minLength: 4)
                        Button(action: onSend) {
                            SendCircle(busy: busy, dim: !enabled || (!canSend && !busy))
                        }
                        .buttonStyle(PressFade())
                        .disabled(!sendClickable)
                        .accessibilityLabel(String(localized: "Send"))
                        .fixedSize()
                    }
                    .padding(.top, 4)
                }
                .disabled(!enabled)
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.horizontal, floating ? 12 : 10)
        .padding(.top, floating ? 0 : 8)
        .padding(.bottom, floating ? 8 : 6)
        .onChange(of: focused) { _, now in
            if !now && !hasContent { expandedOnTap = false }
        }
        .onChange(of: expanded, initial: true) { _, now in
            onExpandedChange(now)
        }
        .attachSheet(
            shown: $attaching,
            room: room,
            onAttach: { picked in
                if let notice = draft.attach(picked, at: focus.caret) { onProblem(notice) }
            },
            onProblem: onProblem
        )
    }

    private var compactIdleBar: some View {
        let shape = RoundedRectangle(cornerRadius: 22, style: .continuous)
        return HStack(spacing: 6) {
            Button {
                Haptics.select()
                attaching = true
            } label: {
                IconView(icon: Icons.plus, size: 18)
                    .foregroundStyle(palette.inkDim)
                    .frame(width: 34, height: 34)
                    .contentShape(Circle())
            }
            .buttonStyle(ActiveFill(radius: 17))
            .disabled(!canAdd)
            .opacity(canAdd ? 1 : 0.4)
            .accessibilityLabel(String(localized: "Add photos or files"))
            .fixedSize()

            if let compactChip {
                compactChip
            }

            Button {
                Haptics.select()
                expandedOnTap = true
            } label: {
                Text(hint)
                    .font(Theme.ui(14.5))
                    .foregroundStyle(palette.inkFaint)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .frame(minWidth: 0, maxWidth: .infinity, minHeight: 34, alignment: .leading)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            Button(action: onSend) {
                SendCircle(busy: busy, dim: !enabled || (!canSend && !busy))
            }
            .buttonStyle(PressFade())
            .disabled(!sendClickable)
            .accessibilityLabel(String(localized: "Send"))
            .fixedSize()
        }
        .padding(.horizontal, 6)
        .frame(maxWidth: .infinity, minHeight: 48)
        .background(shape.fill(palette.composer))
        .overlay(shape.strokeBorder(palette.borderStrong, lineWidth: 1))
    }
}
