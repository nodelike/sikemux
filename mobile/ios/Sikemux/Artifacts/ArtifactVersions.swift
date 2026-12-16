import SikemuxCore
import SwiftUI

struct ArtifactVersionStanding: Equatable, Sendable {
    let version: Int
    let total: Int
    let latestId: String
    let older: Bool

    var showChip: Bool { total > 1 || older }

    static func resolve(
        activeId: String,
        item: ArtifactItem?,
        history: PageVersions?
    ) -> ArtifactVersionStanding {
        let historyEntry = history?.versions.first { $0.id == activeId }
        let total = max(item?.versions ?? 1, history?.versions.count ?? 0)
        let latestId =
            (history?.latestId.isEmpty == false ? history?.latestId : nil)
            ?? (item?.latestId?.isEmpty == false ? item?.latestId : nil)
            ?? activeId
        let rawVersion =
            (item?.version ?? 0) > 0
            ? (item?.version ?? 0)
            : (historyEntry?.version ?? total)
        let version = max(1, rawVersion)
        let older = total > 1 && ((!latestId.isEmpty && latestId != activeId) || version < total)
        return ArtifactVersionStanding(version: version, total: total, latestId: latestId, older: older)
    }
}

extension HostArtifacts {
    func versions(_ id: String) async throws -> PageVersions {
        guard let connection = Hub.shared.live(core).connection else { throw ChatProblem.notConnected }
        return try await connection.call(PhoneCall.PageVersions.self, PageVersionsParams(id: id))
    }
}

struct ArtifactVersionChip: View {
    @Environment(\.palette) private var palette
    let standing: ArtifactVersionStanding
    let onTap: () -> Void

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 7, style: .continuous)
        let ink = standing.older ? palette.warn : palette.secondary
        let fill = standing.older ? palette.warn.opacity(0.14) : palette.raised
        let stroke = standing.older ? palette.warn.opacity(0.32) : palette.border

        Button {
            Haptics.tap()
            onTap()
        } label: {
            HStack(spacing: 3) {
                Text("v\(standing.version)")
                    .font(Theme.ui(11.5, .medium))
                    .monospacedDigit()
                IconView(icon: Icons.chevron, size: 9.5)
                    .rotationEffect(.degrees(90))
            }
            .foregroundStyle(ink)
            .padding(.horizontal, 7)
            .padding(.vertical, 3.5)
            .background(shape.fill(fill))
            .overlay(shape.strokeBorder(stroke, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(PressFade())
        .fixedSize()
        .accessibilityLabel(String(localized: "Version \(standing.version) of \(standing.total)"))
    }
}

struct ArtifactOlderVersionBar: View {
    @Environment(\.palette) private var palette
    let standing: ArtifactVersionStanding
    let onReturnToLatest: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                IconView(icon: Icons.history, size: 14)
                    .foregroundStyle(palette.warn)
                Text("Viewing v\(standing.version) of \(standing.total)")
                    .font(Theme.ui(12.5, .medium))
                    .monospacedDigit()
                    .foregroundStyle(palette.warn)
                    .lineLimit(1)
                Spacer(minLength: 8)
                Button {
                    Haptics.select()
                    onReturnToLatest()
                } label: {
                    Text("Return to latest")
                        .font(Theme.ui(12.5, .semibold))
                        .foregroundStyle(palette.accent)
                        .padding(.vertical, 4)
                        .padding(.horizontal, 6)
                        .contentShape(Rectangle())
                }
                .buttonStyle(PressFade())
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 6)
            .background(palette.warn.opacity(0.10))

            Hairline(color: palette.warn.opacity(0.24))
        }
    }
}

