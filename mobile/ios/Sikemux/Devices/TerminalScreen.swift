import SikemuxCore
import SwiftUI

/// An agent running in a terminal on the host: what its terminal shows, kept up to date, and a line to type into it.
struct TerminalScreen: View {
    let core: String
    let session: UInt64
    let title: String

    var body: some View {
        TerminalView(core: core, session: session, title: title)
            .id("\(core):\(session)")
            .watching(core)
    }
}

private struct TerminalView: View {
    private static let maxLines = 500

    @Environment(\.palette) private var palette
    let core: String
    let session: UInt64
    let title: String

    @State private var lines: [String] = []
    @State private var lastVersion: Int?
    @State private var lastText: String?
    @State private var ended = false
    @State private var sawListed = false
    @State private var problem: String?
    @State private var typed = ""
    @State private var sending = false
    @FocusState private var fieldFocused: Bool

    private var live: HostLive { Hub.shared.live(core) }
    private var device: PairedDevice? { Hub.shared.device(core) }
    private var listedAgent: AgentShown? {
        live.view?.inbox.agents.first { $0.session.map(UInt64.init) == session }
    }
    private var currentTitle: String { listedAgent?.title ?? title }
    private var canType: Bool { device?.access != .watch && live.isOpen && !ended }

    var body: some View {
        let status = HostStatus(live, device: device)
        Screen {
            Nav(
                title: {
                    Text(verbatim: currentTitle)
                        .font(Theme.ui(16, .semibold))
                        .tracking(-0.25)
                        .foregroundStyle(palette.ink)
                        .lineLimit(1)
                },
                end: { EmptyView() })
            Hairline(color: palette.border)
            Group {
                if lines.isEmpty && !live.isOpen {
                    offlinePrompt(status)
                } else {
                    ScrollView([.vertical, .horizontal]) {
                        LazyVStack(alignment: .leading, spacing: 0) {
                            ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                                Text(verbatim: line.isEmpty ? " " : line)
                                    .font(Theme.monoText)
                                    .foregroundStyle(palette.ink)
                                    .fixedSize(horizontal: true, vertical: false)
                            }
                        }
                        .textSelection(.enabled)
                        .padding(12)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .tapPutsKeyboardAway()
                    }
                    .defaultScrollAnchor(.bottomLeading)
                    .scrollDismissesKeyboard(.interactively)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .safeAreaInset(edge: .bottom, spacing: 0) { bottomBar }
        }
        .task(id: "\(core):\(session):\(live.isOpen)") { await follow() }
        .onChange(of: listedAgent != nil, initial: true) { _, present in
            if present { sawListed = true }
        }
    }

    @ViewBuilder
    private func offlinePrompt(_ status: HostStatus) -> some View {
        let hostName = device?.displayName ?? String(localized: "this host")
        let connecting = status.connecting && status.problem == nil && status.outdated == nil && !status.unpaired
        if connecting {
            Prompt(
                icon: (device?.kind ?? .laptop).icon,
                title: String(localized: "Connecting to \(hostName)"),
                detail: status.line,
                fill: true
            ) {
                Working().padding(.top, 20)
            }
        } else {
            let words: (String, String?) =
                switch status.outdated {
                case .host: (String(localized: "This host needs a newer Sikemux"), nil)
                case .phone:
                    (
                        String(localized: "Update this app"),
                        String(localized: "This host runs a newer Sikemux."),
                    )
                case nil:
                    status.unpaired
                        ? (
                            String(localized: "Not paired with \(hostName)"),
                            String(localized: "Connect to this host again to view its terminals.")
                        )
                        : (
                            String(localized: "Can't reach \(hostName)"),
                            status.problem
                                ?? String(localized: "It may be asleep, offline, or have remote access turned off.")
                        )
                }
            Prompt(
                icon: status.outdated != nil ? Icons.download : (device?.kind ?? .laptop).icon,
                title: words.0,
                detail: words.1,
                fill: true
            ) {
                if status.outdated == nil && !status.unpaired {
                    ActionButton("Try again") {
                        Haptics.tap()
                        Hub.shared.retry(core)
                    }
                    .padding(.top, 24)
                }
            }
        }
    }

    @ViewBuilder
    private var bottomBar: some View {
        if problem != nil || ended || canType {
            VStack(spacing: 0) {
                if let problem {
                    Text(verbatim: problem)
                        .font(Theme.meta)
                        .foregroundStyle(palette.danger)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 6)
                        .frame(maxWidth: .infinity, alignment: .leading)
                } else if ended {
                    Text("Terminal closed")
                        .font(Theme.meta)
                        .foregroundStyle(palette.tertiary)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 8)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                if canType {
                    Hairline(color: palette.border)
                    typingBar
                }
            }
            .background(palette.ground)
        }
    }

