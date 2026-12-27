import SwiftUI

/// Speaks a draft to a project's Chief from anywhere: what is heard, the project it is for, and one row to end it.
struct QuickDictateSheet: View {
    @Environment(\.palette) private var palette
    @Environment(\.openURL) private var openURL
    @Environment(\.accessibilityReduceMotion) private var still
    @State private var choosing = false
    private let quick = QuickDictation.shared
    private let voice = VoiceStore.shared

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header
            if choosing {
                DictateProjectList(chosen: quick.target) { next in
                    if let next { quick.choose(next) }
                    fold(false)
                }
                .padding(.top, 12)
                .transition(.opacity)
            }
            stage
        }
        .animation(still ? nil : .easeOut(duration: 0.16), value: choosing)
        .onChange(of: canChoose) { _, can in if !can { choosing = false } }
        #if DEBUG
            .onAppear { choosing = VoiceStore.showcaseMode == "quick-projects" }
        #endif
    }

    // MARK: - Header

    private var header: some View {
        HStack(spacing: 8) {
            Text("Dictate to").font(Theme.ui(14)).foregroundStyle(palette.tertiary).fixedSize()
            if let target = quick.target {
                Button {
                    Haptics.select()
                    fold(!choosing)
                } label: {
                    HStack(spacing: 7) {
                        IconView(icon: Icons.folder, size: 14).foregroundStyle(palette.live)
                        Text(target.projectName)
                            .font(Theme.ui(14, .medium)).foregroundStyle(palette.ink).lineLimit(1)
                        IconView(icon: Icons.chevron, size: 12)
                            .foregroundStyle(palette.tertiary)
                            .rotationEffect(.degrees(choosing ? -90 : 90))
                    }
                    .padding(.horizontal, 11)
                    .frame(height: 34)
                    .background(Capsule().fill(palette.raised))
                    .overlay(Capsule().strokeBorder(palette.border, lineWidth: 1))
                    .padding(.vertical, 5)
                    .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())
                .disabled(!canChoose)
                .accessibilityLabel(Text("Project, \(target.projectName)"))
                .accessibilityHint(Text("Changes the project. Listening goes on."))
            }
            Spacer(minLength: 0)
            if listening, let started = voice.dictation.startedAt {
                VoiceClock(started: started, size: 13)
            }
        }
        .frame(minHeight: 44)
        .padding(.horizontal, 4)
    }

    private var listening: Bool {
        quick.stage == .speaking && mine && voice.dictation.phase == .recording
    }

    /// The words being spoken are this sheet's, not a composer's that is still finishing.
    private var mine: Bool { voice.dictation.target?.isQuick == true }

    private var canChoose: Bool {
        switch quick.stage {
        case .speaking: voice.dictation.phase != .polishing
        case .held, .stopped: true
        case .finding, .nowhere, .blocked, .landing: false
        }
    }

    private func fold(_ open: Bool) { choosing = open }

    // MARK: - Stages

    @ViewBuilder
    private var stage: some View {
        switch quick.stage {
        case .finding:
            note(title: String(localized: "Finding your projects…"), detail: nil)
            actions(leave: String(localized: "Cancel"))
        case .nowhere(let why):
            note(title: String(localized: "Nowhere to dictate yet"), detail: why)
            actions(leave: String(localized: "Close"), next: String(localized: "Try again"), act: quick.restart)
        case .blocked:
            note(
                title: String(localized: "An earlier dictation is still waiting"),
                detail: String(
                    localized: "Its host could not be reached. Close this to retry it, or discard it and start here."))
            actions(
                leave: String(localized: "Close"), next: String(localized: "Discard and start"),
                act: quick.discardOtherAndListen)
        case .stopped:
            note(
                title: String(localized: "Dictation stopped"),
                detail: String(localized: "Sikemux listens only while it is on screen."))
            actions(leave: String(localized: "Close"), next: String(localized: "Start again"), act: quick.restart)
        case .landing:
            note(title: String(localized: "Opening the chat…"), detail: nil)
            actions(leave: String(localized: "Cancel"), left: quick.keepWords)
        case .held(let text, let problem):
            ScrollView {
                Text(text).font(Theme.ui(17)).foregroundStyle(palette.ink).lineSpacing(3)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .textSelection(.enabled)
            }
            .frame(maxHeight: 160)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, 4)
            .padding(.vertical, 10)
            if let problem {
                status(String(localized: "Could not open the chat. \(problem)"), warns: true)
            } else {
                status(String(localized: "Your words are kept until you open the chat or discard them."), warns: false)
            }
            actions(
                next: problem == nil ? String(localized: "Open chat") : String(localized: "Try again"), act: quick.land)
        case .speaking:
            speaking
        }
    }

    @ViewBuilder
    private var speaking: some View {
        let state = voice.dictation
        switch state.phase {
        case .retryPending(let pending) where mine:
            note(
                title: String(localized: "Could not reach \(host)"),
                detail: String(
                    localized:
                        "\(formatVoiceElapsed(pending.bufferedDurationMs)) of speech is kept until you retry or discard it."
                ))
            actions(next: String(localized: "Retry"), act: quick.retry)
        case .error(let problem, let opensSettings):
            note(title: String(localized: "Could not dictate"), detail: problem)
            if opensSettings {
                actions(leave: String(localized: "Close"), next: String(localized: "Open Settings")) {
                    if let settings = URL(string: UIApplication.openSettingsURLString) { openURL(settings) }
                }
            } else {
                actions(leave: String(localized: "Close"), next: String(localized: "Start again"), act: quick.restart)
            }
        case .idle, .recording, .polishing, .retryPending:
            let ending = state.phase == .polishing
            if !choosing {
                DictatedWords(kept: "", heard: mine ? state.partialText : "", polishing: ending, size: 17, inset: 4)
                    .frame(minHeight: 84, alignment: .top)
                    .transition(.opacity)
            }
            SpeechStrip(level: state.rmsLevel, listening: listening)
                .opacity(ending ? 0.4 : 1)
                .padding(.horizontal, 4)
                .padding(.top, choosing ? 16 : 6)
            status(line(state), warns: false)
            actions(next: String(localized: "Stop & Review"), busy: ending, act: voice.finishQuickDictation)
        }
    }

    private var host: String { quick.target?.hostName ?? String(localized: "the host") }

    private func line(_ state: VoiceDictationState) -> String {
        if !mine { return String(localized: "Finishing your other dictation first") }
        if state.phase == .polishing { return String(localized: "Cleaning up with your team's words…") }
        guard state.connectingHost else { return String(localized: "Becomes a draft for @Chief. You send it.") }
        return state.bufferTruncated
            ? String(localized: "Still connecting to \(host). Only the last 2 minutes are kept.")
            : String(localized: "Connecting to \(host). Keep talking, your words are being kept.")
    }

    // MARK: - Pieces

    private func note(title: String, detail: String?) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            Text(title).font(Theme.ui(17, .medium)).foregroundStyle(palette.ink)
            if let detail {
                Text(detail).font(Theme.ui(14)).foregroundStyle(palette.secondary).lineSpacing(2)
            }
        }
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity, minHeight: 84, alignment: .topLeading)
        .padding(.horizontal, 4)
        .padding(.top, 12)
        .accessibilityElement(children: .combine)
    }

    private func status(_ line: String, warns: Bool) -> some View {
        Text(line)
            .font(Theme.ui(12.5))
            .foregroundStyle(warns ? palette.warn : palette.tertiary)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, 4)
            .padding(.top, 10)
    }

    private func actions(
        leave: String = String(localized: "Discard"), next: String? = nil, busy: Bool = false,
        left: (() -> Void)? = nil, act: @escaping () -> Void = {}
    ) -> some View {
        HStack(spacing: 10) {
            ActionButton(leave) {
                Haptics.tap()
                if let left { left() } else { quick.close() }
            }
            if let next { ActionButton(next, kind: .primary, busy: busy, action: act) }
        }
        .padding(.top, 16)
    }
}
