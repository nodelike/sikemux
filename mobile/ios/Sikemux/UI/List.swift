import SwiftUI

/// A list's small-caps label, with a hairline running to the right as on the Mac's rail.
struct SectionLabel<Action: View>: View {
    @Environment(\.palette) private var palette
    let text: String
    var count: Int?
    @ViewBuilder var action: Action

    var body: some View {
        HStack(spacing: 10) {
            Text(LocalizedStringKey(text))
                .textCase(.uppercase)
                .font(Theme.ui(11, .medium))
                .tracking(1.76)
                .foregroundStyle(palette.tertiary)
            if let count {
                Text("\(count)")
                    .font(Theme.ui(11, .medium))
                    .monospacedDigit()
                    .foregroundStyle(palette.inkDim)
                    .padding(.leading, -4)
            }
            Rectangle().fill(palette.ink.opacity(0.09)).frame(height: 1)
            action
        }
        .padding(.top, 18)
        .padding(.bottom, 6)
        .padding(.horizontal, 8)
    }
}

extension SectionLabel where Action == EmptyView {
    init(_ text: String, count: Int? = nil) {
        self.init(text: text, count: count, action: { EmptyView() })
    }
}

/// Rows stacked as the Mac's rail stacks them.
struct Rows<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        VStack(spacing: 0) { content }
    }
}

/// One row of a list, laid out like the Mac's rail rows: a mark, the title with its place and detail under it, and
/// the agent's name with the row's counts and state at its end.
struct Row<Mark: View, End: View, After: View>: View {
    @Environment(\.palette) private var palette
    var title: String?
    /// Marks the title itself as a project with the coloured folder.
    var folder = false
    /// The agent's name, small and dim at the row's end.
    var name: String?
    /// The agent it works under, named before its own name when the row does not hang under that agent's row.
    var lead: String?
    /// The handle after a title that is a role, as @Chief stands after its own.
    var handle: String?
    /// What a chief is the chief of, after its handle on the same line.
    var aside: AnyView?
    var detail: String?
    /// A detail with its own styling, in place of `detail`.
    var detailText: Text?
    /// The project the row belongs to, marked with the folder the Mac's rail puts beside it.
    var place: String?
    /// Quiet inline project label placed on the same line beside the handle for compact one-line agent rows.
    var inlinePlace: AnyView?
    var under: String?
    var underText: Text?
    var dim = false
    var detailLines = 1
    var onPress: (() -> Void)?
    var onLongPress: (() -> Void)?
    @ViewBuilder var mark: Mark
    @ViewBuilder var end: End
    /// A control of its own at the row's end, beside the row's press rather than inside it.
    @ViewBuilder var after: After
    @State private var held = false

    var body: some View {
        let row = Button {
            // A finger lifted after a long press has already done what the row does when held.
            if held {
                held = false
            } else {
                onPress?()
            }
        } label: {
            content
        }
        .buttonStyle(RowPressStyle(enabled: onPress != nil))
        .disabled(onPress == nil && onLongPress == nil)
        .simultaneousGesture(
            LongPressGesture().onEnded { _ in
                guard let onLongPress else { return }
                held = true
                Haptics.tap()
                onLongPress()
            }, including: onLongPress == nil ? .subviews : .all)

        if After.self == EmptyView.self {
            row
        } else {
            HStack(spacing: 0) {
                row.frame(maxWidth: .infinity)
                after
            }
            .padding(.trailing, 8)
        }
    }

    private var oneLine: Bool {
        place == nil && detail == nil && detailText == nil && under == nil && underText == nil
    }

