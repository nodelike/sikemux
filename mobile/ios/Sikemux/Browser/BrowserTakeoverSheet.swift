import SwiftUI

/// An agent's host browser, live and in the person's hands: the chat header opens it on the agent's front tab, and an
/// Ask opens it on the tab the agent handed over, with Done handing it back.
struct BrowserTakeoverSheet: View {
    struct HandBack {
        let askerName: String
        let onDone: () -> Void
    }

    @Environment(\.palette) private var palette
    let core: String
    let agentId: String
    let handBack: HandBack?
    let onClose: () -> Void

    @State private var tabs: BrowserTabsWatch
    @State private var picked: String?
    @State private var restarts = 0
    @State private var controller: BrowserStreamController?
    @State private var showingTabs = false
    @State private var keyboardOpen = false
    @State private var typedText = ""
    @State private var address = ""
    @FocusState private var addressFocused: Bool
    @FocusState private var typingFocused: Bool

    init(core: String, agentId: String, tabId: String? = nil, handBack: HandBack? = nil, onClose: @escaping () -> Void)
    {
        self.core = core
        self.agentId = agentId
        self.handBack = handBack
        self.onClose = onClose
        _tabs = State(initialValue: BrowserTabsWatch(core: core, agentId: agentId))
        _picked = State(initialValue: tabId)
    }