struct ArtifactVersionsSheet: View {
    @Environment(\.palette) private var palette
    let title: String
    let activeId: String
    let history: PageVersions?
    let loading: Bool
    let problem: String?
    let onRetry: () -> Void
    let onPick: (PageVersion) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                IconView(icon: Icons.history, size: 17)
                    .foregroundStyle(palette.secondary)
                VStack(alignment: .leading, spacing: 1) {
                    Text("Versions")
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

            if loading && history == nil {
                HStack(spacing: 10) {
                    Working()
                    Text("Loading versions…")
                        .font(Theme.ui(13.5))
                        .foregroundStyle(palette.tertiary)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 16)
                .padding(.horizontal, 4)
            } else if let problem, history == nil {
                VStack(alignment: .leading, spacing: 10) {
                    ProblemLine(text: problem)
                    ActionButton("Try again", kind: .neutral) {
                        Haptics.tap()
                        onRetry()
                    }
                }
                .padding(.horizontal, 4)
                .padding(.vertical, 8)
            } else if let versions = history?.versions, !versions.isEmpty {
                let latestId = history?.latestId ?? ""
                ScrollView {
                    VStack(spacing: 6) {
                        ForEach(versions, id: \.id) { entry in
                            versionRow(entry, isLatest: entry.isLatest == true || entry.id == latestId)
                        }
                    }
                }
                .frame(maxHeight: 340)
            } else {
                Text("No other versions saved.")
                    .font(Theme.ui(13.5))
                    .foregroundStyle(palette.tertiary)
                    .padding(.horizontal, 4)
                    .padding(.vertical, 12)
            }
        }
    }

    private func versionRow(_ entry: PageVersion, isLatest: Bool) -> some View {
        let selected = entry.id == activeId
        let shape = RoundedRectangle(cornerRadius: 10, style: .continuous)
        let age = entry.createdAt > 0 ? Format.ago(Format.date(millis: entry.createdAt)) : nil
        let agent = entry.agent?.isEmpty == false ? "@\(entry.agent!)" : nil
        let metaParts = [age, agent].compactMap { $0 }

        return Button {
            Haptics.select()
            onPick(entry)
        } label: {
            HStack(spacing: 10) {
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 6) {
                        Text("v\(entry.version)")
                            .font(Theme.ui(14.5, .semibold))
                            .monospacedDigit()
                            .foregroundStyle(palette.ink)
                        if isLatest {
                            Text("Latest")
                                .font(Theme.ui(11, .medium))
                                .foregroundStyle(palette.accent)
                                .padding(.horizontal, 6)
                                .padding(.vertical, 1.5)
                                .background(Capsule().fill(palette.accent.opacity(0.14)))
                        }
                    }
                    if !metaParts.isEmpty {
                        Text(metaParts.joined(separator: " · "))
                            .font(Theme.ui(12))
                            .foregroundStyle(palette.tertiary)
                            .lineLimit(1)
                    }
                }
                Spacer(minLength: 8)
                if selected {
                    IconView(icon: Icons.check, size: 15)
                        .foregroundStyle(palette.accent)
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .background(shape.fill(selected ? palette.raised : Color.clear))
            .overlay(shape.strokeBorder(selected ? palette.border : Color.clear, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(PressFade())
    }
}

enum ArtifactIcons {
    private static let pinHead =
        "M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"

    static let pin = IconDef(
        viewBox: ViewBox(x: 0, y: 0, width: 24, height: 24),
        shapes: [
            IconShape(d: "M12 17v5", style: .stroke, opacity: 1, evenOdd: false, translate: (0, 0), lineWidth: 2),
            IconShape(d: pinHead, style: .stroke, opacity: 1, evenOdd: false, translate: (0, 0), lineWidth: 2),
        ])

    static let pinFilled = IconDef(
        viewBox: ViewBox(x: 0, y: 0, width: 24, height: 24),
        shapes: [
            IconShape(d: "M12 17v5", style: .stroke, opacity: 1, evenOdd: false, translate: (0, 0), lineWidth: 2),
            IconShape(d: pinHead, style: .fill(.current), opacity: 1, evenOdd: false, translate: (0, 0), lineWidth: 2),
            IconShape(d: pinHead, style: .stroke, opacity: 1, evenOdd: false, translate: (0, 0), lineWidth: 2),
        ])
}
