import SwiftUI

enum NewChatHostState {
    case online, connecting, offline
}

struct Welcome: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var reducedMotion
    let project: ProjectInfo?
    let hostName: String
    let hostIcon: IconDef
    let hostState: NewChatHostState
    let locked: Bool
    let noAgents: Bool
    let compact: Bool
    let onPickHost: (() -> Void)?
    let onPickProject: () -> Void

    var body: some View {
        VStack(spacing: compact ? 10 : 16) {
            if !compact {
                IconView(icon: Icons.logo, size: 72)
                    .foregroundStyle(palette.accent)
                    .shadow(color: palette.accent.opacity(0.24), radius: 14, y: 0)
                    .transition(.opacity.combined(with: .scale(scale: 0.92)))
                    .accessibilityHidden(true)
            }
            greeting
            NewChatTargetPill(
                hostName: hostName,
                hostIcon: hostIcon,
                hostState: hostState,
                project: project,
                locked: locked,
                onPickHost: onPickHost,
                onPickProject: onPickProject)
        }
        .frame(maxWidth: .infinity)
        .animation(reducedMotion ? nil : .easeOut(duration: 0.2), value: compact)
    }

    @ViewBuilder
    private var greeting: some View {
        let proseSize: CGFloat = compact ? 14.5 : 17.5
        let monoSize: CGFloat = compact ? 13.5 : 15.5
        let iconSize: CGFloat = compact ? 13 : 15

        if noAgents {
            AgentNeedNote(
                need: .install, title: String(localized: "Install an agent on \(hostName)"),
                hint: String(localized: "Then start a chat with it here."))
        } else if let project {
            let place = "\u{FFFC}"
            let parts = String(localized: "What are we making in \(place)?").components(separatedBy: place)
            let before = parts.first?.trimmingCharacters(in: .whitespaces) ?? ""
            let after = parts.count > 1 ? parts[1] : "?"
            let tail = HStack(spacing: 5) {
                IconView(icon: Icons.folder, size: iconSize).foregroundStyle(palette.live)
                HStack(spacing: 0) {
                    Text(project.name).font(Theme.mono(monoSize)).lineLimit(1).truncationMode(.middle)
                    Text(after).font(Theme.ui(proseSize, .medium)).tracking(-0.35).fixedSize()
                }
            }
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 6) {
                    Text(before).font(Theme.ui(proseSize, .medium)).tracking(-0.35).fixedSize()
                    tail
                }
                VStack(spacing: 2) {
                    Text(before).font(Theme.ui(proseSize, .medium)).tracking(-0.35).fixedSize()
                    tail
                }
            }
            .foregroundStyle(palette.ink)
            .accessibilityElement(children: .combine)
        } else {
            Text("What are we making?")
                .font(Theme.ui(proseSize, .medium))
                .tracking(-0.35)
                .foregroundStyle(palette.ink)
                .multilineTextAlignment(.center)
        }
    }
}

private struct NewChatTargetPill: View {
    @Environment(\.palette) private var palette
    let hostName: String
    let hostIcon: IconDef
    let hostState: NewChatHostState
    let project: ProjectInfo?
    let locked: Bool
    let onPickHost: (() -> Void)?
    let onPickProject: () -> Void

    private var dotColor: Color {
        switch hostState {
        case .online: palette.live
        case .connecting: palette.warn
        case .offline: palette.danger
        }
    }

    private var hostTint: Color {
        (hostState != .offline || onPickHost != nil) ? palette.host : palette.tertiary
    }

    var body: some View {
        HStack(spacing: 2) {
            hostSegment
            if let project {
                Rectangle()
                    .fill(palette.borderStrong)
                    .frame(width: 1, height: 13)
                    .accessibilityHidden(true)
                projectSegment(project)
            }
        }
        .padding(.horizontal, 4)
        .padding(.vertical, 2)
        .background(Capsule().fill(palette.composer))
        .overlay(Capsule().strokeBorder(palette.border, lineWidth: 1))
    }

    @ViewBuilder
    private var hostSegment: some View {
        let label = HStack(spacing: 5) {
            IconView(icon: hostIcon, size: 12).foregroundStyle(hostTint)
            Circle().fill(dotColor).frame(width: 6, height: 6)
            Text(hostName)
                .font(Theme.ui(12, .medium))
                .foregroundStyle(project == nil || onPickHost != nil ? palette.ink : palette.secondary)
                .lineLimit(1)
            if onPickHost != nil {
                IconView(icon: Icons.chevron, size: 10)
                    .foregroundStyle(palette.inkFaint)
                    .rotationEffect(.degrees(90))
            }
        }
        .padding(.horizontal, 9)
        .padding(.vertical, 5)
        .frame(minHeight: 30)
        .contentShape(Capsule())

        if let onPickHost {
            Button {
                Haptics.select()
                onPickHost()
            } label: {
                label
            }
            .buttonStyle(PressFade())
            .disabled(locked)
            .accessibilityLabel("Host, \(hostName)")
            .layoutPriority(-1)
        } else {
            label.layoutPriority(-1)
        }
    }

    private func projectSegment(_ project: ProjectInfo) -> some View {
        let branch = project.git?.branch.isEmpty == false ? project.git?.branch : nil
        return Button {
            Haptics.select()
            onPickProject()
        } label: {
            HStack(spacing: 5) {
                IconView(icon: Icons.folder, size: 12).foregroundStyle(palette.live)
                Text(project.name)
                    .font(Theme.ui(12, .medium))
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                if let branch {
                    Text("·").font(Theme.ui(10.5)).foregroundStyle(palette.inkFaint)
                    Text(branch)
                        .font(Theme.mono(10.5))
                        .foregroundStyle(palette.tertiary)
                        .lineLimit(1)
                }
                IconView(icon: Icons.chevron, size: 10)
                    .foregroundStyle(palette.inkFaint)
                    .rotationEffect(.degrees(90))
            }
            .padding(.horizontal, 9)
            .padding(.vertical, 5)
            .frame(minHeight: 30)
            .contentShape(Capsule())
        }
        .buttonStyle(PressFade())
        .disabled(locked)
        .accessibilityLabel(branch.map { "Project, \(project.name), branch \($0)" } ?? "Project, \(project.name)")
    }
}