    private var typingBar: some View {
        let shape = RoundedRectangle(cornerRadius: Radius.control, style: .continuous)
        return HStack(spacing: 8) {
            TextField(String(localized: "Type into the terminal"), text: $typed)
                .font(Theme.monoText)
                .foregroundStyle(palette.ink)
                .tint(palette.accent)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .submitLabel(.send)
                .focused($fieldFocused)
                .disabled(sending)
                .onSubmit(send)
                .padding(.leading, 6)
            Button(action: send) {
                Group {
                    if sending {
                        ProgressView().tint(palette.ground).controlSize(.small)
                    } else {
                        IconView(icon: Icons.arrowUp, size: 16).foregroundStyle(palette.ground)
                    }
                }
                .frame(width: 34, height: 34)
                .background(Circle().fill(palette.ink))
                .opacity(sending ? 0.28 : 1)
            }
            .buttonStyle(PressFade())
            .disabled(sending)
            .accessibilityLabel(Text("Send"))
        }
        .padding(8)
        .background(shape.fill(palette.composer))
        .overlay(shape.strokeBorder(fieldFocused ? palette.borderSelected : palette.border, lineWidth: 1))
        .padding(.horizontal, 10)
        .padding(.top, 8)
        .padding(.bottom, 6)
    }

    private func follow() async {
        guard live.isOpen, let connection = live.connection, !ended else { return }
        while !Task.isCancelled && live.isOpen {
            if sawListed && listedAgent == nil {
                ended = true
                return
            }
            do {
                let running = try await pull(using: connection)
                problem = nil
                if !running {
                    ended = true
                    return
                }
            } catch {
                if error is CancellationError || Task.isCancelled { return }
                problem = Sikemux.problem(error)
                if stopsPolling(error) {
                    ended = true
                    return
                }
            }
            try? await Task.sleep(for: .seconds(1))
        }
    }

    private func pull(using connection: Connection) async throws -> Bool {
        let answer = try await connection.call(
            PhoneCall.TerminalText.self,
            TerminalTextParams(session: Int(session), sinceVersion: lastVersion, maxLines: Self.maxLines))
        lastVersion = answer.version
        if let nextText = answer.text, nextText != lastText {
            lastText = nextText
            lines =
                nextText.isEmpty
                ? [] : nextText.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        }
        return answer.running ?? true
    }

    private func stopsPolling(_ error: Error) -> Bool {
        guard let mobile = error as? MobileError else { return false }
        switch mobile {
        case .Refused(let message, _):
            return mobile.refusal == .unknownMethod
                || message.localizedCaseInsensitiveContains("not on this host")
                || message.localizedCaseInsensitiveContains("pty not found")
        case .Unpaired, .Outdated:
            return true
        case .Connection, .Invalid:
            return false
        }
    }

    private func send() {
        guard let connection = live.connection, !sending, !ended else { return }
        let line = typed
        typed = ""
        sending = true
        problem = nil
        Haptics.tap()
        Task {
            do {
                _ = try await connection.call(
                    PhoneCall.TypeInTerminal.self,
                    TypeInTerminalParams(session: Int(session), text: line, enter: true))
            } catch {
                if typed.isEmpty { typed = line }
                problem = Sikemux.problem(error)
                sending = false
                return
            }
            sending = false
            _ = try? await pull(using: connection)
        }
    }
}
