import SwiftUI

/// YOLO or safe, as the Mac's toggle says it; a tap switches it where the host can. An agent with ways of working
/// of its own, such as OpenCode's build and plan, lists them in a menu under the two instead.
struct YoloToggle: View {
    @Environment(\.palette) private var palette
    /// The host the agent runs on.
    let core: String
    let mode: PermissionMode?
    let provider: String
    /// A turn is running or something waits on an answer, and the host refuses a switch then.
    let locked: Bool
    let onToggle: (PermissionMode) -> Void
    var work: ConfigPicker? = nil
    var onWork: ((ConfigPicker, String) -> Void)? = nil

    private var on: Bool { mode == .bypass }

    /// The way of working the agent is in, named only when it is not the first it offers.
    private var working: ConfigChoice? {
        guard let work, let first = work.choices.first, first.value != work.current else { return nil }
        return work.choices.first { $0.value == work.current }
    }

    var body: some View {
        if Catalog.canSwitchMode(provider, core: core), let work, let onWork {
            Menu {
                Section {
                    modeButton("Safe", chosen: !on) { onToggle(.workspaceWrite) }
                    modeButton("YOLO", chosen: on) { onToggle(.bypass) }
                }
                Section {
                    ForEach(work.choices, id: \.value) { choice in
                        Button {
                            Haptics.select()
                            onWork(work, choice.value)
                        } label: {
                            if choice.value == work.current {
                                Label(choice.label, systemImage: "checkmark")
                            } else {
                                Text(choice.label)
                            }
                            if let about = choice.description { Text(about) }
                        }
                    }
                }
            } label: {
                look
            }
            .buttonStyle(ActiveFill(radius: 7))
            .accessibilityLabel("Mode")
            .accessibilityValue([on ? "YOLO" : "Safe", working?.label].compactMap { $0 }.joined(separator: ", "))
        } else if Catalog.canSwitchMode(provider, core: core) {
            Button {
                Haptics.select()
                onToggle(on ? .workspaceWrite : .bypass)
            } label: {
                look
            }
            .buttonStyle(ActiveFill(radius: 7))
            .disabled(locked)
            .opacity(locked ? 0.55 : 1)
            .accessibilityLabel("Run without asking")
            .accessibilityValue(on ? "On" : "Off")
            .accessibilityAddTraits(.isToggle)
            .accessibilityHint(locked ? "Changes once the turn ends" : "")
        } else {
            look
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(on ? "Runs without asking" : "Asks before acting")
        }
    }

