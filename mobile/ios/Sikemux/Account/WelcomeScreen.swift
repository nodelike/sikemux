import SwiftUI

/// The first screen, signed out: what the app is for, and the ways to sign in. Drawn in the default theme, since no
/// host is paired yet.
struct WelcomeScreen: View {
    @Environment(\.palette) private var palette
    @State private var busy: ProviderSignIn.Provider?
    @State private var problem: String?

    var body: some View {
        VStack(spacing: 0) {
            Reel()
            VStack(alignment: .leading, spacing: 0) {
                Spacer(minLength: 0)
                HStack(spacing: 9) {
                    IconView(icon: Icons.logo, size: 22).foregroundStyle(palette.ink)
                    Text("Sikemux").font(Theme.ui(15, .semibold)).tracking(-0.2).foregroundStyle(palette.ink)
                }
                Text("Your agents,\non your phone.")
                    .font(Theme.ui(34, .semibold))
                    .tracking(-1.2)
                    .lineSpacing(-4)
                    .foregroundStyle(palette.ink)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.top, 18)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
            .padding(.horizontal, 24)

            VStack(spacing: 12) {
                FoldWaiting()
                provider(.apple, "Continue with Apple", BrandMarks.apple)
                provider(.google, "Continue with Google", BrandMarks.google)
                provider(.github, "Continue with GitHub", BrandMarks.github)
                provider(.microsoft, "Continue with Microsoft", BrandMarks.microsoft)
                NavigationLink(value: Route.signIn()) {
                    Text("Continue with email")
                        .font(Theme.ui(15, .medium))
                        .foregroundStyle(palette.secondary)
                        .frame(maxWidth: .infinity, minHeight: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())
                if let problem { ProblemLine(text: problem, centred: true) }
            }
            .padding(.horizontal, 16)
            .padding(.top, 28)
            .padding(.bottom, bottomGap)
        }
        .background(palette.ground.ignoresSafeArea())
        .toolbar(.hidden, for: .navigationBar)
    }

    private func provider(_ provider: ProviderSignIn.Provider, _ title: String, _ mark: IconDef) -> some View {
        ActionButton(title: title, busy: busy == provider) {
            start(provider)
        } lead: {
            IconView(icon: mark, size: 18)
        }
    }

    private func start(_ provider: ProviderSignIn.Provider) {
        guard busy == nil else { return }
        busy = provider
        problem = nil
        Task {
            defer { busy = nil }
            do {
                try await ProviderSignIn.start(provider)
            } catch is ProviderSignIn.Cancelled {
            } catch {
                problem = Sikemux.problem(error)
            }
        }
    }
}

/// The rail, drifting past: what the app is for, before there is anything of the person's to show.
private struct Reel: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    @Environment(\.scenePhase) private var phase
    @State private var drifting = false

    private struct Line {
        let provider: String
        let title: String
        let place: String
        let doing: String
        let state: RowState
    }

    private enum RowState {
        case working, needs, done
    }

    private static let lines = [
        Line(
            provider: "claude", title: "Tighten the rail spacing", place: "sikemux",
            doing: String(localized: "Editing…"), state: .working),
        Line(
            provider: "codex", title: "Fix the flaky PTY replay test", place: "sikemux",
            doing: String(localized: "Running a command…"),
            state: .working),
        Line(
            provider: "claude", title: "Remote pairing screen", place: "sikemux",
            doing: String(localized: "Needs input"), state: .needs),
        Line(
            provider: "hermes", title: "Release notes for v0.4.3", place: "sikemux-front",
            doing: String(localized: "Done"), state: .done),
        Line(
            provider: "opencode", title: "Why does the shader dim the rail", place: "sikemux",
            doing: String(localized: "Thinking…"),
            state: .working),
        Line(
            provider: "codex", title: "Download size on the hero", place: "sikemux-front",
            doing: String(localized: "Reading…"),
            state: .working),
    ]
    private static let rowHeight: CGFloat = 56
    private static let period: TimeInterval = 26

    private var shouldDrift: Bool { !still && phase == .active }

    var body: some View {
        let span = Self.rowHeight * CGFloat(Self.lines.count)
        VStack(spacing: 0) {
            ForEach(0..<(Self.lines.count * 2), id: \.self) { index in
                row(Self.lines[index % Self.lines.count])
            }
        }
        .offset(y: drifting ? -span : 0)
        .animation(
            drifting ? .linear(duration: Self.period).repeatForever(autoreverses: false) : nil,
            value: drifting
        )
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .padding(.horizontal, 16)
        .frame(maxHeight: 340, alignment: .top)
        .clipped()
        .overlay(alignment: .top) { fade(top: true) }
        .overlay(alignment: .bottom) { fade(top: false) }
        .padding(.top, 8)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
        .onAppear { drifting = shouldDrift }
        .onDisappear { drifting = false }
        .onChange(of: shouldDrift) { _, active in drifting = active }
    }

    private func row(_ line: Line) -> some View {
        HStack(spacing: 12) {
            AgentMark(provider: line.provider, size: 22)
            VStack(alignment: .leading, spacing: 1) {
                Text(line.title).font(Theme.row).tracking(-0.15).foregroundStyle(palette.ink).lineLimit(1)
                HStack(spacing: 4) {
                    IconView(icon: Icons.folders, size: 11).foregroundStyle(palette.live)
                    Text(verbatim: "\(line.place) · \(line.doing)").font(Theme.ui(12.5)).foregroundStyle(
                        palette.tertiary)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Group {
                switch line.state {
                case .working: Working()
                case .needs: NeedsYou()
                case .done: Dot(color: palette.accent)
                }
            }
            .frame(width: 20)
        }
        .padding(.horizontal, 10)
        .frame(height: Self.rowHeight)
    }

    private func fade(top: Bool) -> some View {
        LinearGradient(
            colors: top ? [palette.ground, palette.ground.opacity(0)] : [palette.ground.opacity(0), palette.ground],
            startPoint: .top, endPoint: .bottom
        )
        .frame(height: 110)
    }
}
