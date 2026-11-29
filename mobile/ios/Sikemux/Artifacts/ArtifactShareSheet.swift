import SwiftUI

struct ArtifactShareSheet: View {
    @Environment(\.palette) private var palette
    let core: String
    let id: String
    let title: String
    let canAct: Bool
    let share: ArtifactShare?
    let onShared: (ArtifactShare?) -> Void
    let onClose: () -> Void

    private enum Lifetime: Int, CaseIterable, Hashable {
        case day = 86_400_000
        case week = 604_800_000
        case month = 2_592_000_000

        var label: String {
            switch self {
            case .day: String(localized: "24h")
            case .week: String(localized: "7d")
            case .month: String(localized: "30d")
            }
        }
    }

    private enum Activity: Equatable {
        case creating, updating, stopping
    }

    @State private var anyone: Bool
    @State private var lifetime: Lifetime = .week
    @State private var activity: Activity?
    @State private var errorText: String?
    @State private var statusNote: String?

    init(
        core: String, id: String, title: String, canAct: Bool, share: ArtifactShare?,
        onShared: @escaping (ArtifactShare?) -> Void, onClose: @escaping () -> Void
    ) {
        self.core = core
        self.id = id
        self.title = title
        self.canAct = canAct
        self.share = share
        self.onShared = onShared
        self.onClose = onClose
        _anyone = State(initialValue: share?.anyone ?? true)
    }

    private var busy: Bool { activity != nil }

    var body: some View {
        let shownProblem = errorText ?? share?.problem

        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                IconView(icon: Icons.share, size: 17)
                    .foregroundStyle(share != nil ? palette.accent : palette.secondary)
                VStack(alignment: .leading, spacing: 1) {
                    Text(share != nil ? "Shared" : "Share this artifact")
                        .font(Theme.ui(17, .semibold))
                        .tracking(-0.3)
                        .foregroundStyle(palette.ink)
                    Text(title)
                        .font(Theme.ui(12.5))
                        .foregroundStyle(palette.tertiary)
                        .lineLimit(1)
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 4)
            .padding(.bottom, 12)

            VStack(alignment: .leading, spacing: 6) {
                Text(
                    anyone
                        ? "Anyone with the link can view this artifact, without signing in."
                        : "Only people signed in to Sikemux with the link can view this artifact."
                )
                .font(Theme.ui(13.5))
                .lineSpacing(3)
                .foregroundStyle(palette.secondary)

                Text(
                    "The artifact stays sealed with the key in the link and is kept while shared. Link previews show its title and your name — never your email."
                )
                .font(Theme.ui(12.5))
                .lineSpacing(3)
                .foregroundStyle(palette.tertiary)
            }
            .padding(.horizontal, 4)

            HStack(spacing: 8) {
                SheetLabel("Who can view")
                if activity == .updating {
                    Working()
                    Text("Saving…").font(Theme.ui(12)).foregroundStyle(palette.tertiary)
                }
            }

            Track(
                options: [
                    .init(value: false, label: "Sikemux accounts"),
                    .init(value: true, label: "Anyone with link"),
                ],
                value: Binding(
                    get: { anyone },
                    set: { next in changeVisibility(to: next) }
                )
            )
            .disabled(busy || !canAct)
            .opacity(busy || !canAct ? 0.6 : 1)

            if let share {
                SheetLabel("Link")
                HStack(spacing: 8) {
                    Text(share.url)
                        .font(Theme.mono(12))
                        .foregroundStyle(palette.ink)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    CopyButton(value: share.url, label: String(localized: "share link"), worded: true)
                }
                .padding(.leading, 12)
                .padding(.trailing, 8)
                .frame(height: 44)
                .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(palette.sunken))
                .overlay(
                    RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(palette.border, lineWidth: 1))

                HStack(spacing: 6) {
                    Text("Ends in \(Format.timeLeft(until: Format.date(millis: share.expiresAt)))")
                        .font(Theme.ui(12.5))
                        .foregroundStyle(palette.tertiary)
                    if let statusNote {
                        Text("·").foregroundStyle(palette.inkFaint)
                        Text(statusNote).font(Theme.ui(12.5, .medium)).foregroundStyle(palette.live)
                    }
                }
                .padding(.horizontal, 4)
                .padding(.top, 8)
            } else {
                SheetLabel("Link works for")
                Track(
                    options: Lifetime.allCases.map { .init(value: $0, label: $0.label) },
                    value: $lifetime
                )
                .disabled(busy || !canAct)
                .opacity(busy || !canAct ? 0.6 : 1)
            }

            if let shownProblem, !shownProblem.isEmpty {
                ProblemLine(text: shownProblem)
                    .padding(.horizontal, 4)
                    .padding(.top, 10)
            }

            VStack(spacing: 8) {
                if let share {
                    if let shareURL = URL(string: share.url) {
                        ShareLink(item: shareURL, subject: Text(title)) {
                            HStack(spacing: 10) {
                                IconView(icon: Icons.share, size: 17)
                                Text("Share link").font(Theme.ui(16, .semibold))
                            }
                            .foregroundStyle(palette.ground)
                            .frame(maxWidth: .infinity, minHeight: 50)
                            .background(
                                RoundedRectangle(cornerRadius: Radius.row, style: .continuous).fill(palette.ink)
                            )
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(PressFade())
                    }
                    ActionButton(
                        activity == .stopping ? "Stopping…" : "Stop sharing", kind: .danger,
                        busy: activity == .stopping, icon: Icons.unlink
                    ) {
                        stopSharing()
                    }
                    .disabled(busy || !canAct)
                } else {
                    ActionButton(
                        activity == .creating ? "Creating link…" : "Create link", kind: .primary,
                        busy: activity == .creating, icon: Icons.share
                    ) {
                        createLink()
                    }
                    .disabled(busy || !canAct)
                }
            }
            .padding(.top, 18)
            .padding(.bottom, 4)
        }
        .onChange(of: share?.anyone) { _, next in
            if let next, activity == nil { anyone = next }
        }
    }

    private func createLink() {
        guard !busy, canAct else { return }
        Haptics.tap()
        errorText = nil
        statusNote = nil
        activity = .creating
        let chosenLifetime = lifetime.rawValue
        let chosenAnyone = anyone
        Task {
            defer { activity = nil }
            do {
                let created = try await HostArtifacts.of(core).share(
                    id, lifetimeMs: chosenLifetime, anyone: chosenAnyone)
                Haptics.success()
                statusNote = String(localized: "Link ready")
                onShared(created)
            } catch {
                Haptics.failure()
                errorText = problem(error)
            }
        }
    }

    private func changeVisibility(to next: Bool) {
        guard next != anyone, !busy, canAct else { return }
        let previous = anyone
        anyone = next
        errorText = nil
        guard share != nil else { return }
        activity = .updating
        statusNote = nil
        let chosenLifetime = lifetime.rawValue
        Task {
            defer { activity = nil }
            do {
                let updated = try await HostArtifacts.of(core).share(
                    id, lifetimeMs: chosenLifetime, anyone: next)
                Haptics.success()
                statusNote = String(localized: "Updated")
                onShared(updated)
            } catch {
                anyone = previous
                Haptics.failure()
                errorText = problem(error)
            }
        }
    }

    private func stopSharing() {
        guard !busy, canAct else { return }
        Haptics.tap()
        errorText = nil
        statusNote = nil
        activity = .stopping
        Task {
            defer { activity = nil }
            do {
                try await HostArtifacts.of(core).stopShare(id)
                Haptics.success()
                onShared(nil)
                onClose()
            } catch {
                Haptics.failure()
                errorText = problem(error)
            }
        }
    }
}