    private var content: some View {
        let agent = name.map { "@\($0)" }
        let label = title ?? agent ?? ""
        let named = title != nil ? agent : nil
        return HStack(spacing: 10) {
            if Mark.self != EmptyView.self {
                mark.frame(width: 20, height: 20)
            }
            VStack(alignment: .leading, spacing: 1) {
                HStack(alignment: folder || aside != nil ? .center : .firstTextBaseline, spacing: folder ? 5 : 0) {
                    if folder {
                        IconView(icon: Icons.folder, size: 13).foregroundStyle(palette.live)
                    }
                    Text(label)
                        .font(Theme.ui(14.5, .medium))
                        .tracking(-0.15)
                        .foregroundStyle(dim ? palette.tertiary : palette.ink)
                        .lineLimit(1)
                        .layoutPriority(handle == nil ? 0 : 1)
                    if let handle {
                        Text(verbatim: handle)
                            .font(Theme.ui(13))
                            .foregroundStyle(palette.tertiary)
                            .lineLimit(1)
                            .layoutPriority(1)
                            .padding(.leading, 7)
                    }
                    if let aside {
                        aside.padding(.leading, 8)
                    }
                }
                if let place {
                    HStack(spacing: 4) {
                        IconView(icon: Icons.folder, size: 11).foregroundStyle(palette.live)
                        Text(detail.map { "\(place) · \($0)" } ?? place)
                            .font(Theme.ui(12))
                            .foregroundStyle(palette.tertiary)
                            .lineLimit(1)
                    }
                } else if let detail = detailText ?? detail.map({ Text($0) }) {
                    detail
                        .font(Theme.ui(12))
                        .foregroundStyle(palette.tertiary)
                        .lineLimit(detailLines)
                }
                if let under = underText ?? under.map({ Text($0) }) {
                    under.font(Theme.ui(12)).foregroundStyle(palette.tertiary).lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if inlinePlace != nil || named != nil || lead != nil || End.self != EmptyView.self {
                HStack(spacing: 6) {
                    if let inlinePlace {
                        NaturalWidth(upTo: 92) { inlinePlace }
                    }
                    if let lead {
                        Text(verbatim: "@\(lead) ›")
                            .font(Theme.ui(11.5))
                            .foregroundStyle(palette.tertiary)
                            .lineLimit(1)
                    }
                    if let named {
                        NaturalWidth(upTo: 96) {
                            Text(named)
                                .font(Theme.ui(11.5))
                                .foregroundStyle(palette.tertiary)
                                .lineLimit(1)
                        }
                    }
                    end
                }
                .frame(minWidth: 20)
                .layoutPriority(inlinePlace == nil ? 0 : 1)
            }
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 5)
        .frame(minHeight: oneLine ? 36 : 48)
        .contentShape(Rectangle())
    }
}

extension Row where After == EmptyView {
    init(
        title: String? = nil, folder: Bool = false, name: String? = nil, lead: String? = nil,
        handle: String? = nil, aside: AnyView? = nil, detail: String? = nil,
        detailText: Text? = nil, place: String? = nil, inlinePlace: AnyView? = nil, under: String? = nil,
        underText: Text? = nil, dim: Bool = false,
        detailLines: Int = 1, onPress: (() -> Void)? = nil, onLongPress: (() -> Void)? = nil,
        @ViewBuilder mark: () -> Mark, @ViewBuilder end: () -> End
    ) {
        self.init(
            title: title, folder: folder, name: name, lead: lead, handle: handle, aside: aside,
            detail: detail, detailText: detailText, place: place, inlinePlace: inlinePlace,
            under: under,
            underText: underText, dim: dim,
            detailLines: detailLines, onPress: onPress, onLongPress: onLongPress, mark: mark, end: end,
            after: { EmptyView() })
    }
}

/// Its content at the width it wants, cut short only past `upTo`.
private struct NaturalWidth: Layout {
    let upTo: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let content = subviews.first else { return .zero }
        let wanted = content.sizeThatFits(.unspecified)
        return CGSize(width: min(wanted.width, upTo), height: wanted.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews.first?.place(at: bounds.origin, proposal: ProposedViewSize(bounds.size))
    }
}

/// A row lights the Mac's neutral pressed surface while a finger is on it.
struct RowPressStyle: ButtonStyle {
    @Environment(\.palette) private var palette
    var enabled = true

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .fill(configuration.isPressed && enabled ? palette.active : .clear)
            )
    }
}

/// A rule one screen pixel thick.
struct Hairline: View {
    @Environment(\.displayScale) private var scale
    let color: Color

    var body: some View {
        Rectangle().fill(color).frame(height: 1 / scale)
    }
}
