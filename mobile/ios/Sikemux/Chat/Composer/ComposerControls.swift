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
            IconView(icon: on ? Icons.boltFill : Icons.shield, size: 13)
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

struct WorktreeSwitch: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var reducedMotion
    let on: Bool
    let disabled: Bool
    let onFlip: () -> Void

    var body: some View {
        Button {
            Haptics.select()
            onFlip()
        } label: {
            HStack(spacing: 6) {
                IconView(icon: Icons.git, size: 12).foregroundStyle(on ? palette.accent : palette.tertiary)
                Text("Worktree")
                    .font(Theme.ui(12, .medium))
                    .foregroundStyle(on ? palette.ink : palette.tertiary)
                ZStack(alignment: on ? .trailing : .leading) {
                    Capsule()
                        .fill(on ? palette.accent : palette.sunken)
                        .overlay(Capsule().strokeBorder(on ? palette.accent : palette.borderStrong, lineWidth: 1))
                        .frame(width: 34, height: 18)
                    Circle()
                        .fill(on ? palette.ground : palette.tertiary)
                        .frame(width: 12, height: 12)
                        .padding(3)
                }
                .animation(reducedMotion ? nil : .easeOut(duration: 0.16), value: on)
            }
            .padding(.horizontal, 4)
            .frame(minHeight: 32)
            .contentShape(Capsule())
        }
        .buttonStyle(PressFade())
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

/// The composer's send arrow on its round button, a spinner while what it sends is on its way. With nothing to send
/// it can offer a voice call instead, and the arrow turns into its bars.
struct SendCircle: View {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let busy: Bool
    let dim: Bool
    var calls = false
    /// A call with this chat is on.
    var live = false

    var body: some View {
        ZStack {
            if busy {
                ProgressView().tint(palette.ground).controlSize(.small)
            } else {
                turning(VoiceGlyph(ink: palette.ground), shown: calls, from: -90)
                turning(
                    IconView(icon: Icons.arrowUp, size: 16).foregroundStyle(palette.ground), shown: !calls, from: 90)
            }
        }
        .frame(width: 34, height: 34)
        .background(Circle().fill(calls && live ? palette.live : palette.ink))
        .opacity(dim ? 0.28 : 1)
        .animation(reduceMotion ? nil : .easeOut(duration: 0.18), value: calls)
    }

    private func turning(_ mark: some View, shown: Bool, from angle: Double) -> some View {
        mark.scaleEffect(shown ? 1 : 0.4).rotationEffect(.degrees(shown ? 0 : angle)).opacity(shown ? 1 : 0)
    }
}

/// Ends the turn, in the send arrow's place while there is nothing to send.
struct StopButton: View {
    @Environment(\.palette) private var palette
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            RoundedRectangle(cornerRadius: 2, style: .continuous)
                .fill(palette.ground)
                .frame(width: 10, height: 10)
                .frame(width: 34, height: 34)
                .background(Circle().fill(palette.ink))
        }
        .buttonStyle(PressFade())
        .accessibilityLabel("Stop")
    }
}
