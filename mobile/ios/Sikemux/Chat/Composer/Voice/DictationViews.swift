import SwiftUI

/// The composer's microphone, beside send.
struct MicButton: View {
    @Environment(\.palette) private var palette
    let action: () -> Void

    var body: some View {
        Button {
            Haptics.tap()
            action()
        } label: {
            IconView(icon: Icons.mic, size: 17).foregroundStyle(palette.inkDim).frame(width: 32, height: 34)
                .contentShape(Circle())
        }
        .buttonStyle(ActiveFill(radius: 17))
        .accessibilityLabel("Dictate")
    }
}

/// What the composer shows while the person speaks: the draft dimmed with the words joining it, then a bar to
/// throw them away, keep them to edit, or send at once.
struct DictationPanel: View {
    @Environment(\.palette) private var palette
    let dictation: Dictation
    let draft: String
    let onCancel: () -> Void
    let onDone: () -> Void
    let onSend: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            words
            HStack(spacing: 4) {
                Button(action: onCancel) {
                    IconView(icon: Icons.close, size: 15).foregroundStyle(palette.inkDim).frame(width: 32, height: 34)
                        .contentShape(Circle())
                }
                .buttonStyle(ActiveFill(radius: 17))
                .accessibilityLabel("Discard dictation")
                ListeningMeter(levels: dictation.levels, live: dictation.phase == .listening)
                    .frame(maxWidth: .infinity)
                    .accessibilityHidden(true)
                Text(dictation.startedAt, style: .timer)
                    .font(Theme.mono(11.5)).monospacedDigit().foregroundStyle(palette.inkFaint)
                    .opacity(dictation.phase == .listening ? 1 : 0)
                    .fixedSize()
                    .padding(.trailing, 6)
                Button(action: onDone) {
                    Text("Done").font(Theme.ui(13.5, .medium)).foregroundStyle(palette.ink)
                        .padding(.horizontal, 12).frame(height: 34)
                        .background(Capsule().fill(palette.raised))
                        .overlay(Capsule().strokeBorder(palette.border, lineWidth: 1))
                }
                .buttonStyle(PressFade())
                .accessibilityHint("Stops listening so you can edit before sending")
                Button(action: onSend) {
                    SendCircle(busy: dictation.phase == .finishing, dim: false)
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Send")
            }
            .padding(.top, 4)
        }
        .disabled(dictation.phase == .finishing)
    }

    private var words: some View {
        let heard = dictation.heard
        let lead = draft + (heard.isEmpty ? "" : Dictation.separator(draft, heard))
        return ScrollViewReader { scroller in
            ScrollView {
                Group {
                    if heard.isEmpty && draft.isEmpty {
                        Text(dictation.phase == .starting ? "Starting the microphone…" : "Listening…")
                            .foregroundStyle(palette.inkFaint)
                    } else {
                        Text("\(Text(lead).foregroundStyle(palette.inkDim))\(Text(heard).foregroundStyle(palette.ink))")
                    }
                }
                .font(Theme.ui(14.5))
                .lineSpacing(3)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 6)
                .padding(.vertical, 12)
                .id("end")
            }
            .scrollBounceBehavior(.basedOnSize)
            .frame(minHeight: 44, maxHeight: 132)
            .fixedSize(horizontal: false, vertical: true)
            .onChange(of: heard) { scroller.scrollTo("end", anchor: .bottom) }
        }
    }
}

/// Bars that rise with the voice, newest on the right, with a breathing dot while the microphone is open.
struct ListeningMeter: View {
    @Environment(\.palette) private var palette
    let levels: [Float]
    let live: Bool
    @State private var breathing = false

    var body: some View {
        HStack(spacing: 8) {
            Circle().fill(palette.danger).frame(width: 7, height: 7)
                .opacity(live ? (breathing ? 1 : 0.35) : 0.2)
                .animation(live ? .easeInOut(duration: 0.9).repeatForever() : .default, value: breathing)
                .onAppear { breathing = true }
            HStack(spacing: 2.5) {
                ForEach(levels.indices, id: \.self) { index in
                    Capsule()
                        .fill(palette.ink.opacity(0.35 + 0.65 * Double(levels[index])))
                        .frame(width: 2.5, height: 3 + 17 * CGFloat(levels[index]))
                }
            }
            .frame(height: 22)
            .animation(.linear(duration: 0.08), value: levels)
        }
    }
}

/// Why dictation could not start, with the way to fix it when there is one.
struct DictationNotice: View {
    @Environment(\.palette) private var palette
    @Environment(\.openURL) private var openURL
    let problem: DictationProblem
    let onDismiss: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            IconView(icon: Icons.mic, size: 14).foregroundStyle(palette.warn)
            Text(problem.message).font(Theme.ui(13)).foregroundStyle(palette.secondary)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
            if problem.opensSettings {
                Button("Open Settings") {
                    if let settings = URL(string: UIApplication.openSettingsURLString) { openURL(settings) }
                }
                .font(Theme.ui(13, .medium)).foregroundStyle(palette.accent)
                .buttonStyle(PressFade())
            }
            Button(action: onDismiss) {
                IconView(icon: Icons.close, size: 12).foregroundStyle(palette.inkFaint).frame(width: 26, height: 26)
                    .contentShape(Rectangle())
            }
            .buttonStyle(PressFade())
            .accessibilityLabel("Dismiss")
        }
        .padding(.leading, 6)
        .padding(.bottom, 6)
    }
}
