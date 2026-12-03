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

    private enum Activity: Equatable {
        case creating, stopping
    }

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
                Text("Anyone with the link can view this artifact, without signing in.")
                    .font(Theme.ui(13.5))
                    .lineSpacing(3)
                    .foregroundStyle(palette.secondary)

                Text(
                    "The artifact stays sealed with the key in the link and stays shared until you stop sharing. Link previews show its title and your name — never your email."
                )
                .font(Theme.ui(12.5))
                .lineSpacing(3)
                .foregroundStyle(palette.tertiary)
            }
            .padding(.horizontal, 4)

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
                    Text("Stays shared until you stop sharing")
                        .font(Theme.ui(12.5))
                        .foregroundStyle(palette.tertiary)
                    if let statusNote {
                        Text("·").foregroundStyle(palette.inkFaint)
                        Text(statusNote).font(Theme.ui(12.5, .medium)).foregroundStyle(palette.live)
                    }
                }
                .padding(.horizontal, 4)
                .padding(.top, 8)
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
    }

    private func createLink() {
        guard !busy, canAct else { return }
        Haptics.tap()
        errorText = nil
        statusNote = nil
        activity = .creating
        Task {
            defer { activity = nil }
            do {
                let created = try await HostArtifacts.of(core).share(id)
                Haptics.success()
                statusNote = String(localized: "Link ready")
                onShared(created)
            } catch {
                Haptics.failure()
                errorText = problem(error)
            }
        }
    }

    private func stopSharing() {
        guard !busy, canAct else { return }
        let previousShare = share
        Haptics.success()
        onShared(nil)
        onClose()
        Task {
            do {
                try await HostArtifacts.of(core).stopShare(id)
            } catch {
                onShared(previousShare)
                Haptics.failure()
            }
        }
    }
}
