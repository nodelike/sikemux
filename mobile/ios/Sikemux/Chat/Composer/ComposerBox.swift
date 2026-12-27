import SwiftUI

/// The one box every composer writes in: what is attached, the words, and a row of attach, `middle`, mic and
/// `primary`. Speaking takes the words' place, and what was said lands in `draft`.
struct ComposerBox<Middle: View, Primary: View>: View {
    @Environment(\.palette) private var palette
    let draft: ComposerDraft
    let focus: ComposerFocus
    let target: DictationTarget
    let placeholder: String
    /// Sends what was spoken as soon as it is in the draft; without it the words are only kept.
    let onSend: (@MainActor () -> Void)?
    var onAdd: (() -> Void)?
    var onDictated: () -> Void = {}
    var editable = true
    var canAdd = true
    var onFocus: (Bool) -> Void = { _ in }
    var edge: Color?
    /// Says over the box what happens to the words spoken into it.
    var promises = false
    var above: AnyView?
    var topStrip: AnyView?
    @ViewBuilder let middle: Middle
    @ViewBuilder let primary: Primary

    @State private var focused = false

    var body: some View {
        let voice = VoiceStore.shared
        let dictation = voice.dictation(in: target)
        VStack(spacing: 0) {
            ComposerVoiceBanner(target: target)
            above
            if let dictation, promises, voice.config.polishEnabled {
                DictationPromise(polishing: dictation.phase == .polishing)
            }
            ComposerCard(
                focused: focused || dictation != nil,
                borderColor: dictation != nil ? palette.borderStrong : edge
            ) {
                topStrip
                if !draft.attachments.isEmpty || !draft.chips.isEmpty {
                    ComposerAttachments(
                        attachments: draft.attachments, core: target.core,
                        onRemove: { _ = draft.removeAttachment($0) }, onRetry: { onSend?() }
                    ) {
                        ForEach(draft.chips, id: \.uri) { chip in
                            StashChip(chip: chip) { draft.removeChip(chip.uri) }
                        }
                    }
                }
                if let dictation {
                    ComposerDictation(state: dictation, draft: draft, onSend: onSend)
                } else {
                    ComposerInput(
                        text: Binding(get: { draft.text }, set: { if $0 != draft.text { draft.write($0) } }),
                        tokens: draft.tokens, placeholder: placeholder, editable: editable, focus: focus,
                        onFocus: {
                            focused = $0
                            onFocus($0)
                        }, attachments: draft.attachments, core: target.core
                    )
                    bar
                }
            }
        }
        .onChange(of: dictation != nil) { _, listening in
            guard listening else { return }
            focused = false
            onFocus(false)
        }
        .onChange(of: target) { old, now in
            if !old.sameComposer(as: now) { voice.finishDictation(in: old) }
        }
        .onDisappear { voice.finishDictation(in: target) }
    }

    private var bar: some View {
        HStack(spacing: 4) {
            if let onAdd { AddButton(enabled: canAdd, action: onAdd) }
            middle
            Spacer(minLength: 4)
            DictateButton(target: target, draft: draft, enabled: editable, onDictated: onDictated)
            primary.fixedSize()
        }
        .padding(.top, 4)
    }
}

/// Opens the sheet of photos, files and stash.
struct AddButton: View {
    @Environment(\.palette) private var palette
    let enabled: Bool
    let action: () -> Void

    var body: some View {
        Button {
            Haptics.select()
            action()
        } label: {
            IconView(icon: Icons.plus, size: 17).foregroundStyle(palette.inkDim).frame(width: 32, height: 34)
                .contentShape(Circle())
        }
        .buttonStyle(ActiveFill(radius: 17))
        .disabled(!enabled)
        .opacity(enabled ? 1 : 0.4)
        .accessibilityLabel("Add photos, files or stash")
        .fixedSize()
    }
}

/// Sends what the composer holds; held, it does `onHold` instead, such as stashing the prompt.
struct SendButton: View {
    let label: String
    var busy = false
    var dim = false
    var enabled = true
    /// Starts a voice call rather than sending, and one is on.
    var calls = false
    var live = false
    let action: () -> Void
    var onHold: (() -> Void)?

    /// The lift that ends a hold sends nothing.
    @State private var held = false

    var body: some View {
        Button {
            if held { held = false } else { action() }
        } label: {
            SendCircle(busy: busy, dim: dim, calls: calls, live: live)
        }
        .buttonStyle(PressFade())
        .simultaneousGesture(
            LongPressGesture().onEnded { _ in
                guard let onHold else { return }
                held = true
                onHold()
            }
        )
        .disabled(!enabled)
        .accessibilityLabel(label)
        .accessibilityHint(onHold == nil ? "" : String(localized: "Hold to stash this prompt"))
        .fixedSize()
    }
}