    private var look: some View {
        HStack(spacing: 4) {
            IconView(icon: on ? Icons.shieldBolt : Icons.shield, size: 13)
                .foregroundStyle(on ? palette.accent : palette.inkFaint)
            Text(on ? "YOLO" : "SAFE")
                .font(Theme.ui(11, .semibold))
                .tracking(0.9)
                .fixedSize()
                .foregroundStyle(
                    on ? AnyShapeStyle(Self.rainbow(palette)) : AnyShapeStyle(palette.inkFaint))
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

    private func modeButton(_ title: LocalizedStringKey, chosen: Bool, pick: @escaping () -> Void) -> some View {
        Button {
            Haptics.select()
            if !chosen { pick() }
        } label: {
            if chosen { Label(title, systemImage: "checkmark") } else { Text(title) }
            if locked { Text("Changes once the turn ends") }
        }
        .disabled(locked)
    }

    /// How strongly the accent edges the composer while YOLO is on, as the Mac's does.
    static let edge = 0.5

    /// YOLO's rainbow over the word. It runs twice the word's width, as the Mac draws it, so the word shows the first
    /// half.
    static func rainbow(_ palette: Palette) -> LinearGradient {
        LinearGradient(
            colors: [palette.accent, palette.cmd, palette.danger, palette.warn, palette.live, palette.accent],
            startPoint: .leading, endPoint: UnitPoint(x: 2, y: 0.5)
        )
    }
}

/// How much of the context window is used, from 0 to 1, and the Mac's colour for it: the agent's own, then warm
/// from 70%, then hot from 90%.
enum ContextFill {
    /// Where the agent compacts, else its whole window.
    static func limit(_ usage: ContextUsage) -> Double {
        usage.compactAt ?? usage.size
    }

    static func share(_ usage: ContextUsage) -> Double {
        limit(usage) > 0 ? min(1, max(0, usage.used / limit(usage))) : 0
    }

    @MainActor
    static func color(_ usage: ContextUsage, provider: String, palette: Palette) -> Color {
        let share = share(usage)
        if share >= 0.9 { return palette.danger }
        if share >= 0.7 { return palette.warn }
        if Catalog.readsUsage(provider), let brand = Catalog.brand(provider) { return brand }
        return palette.accent
    }

    static func money(_ cost: UsageCost) -> String {
        cost.amount.formatted(.currency(code: cost.currency).precision(.fractionLength(0...2)))
    }
}

/// How much of the context window the chat has used, as the Mac's composer rings it. A tap opens the settings sheet.
/// While the chat is to be summarised before its next message, it turns the accent and says how many tokens that covers.
struct ContextRing: View {
    @Environment(\.palette) private var palette
    let usage: ContextUsage
    let provider: String
    var summarising: Int?
    let onPress: () -> Void

    private static let ring: CGFloat = 14
    private static let stroke: CGFloat = 1.8

    var body: some View {
        let share = ContextFill.share(usage)
        Button(action: onPress) {
            HStack(spacing: 4) {
                ZStack {
                    Circle().stroke(palette.border, lineWidth: Self.stroke)
                    Circle()
                        .trim(from: 0, to: share)
                        .stroke(
                            summarising != nil
                                ? palette.accent : ContextFill.color(usage, provider: provider, palette: palette),
                            style: StrokeStyle(lineWidth: Self.stroke, lineCap: .round)
                        )
                        .rotationEffect(.degrees(-90))
                }
                .frame(width: Self.ring - Self.stroke, height: Self.ring - Self.stroke)
                if let summarising {
                    Text(Format.tokens(summarising)).font(Theme.mono(12)).foregroundStyle(palette.accent).lineLimit(1)
                }
            }
            .padding(.horizontal, summarising != nil ? 8 : 0)
            .frame(minWidth: 30, minHeight: 34)
            .contentShape(Capsule())
        }
        .buttonStyle(ActiveFill(radius: 17))
        .accessibilityLabel("Context window \(Int((share * 100).rounded()))% used")
    }
}

/// Whether the first message starts the chat in a new git worktree on its own branch, beside the project it works in.
struct WorktreeSwitch: View {
    @Environment(\.palette) private var palette
    let on: Bool
    let disabled: Bool
    let onFlip: () -> Void

    var body: some View {
        Button {
            Haptics.select()
            onFlip()
        } label: {
            HStack(spacing: 5) {
                IconView(icon: Icons.git, size: 12).foregroundStyle(on ? palette.accent : palette.tertiary)
                Text("worktree").font(Theme.ui(12)).foregroundStyle(on ? palette.ink : palette.tertiary)
            }
            .padding(.horizontal, 8)
            .frame(height: 26)
            .contentShape(Rectangle())
        }
        .buttonStyle(ActiveFill(radius: 13))
        .disabled(disabled)
        .opacity(disabled ? 0.55 : 1)
        .accessibilityLabel("Worktree")
        .accessibilityHint("Starts this chat in a new git worktree on its own branch")
        .accessibilityValue(on ? "On" : "Off")
        .accessibilityAddTraits(.isToggle)
    }
}

/// An issue, pull request, call, skill or other item handed over with a message, by its number and title rather than
/// its whole text.
struct ContextChips: View {
    private static let artifactUri = "sikemux://artifact/"
    private static let callUri = "sikemux://call/"
    private static let skillUri = "sikemux://skill/"
    @Environment(\.palette) private var palette
    let items: [SentContext]

    var body: some View {
        FlowRight(spacing: 6) {
            ForEach(items, id: \.uri) { item in
                let tracked = item.tracked
                let look = look(item)
                HStack(spacing: 6) {
                    IconView(icon: look.icon, size: 14)
                        .foregroundStyle(tracked == nil ? palette.inkFaint : palette.live)
                    if let number = tracked?.number {
                        Text("#\(number)").font(Theme.ui(12, .medium)).foregroundStyle(palette.ink)
                    }
                    Text(look.title).font(Theme.ui(12)).foregroundStyle(palette.inkDim).lineLimit(1)
                }
                .padding(.vertical, 7)
                .padding(.horizontal, 10)
                .frame(maxWidth: 240)
                .background(RoundedRectangle(cornerRadius: 9, style: .continuous).fill(palette.raised))
                .overlay(
                    RoundedRectangle(cornerRadius: 9, style: .continuous).strokeBorder(palette.border, lineWidth: 1)
                )
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(look.spoken)
            }
        }
        .padding(.bottom, 6)
    }

    private func look(_ item: SentContext) -> (icon: IconDef, title: String, spoken: String) {
        if let tracked = item.tracked {
            return tracked.kind == .issue
                ? (Icons.issue, tracked.title, String(localized: "Issue #\(tracked.number) \(tracked.title)"))
                : (
                    Icons.pullRequest, tracked.title,
                    String(localized: "Pull request #\(tracked.number) \(tracked.title)")
                )
        }
        if item.uri.hasPrefix(Self.skillUri) {
            let name = String(item.uri.dropFirst(Self.skillUri.count))
            return (Icons.book, name, String(localized: "Skill \(name)"))
        }
        if item.uri.hasPrefix(Self.callUri) {
            return (Icons.bell, item.title, String(localized: "Call \(item.title)"))
        }
        if item.uri.hasPrefix(Self.artifactUri) {
            return (Icons.presentation, item.title, String(localized: "Artifact \(item.title)"))
        }
        return (Icons.file, item.title, String(localized: "Context \(item.title)"))
    }
}

/// Lays its children in rows from the right edge, wrapping when a row is full, as a sent message's chips sit.
struct FlowRight: Layout {
    var spacing: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let rows = rows(proposal.width ?? .infinity, subviews)
        let width = rows.map(\.width).max() ?? 0
        let height = rows.map(\.height).reduce(0, +) + spacing * CGFloat(max(0, rows.count - 1))
        return CGSize(width: width, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var y = bounds.minY
        for row in rows(bounds.width, subviews) {
            var x = bounds.maxX - row.width
            for index in row.items {
                let size = subviews[index].sizeThatFits(.unspecified)
                subviews[index].place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(size))
                x += size.width + spacing
            }
            y += row.height + spacing
        }
    }

    private func rows(_ limit: CGFloat, _ subviews: Subviews) -> [(items: [Int], width: CGFloat, height: CGFloat)] {
        var rows: [(items: [Int], width: CGFloat, height: CGFloat)] = []
        for (index, subview) in subviews.enumerated() {
            let size = subview.sizeThatFits(.unspecified)
            if let last = rows.last, last.width + spacing + size.width <= limit {
                rows[rows.count - 1].items.append(index)
                rows[rows.count - 1].width += spacing + size.width
                rows[rows.count - 1].height = max(last.height, size.height)
            } else {
                rows.append(([index], min(size.width, limit), size.height))
            }
        }
        return rows
    }
}
