import SwiftUI

/// The projects this phone may dictate to, each with its host when there are several.
struct DictateProjectList: View {
    @Environment(\.palette) private var palette
    let chosen: ResolvedDictationTarget?
    /// Offers no project in particular, under this name.
    var none: String?
    let onChoose: (ResolvedDictationTarget?) -> Void

    private static let rowHeight: CGFloat = 46
    private static let rowsInSight: CGFloat = 5.5

    var body: some View {
        let projects = DictationPlumbing.projects()
        let severalHosts = Set(projects.map(\.core)).count > 1
        let rows = CGFloat(projects.count + (none == nil ? 0 : 1))
        InsetCard {
            ScrollView {
                VStack(spacing: 0) {
                    if let none {
                        row(none, detail: nil, icon: Icons.clock, on: chosen == nil) { onChoose(nil) }
                    }
                    ForEach(Array(projects.enumerated()), id: \.element.id) { index, project in
                        if index > 0 || none != nil { InsetDivider(inset: 40) }
                        row(
                            project.projectName, detail: severalHosts ? project.hostName : nil, icon: Icons.folder,
                            on: chosen?.core == project.core && chosen?.projectId == project.projectId
                        ) { onChoose(project.resolved(as: .explicit)) }
                    }
                }
            }
            .scrollBounceBehavior(.basedOnSize)
            .frame(height: min(rows, Self.rowsInSight) * Self.rowHeight)
        }
    }

    private func row(
        _ name: String, detail: String?, icon: IconDef, on: Bool, action: @escaping () -> Void
    ) -> some View {
        Button {
            Haptics.select()
            action()
        } label: {
            HStack(spacing: 10) {
                IconView(icon: icon, size: 16).foregroundStyle(palette.live)
                Text(name).font(Theme.ui(14.5, .medium)).foregroundStyle(palette.ink).lineLimit(1)
                Spacer(minLength: 8)
                if let detail {
                    Text(detail).font(Theme.ui(12.5)).foregroundStyle(palette.tertiary).lineLimit(1)
                }
                if on { IconView(icon: Icons.check, size: 14).foregroundStyle(palette.ink) }
            }
            .padding(.horizontal, 14)
            .frame(height: Self.rowHeight)
            .contentShape(Rectangle())
        }
        .buttonStyle(ActiveFill(radius: 0))
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}
