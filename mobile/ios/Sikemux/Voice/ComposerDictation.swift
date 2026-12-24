import SwiftUI
import UIKit

/// The line over the composer's box that says what happens to the words spoken into it.
struct DictationPromise: View {
    @Environment(\.palette) private var palette
    let polishing: Bool

    var body: some View {
        HStack(spacing: 6) {
            IconView(icon: Icons.sparkle, size: 12).foregroundStyle(palette.accent)
            Text(
                polishing
                    ? String(localized: "Cleaning up with your team's words…")
                    : String(localized: "Cleaning up with your team's words")
            )
            .font(Theme.ui(11.5))
            .foregroundStyle(palette.tertiary)
        }
        .frame(maxWidth: .infinity)
        .padding(.bottom, 8)
    }
}

/// What the composer's box holds while words are spoken into it: the draft growing, and one row to end it.
struct ComposerDictation: View {
    @Environment(\.palette) private var palette
    let state: VoiceDictationState
    let kept: String
    let onCancel: () -> Void
    let onKeep: () -> Void
    let onSend: () -> Void

    var body: some View {
        let polishing = state.phase == .polishing
        VStack(spacing: 4) {
            DictatedWords(kept: kept, heard: state.partialText, polishing: polishing)
            HStack(spacing: 6) {
                button(Icons.close, String(localized: "Discard dictation"), tint: palette.inkDim, action: onCancel)
                SpeechStrip(level: state.rmsLevel, listening: !polishing)
                    .opacity(polishing ? 0.4 : 1)
                VoiceClock(started: state.startedAt ?? .now)
                    .frame(minWidth: 28, alignment: .trailing)
                    .padding(.trailing, 2)
                button(
                    Icons.check, String(localized: "Keep to edit"), tint: palette.ink, fill: palette.raised,
                    edge: palette.borderStrong, action: onKeep
                )
                .disabled(polishing)
                .opacity(polishing ? 0.4 : 1)
                button(
                    Icons.arrowUp, String(localized: "Send now"), tint: palette.ground, fill: palette.ink,
                    action: onSend
                )
                .disabled(polishing)
                .opacity(polishing ? 0.28 : 1)
            }
        }
    }

    private func button(
        _ icon: IconDef, _ label: String, tint: Color, fill: Color = .clear, edge: Color = .clear,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            IconView(icon: icon, size: 16)
                .foregroundStyle(tint)
                .frame(width: 34, height: 34)
                .background(Circle().fill(fill))
                .overlay(Circle().strokeBorder(edge, lineWidth: 1))
                .contentShape(Circle())
        }
        .buttonStyle(PressFade())
        .accessibilityLabel(label)
    }
}

/// The draft as it was in full ink, what is heard after it quieter, and the newest line always in sight.
private struct DictatedWords: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let kept: String
    let heard: String
    let polishing: Bool

    var body: some View {
        TimelineView(.periodic(from: .now, by: 0.5)) { timeline in
            let beat = Int(timeline.date.timeIntervalSinceReferenceDate * 2)
            let caret = !polishing && (reduceMotion || beat.isMultiple(of: 2))
            ViewThatFits(in: .vertical) {
                words(caret: caret)
                ScrollView { words(caret: caret) }.defaultScrollAnchor(.bottom)
            }
        }
        .frame(maxHeight: ComposerInput.maxHeight)
        .fixedSize(horizontal: false, vertical: true)
        .accessibilityElement()
        .accessibilityLabel(Text(joinVoiceTranscript(before: kept, spoken: heard)))
    }

    private func words(caret: Bool) -> some View {
        let mark = Text(Self.caret).foregroundStyle(caret ? palette.accent : .clear).baselineOffset(-3)
        let line =
            if kept.isEmpty && heard.isEmpty {
                mark
                    + Text(polishing ? "Finishing transcript…" : "Speak naturally…").foregroundStyle(palette.inkFaint)
            } else {
                Text(kept).foregroundStyle(palette.ink)
                    + Text(joinVoiceTranscript(before: kept, spoken: heard).dropFirst(kept.count))
                    .foregroundStyle(palette.tertiary) + Text(verbatim: "\u{2060}") + mark
            }
        return
            line
            .font(Theme.ui(14.5))
            .lineSpacing(2.5)
            .frame(maxWidth: .infinity, minHeight: 20, alignment: .topLeading)
            .padding(.horizontal, 8)
            .padding(.vertical, 12)
    }

    private static let caret: Image = {
        let size = CGSize(width: 2, height: 17)
        let drawn = UIGraphicsImageRenderer(size: size).image { _ in UIRectFill(CGRect(origin: .zero, size: size)) }
        return Image(uiImage: drawn.withRenderingMode(.alwaysTemplate))
    }()
}

/// The dictation in a chat's composer, wired to the microphone and the chat's draft.
struct ComposerDictationHost: View {
    let session: ChatSession
    let onSend: () -> Void

    var body: some View {
        let voice = VoiceStore.shared
        ComposerDictation(
            state: voice.dictation,
            kept: shown(session.draft.text, session.draft.tokens),
            onCancel: voice.cancelDictation,
            onKeep: { finish() },
            onSend: { finish(then: onSend) }
        )
    }

    /// The draft with each chip in it read by its name.
    private func shown(_ text: String, _ tokens: [TextToken]) -> String {
        tokens.sorted { $0.start > $1.start }.reduce(text) { words, token in
            guard let label = token.label else { return words }
            let end = (words as NSString).length
            return words.units(0, token.start) + label + words.units(token.end, end)
        }
    }

    private func finish(then: @escaping () -> Void = {}) {
        VoiceStore.shared.finishDictation(draftContext: session.draftText) { spoken in
            session.setDraft(joinVoiceTranscript(before: session.draftText, spoken: spoken))
            then()
        }
    }
}
