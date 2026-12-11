import SwiftUI

/// An agent running in a terminal on the host: what its terminal shows, kept up to date, and a line to type into it.
struct TerminalScreen: View {
    let core: String
    let session: UInt64
    let title: String

    var body: some View {
        TerminalView(core: core, session: session, title: title)
            .watching(core)
    }
}

private struct TerminalView: View {
    @Environment(\.palette) private var palette
    let core: String
    let session: UInt64
    let title: String

    @State private var text = ""
    @State private var problem: String?
    @State private var typed = ""
    @State private var sending = false

    private var live: HostLive { Hub.shared.live(core) }
    private var canType: Bool { Hub.shared.device(core)?.access != .watch && live.isOpen }

    var body: some View {
        Screen {
            Nav(title)
            Hairline(color: palette.border)
            ScrollView([.vertical, .horizontal]) {
                Text(verbatim: text)
                    .font(Theme.monoText)
                    .foregroundStyle(palette.ink)
                    .textSelection(.enabled)
                    .fixedSize()
                    .padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .defaultScrollAnchor(.bottomLeading)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            if let problem {
                Text(verbatim: problem)
                    .font(Theme.meta)
                    .foregroundStyle(palette.danger)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 6)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            if canType {
                Hairline(color: palette.border)
                typingBar
            }
        }
        .task(id: session) { await follow() }
    }

    private var typingBar: some View {
        HStack(spacing: 8) {
            TextField(String(localized: "Type into the terminal"), text: $typed)
                .font(Theme.monoText)
                .foregroundStyle(palette.ink)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .submitLabel(.send)
                .onSubmit(send)
            Button(action: send) {
                IconView(icon: Icons.arrowUp, size: 18)
                    .foregroundStyle(sending ? palette.inkFaint : palette.accent)
            }
            .buttonStyle(.plain)
            .disabled(sending)
            .accessibilityLabel(Text("Send"))
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .background(palette.composer)
    }

    private func follow() async {
        while !Task.isCancelled {
            if let connection = live.connection {
                do {
                    text = try await connection.terminalText(session: session)
                    problem = nil
                } catch {
                    problem = Sikemux.problem(error)
                }
            }
            try? await Task.sleep(for: .seconds(1))
        }
    }

    private func send() {
        guard let connection = live.connection, !sending else { return }
        let line = typed
        sending = true
        Haptics.tap()
        Task {
            do {
                try await connection.typeInTerminal(session: session, text: line, enter: true)
                typed = ""
                text = try await connection.terminalText(session: session)
                problem = nil
            } catch {
                problem = Sikemux.problem(error)
            }
            sending = false
        }
    }
}
