import SwiftUI

/// How freely an agent runs, as the Mac's composer names it.
enum PermissionChoice: CaseIterable {
    case safe, auto, yolo

    init(_ mode: PermissionMode?) {
        self =
            switch mode {
            case .bypass: .yolo
            case .auto: .auto
            default: .safe
            }
    }

    var mode: PermissionMode {
        switch self {
        case .safe: .workspaceWrite
        case .auto: .auto
        case .yolo: .bypass
        }
    }

    var title: String {
        switch self {
        case .safe: String(localized: "Safe")
        case .auto: String(localized: "Auto")
        case .yolo: "YOLO"
        }
    }

    var about: String {
        switch self {
        case .safe: String(localized: "Asks before it acts")
        case .auto: String(localized: "Asks only what's risky")
        case .yolo: String(localized: "Never asks")
        }
    }

    var icon: IconDef {
        switch self {
        case .safe: Icons.shield
        case .auto: Icons.shieldBolt
        case .yolo: Icons.boltFill
        }
    }

    /// The modes the host can run `agent` in.
    static func offered(_ agent: CatalogAgent?) -> [PermissionChoice] {
        allCases.filter {
            switch $0 {
            case .safe: true
            case .auto: agent?.auto == true
            case .yolo: agent?.bypass ?? true
            }
        }
    }
}

/// Safe, Auto or YOLO. A tap lists the modes the agent can run in, and under them the agent's own ways of working,
/// such as OpenCode's build and plan.
struct PermissionChip: View {
    @Environment(\.palette) private var palette
    let core: String
    let mode: PermissionMode?
    let provider: String
    /// A turn is running or something waits on an answer, and the host refuses a switch then.
    let locked: Bool
    let onPick: (PermissionMode) -> Void
    var work: ConfigPicker?
    var onWork: (ConfigPicker, String) -> Void = { _, _ in }

    private var current: PermissionChoice { PermissionChoice(mode) }

    /// The way of working the agent is in, named only when it is not the first it offers.
    private var working: ConfigChoice? {
        guard let work, let first = work.choices.first, first.value != work.current else { return nil }
        return work.choices.first { $0.value == work.current }
    }

    var body: some View {
        let offered = PermissionChoice.offered(Hub.shared.live(core).agent(provider))
        Group {
            if offered.count > 1 || work != nil {
                Menu {
                    Section {
                        ForEach(offered, id: \.self) { choice in
                            row(
                                choice.title,
                                about: locked ? String(localized: "Changes once the turn ends") : choice.about,
                                chosen: choice == current
                            ) { if choice != current { onPick(choice.mode) } }
                            .disabled(locked)
                        }
                    }
                    if let work {
                        Section {
                            ForEach(work.choices, id: \.value) { choice in
                                row(choice.label, about: choice.description, chosen: choice.value == work.current) {
                                    onWork(work, choice.value)
                                }
                            }
                        }
                    }
                } label: {
                    words
                }
                .menuOrder(.fixed)
                .buttonStyle(ActiveFill(radius: 7))
            } else {
                words.accessibilityElement(children: .ignore)
            }
        }
        .accessibilityLabel("Permissions")
        .accessibilityValue([current.title, working?.label].compactMap { $0 }.joined(separator: ", "))
        .accessibilityHint(current.about)
        .fixedSize()
    }

    private func row(_ title: String, about: String?, chosen: Bool, pick: @escaping () -> Void) -> some View {
        Button {
            Haptics.select()
            pick()
        } label: {
            if chosen { Label(title, systemImage: "checkmark") } else { Text(title) }
            if let about { Text(about) }
        }
    }

    private var words: some View {
        HStack(spacing: 4) {
            IconView(icon: current.icon, size: 13)
                .foregroundStyle(current == .safe ? palette.inkFaint : palette.accent)
            Text(current.title.uppercased())
                .font(Theme.ui(11, .semibold))
                .tracking(0.9)
                .fixedSize()
                .foregroundStyle(wordInk)
            if let working {
                Text(working.label.uppercased())
                    .font(Theme.ui(11, .semibold))
                    .tracking(0.9)
                    .lineLimit(1)
                    .frame(maxWidth: 64)
                    .foregroundStyle(palette.accent)
            }
        }
        .padding(.horizontal, 6)
        .frame(height: 34)
        .contentShape(Rectangle())
    }

    private var wordInk: AnyShapeStyle {
        switch current {
        case .safe: AnyShapeStyle(palette.inkFaint)
        case .auto: AnyShapeStyle(palette.secondary)
        case .yolo: AnyShapeStyle(rainbow)
        }
    }

    /// It runs twice the word's width, as the Mac draws it, so the word shows the first half.
    private var rainbow: LinearGradient {
        LinearGradient(
            colors: [palette.accent, palette.cmd, palette.danger, palette.warn, palette.live, palette.accent],
            startPoint: .leading, endPoint: UnitPoint(x: 2, y: 0.5)
        )
    }

    /// The accent on the box's edge while the agent never asks.
    static func edge(_ mode: PermissionMode?, _ palette: Palette) -> Color? {
        mode == .bypass ? palette.accent.opacity(0.5) : nil
    }
}