    private var handle: String {
        let trimmed = (handBack?.askerName ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            .replacingOccurrences(of: "@", with: "")
        return trimmed.isEmpty ? "agent" : trimmed
    }

    var body: some View {
        let state = controller?.state ?? .connecting
        let frame: BrowserFrameData? = if case .live(let frame, _) = state { frame } else { nil }
        let pending: Bool = if case .live(_, let pending) = state { pending } else { false }
        let empty = tabs.listed && tabs.tabs.isEmpty

        ZStack {
            VStack(spacing: 0) {
                topBar(frame: frame, empty: empty)
                if frame?.loading == true || pending {
                    ProgressView().progressViewStyle(.linear).tint(palette.accent).frame(height: 1)
                } else {
                    Hairline(color: palette.border)
                }
                Group {
                    if empty {
                        noTabs
                    } else {
                        viewport(state: state)
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .overlay(alignment: .bottomTrailing) {
                    if frame != nil && !keyboardOpen { keyboardButton }
                }
                if keyboardOpen { keyboardBar }
                if let handBack { handBackBar(handBack) }
            }
            .background(palette.ground.ignoresSafeArea())
            if showingTabs {
                BrowserTabGrid(
                    core: core, tabs: tabs.tabs, shownId: frame?.tabId ?? picked ?? tabs.activeTabId,
                    canClose: tabs.canClose,
                    onPick: { id in
                        picked = id
                        showingTabs = false
                    },
                    onClose: { id in
                        let wasShown = id == (frame?.tabId ?? picked)
                        Task {
                            await tabs.close(id)
                            if wasShown {
                                picked = nil
                                restarts += 1
                            }
                        }
                    },
                    onNew: openNewTab,
                    onDone: { showingTabs = false }
                )
                .transition(.opacity)
            }
        }
        .animation(.easeOut(duration: 0.16), value: showingTabs)
        .task { await tabs.follow(every: .seconds(3)) }
        .task(id: "\(picked ?? "")|\(empty)|\(restarts)") {
            controller?.stop(notifyHandback: false)
            guard !empty else {
                controller = nil
                return
            }
            let created = BrowserStreamController(core: core, tabId: picked, agentId: agentId, tier: .interactive)
            controller = created
            created.start()
        }
        .onChange(of: frame?.seq) { _, _ in
            if let frame, let image = frame.image { BrowserThumbs.shared.keep(image, core: core, tabId: frame.tabId) }
        }
        .onChange(of: frame?.url) { _, url in
            if !addressFocused { address = url ?? "" }
        }
        .onDisappear { controller?.stop(notifyHandback: false) }
    }

    private func topBar(frame: BrowserFrameData?, empty: Bool) -> some View {
        let shape = RoundedRectangle(cornerRadius: 10, style: .continuous)
        let canBack = frame?.canGoBack == true
        return HStack(spacing: 4) {
            barButton(Icons.chevron, label: "Back", flipped: true, enabled: canBack) { controller?.sendInput(.back) }
            TextField(
                "",
                text: $address,
                prompt: Text(frame?.title.isEmpty == false ? frame!.title : "Search or enter address")
                    .foregroundStyle(palette.tertiary)
            )
            .font(Theme.ui(13))
            .foregroundStyle(palette.ink)
            .tint(palette.accent)
            .keyboardType(.URL)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .submitLabel(.go)
            .focused($addressFocused)
            .onSubmit(navigate)
            .padding(.horizontal, 10)
            .frame(height: 34)
            .background(shape.fill(palette.sunken))
            .overlay(shape.strokeBorder(addressFocused ? palette.accent : palette.border, lineWidth: 1))
            .disabled(frame == nil)
            .onChange(of: addressFocused) { _, focused in
                if !focused { address = frame?.url ?? address }
            }
            barButton(Icons.refresh, label: "Reload", enabled: frame != nil) { controller?.sendInput(.reload) }
            if tabs.listed {
                Button {
                    Haptics.select()
                    addressFocused = false
                    showingTabs = true
                } label: {
                    Text("\(tabs.tabs.count)")
                        .font(Theme.ui(11.5, .bold))
                        .monospacedDigit()
                        .foregroundStyle(palette.ink)
                        .frame(width: 21, height: 21)
                        .overlay(
                            RoundedRectangle(cornerRadius: 5, style: .continuous)
                                .strokeBorder(palette.ink, lineWidth: 1.6)
                        )
                        .frame(width: 36, height: 36)
                        .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("\(tabs.tabs.count) tabs")
            }
            barButton(Icons.close, label: "Close", enabled: true) {
                controller?.stop(notifyHandback: false)
                onClose()
            }
        }
        .padding(.horizontal, 6)
        .padding(.vertical, 6)
    }

    private func barButton(
        _ icon: IconDef, label: String, flipped: Bool = false, enabled: Bool, action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            IconView(icon: icon, size: 15)
                .rotationEffect(.degrees(flipped ? 180 : 0))
                .foregroundStyle(palette.ink)
                .frame(width: 36, height: 36)
                .contentShape(Rectangle())
        }
        .buttonStyle(PressFade())
        .disabled(!enabled)
        .opacity(enabled ? 1 : 0.35)
        .accessibilityLabel(label)
    }

    @ViewBuilder
    private func viewport(state: BrowserStreamState) -> some View {
        switch state {
        case .live(let frame, _):
            if let image = frame.image {
                BrowserLiveViewport(frame: frame, image: image) { controller?.sendInput($0) }
                    .id(frame.tabId)
            } else {
                opening
            }
        case .unavailable(let reason, _):
            ZStack {
                palette.sunken
                Text(reason)
                    .font(Theme.ui(14))
                    .foregroundStyle(palette.secondary)
                    .multilineTextAlignment(.center)
                    .padding(24)
            }
        case .idle, .connecting:
            opening
        }
    }

    private var opening: some View {
        ZStack {
            palette.sunken
            ProgressView().tint(palette.accent)
        }
    }

    private var noTabs: some View {
        VStack(spacing: 14) {
            IconView(icon: Icons.monitor, size: 26).foregroundStyle(palette.tertiary)
            Text("No tabs open")
                .font(Theme.ui(15, .semibold))
                .foregroundStyle(palette.ink)
            Button(action: openNewTab) {
                HStack(spacing: 6) {
                    IconView(icon: Icons.plus, size: 13)
                    Text("New tab").font(Theme.ui(14, .semibold))
                }
                .foregroundStyle(palette.ground)
                .padding(.horizontal, 18)
                .padding(.vertical, 10)
                .background(Capsule().fill(palette.accent))
            }
            .buttonStyle(PressFade())
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(palette.sunken)
    }

    private var keyboardButton: some View {
        Button {
            Haptics.select()
            keyboardOpen = true
            typingFocused = true
        } label: {
            IconView(icon: Icons.keyboard, size: 17)
                .foregroundStyle(palette.ink)
                .frame(width: 44, height: 44)
                .background(Circle().fill(palette.raised.opacity(0.94)))
                .overlay(Circle().strokeBorder(palette.borderStrong, lineWidth: 1))
                .shadow(color: .black.opacity(0.35), radius: 8, y: 3)
        }
        .buttonStyle(PressFade())
        .padding(14)
        .accessibilityLabel("Keyboard")
    }

    private var keyboardBar: some View {
        VStack(spacing: 8) {
            HStack(spacing: 6) {
                ForEach([("Enter", "Enter"), ("Backspace", "Delete"), ("Tab", "Tab"), ("Escape", "Esc")], id: \.0) {
                    pair in
                    Button {
                        Haptics.select()
                        controller?.sendInput(.key(.init(key: pair.0)))
                    } label: {
                        Text(pair.1)
                            .font(Theme.ui(12, .medium))
                            .foregroundStyle(palette.ink)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 5)
                            .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(palette.overlay))
                    }
                    .buttonStyle(PressFade())
                }
                Spacer(minLength: 4)
                Button {
                    typingFocused = false
                    keyboardOpen = false
                } label: {
                    IconView(icon: Icons.close, size: 13)
                        .foregroundStyle(palette.secondary)
                        .frame(width: 30, height: 30)
                }
                .buttonStyle(PressFade())
                .accessibilityLabel("Hide keyboard")
            }
            TextField(
                "", text: $typedText,
                prompt: Text("Type into the page").foregroundStyle(palette.inkFaint)
            )
            .font(Theme.ui(14))
            .foregroundStyle(palette.ink)
            .tint(palette.accent)
            .submitLabel(.send)
            .focused($typingFocused)
            .onSubmit(sendTyped)
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(palette.composer))
            .overlay(
                RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(palette.borderStrong, lineWidth: 1))
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .background(palette.raised)
    }

    private func handBackBar(_ handBack: HandBack) -> some View {
        Button {
            Haptics.success()
            controller?.stop(notifyHandback: true)
            handBack.onDone()
        } label: {
            Text("Done, hand back to @\(handle)")
                .font(Theme.ui(15, .semibold))
                .foregroundStyle(palette.ground)
                .frame(maxWidth: .infinity)
                .padding(.vertical, 13)
                .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(palette.accent))
        }
        .buttonStyle(PressFade())
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .background(palette.ground)
    }

    private func navigate() {
        let typed = address.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !typed.isEmpty else { return }
        Haptics.select()
        controller?.sendInput(.navigate(.init(url: typed)))
    }

    private func sendTyped() {
        guard !typedText.isEmpty else { return }
        Haptics.select()
        controller?.sendInput(.text(.init(text: typedText)))
        typedText = ""
        typingFocused = true
    }

    private func openNewTab() {
        Task {
            if let opened = try? await tabs.newTab() {
                picked = opened
                showingTabs = false
            }
        }
    }
}
