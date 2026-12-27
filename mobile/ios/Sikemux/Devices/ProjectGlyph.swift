import SwiftUI

struct ProjectGlyph: View {
    @Environment(\.palette) private var palette
    let org: ProjectOrg?
    let size: CGFloat

    var body: some View {
        if let shared = org?.org {
            let hue = Self.orgHue(shared.id)
            let letter = String(shared.name.prefix(1)).uppercased()
            let logo = shared.logo.flatMap { OrgLogos.shared.logos[$0] }
            Group {
                if let logo {
                    Image(uiImage: logo.image)
                        .resizable()
                        .scaledToFill()
                        .accessibilityLabel(shared.name)
                } else {
                    Text(letter)
                        .accessibilityLabel(shared.name)
                        .font(Theme.ui(size * 0.54, .semibold))
                        .foregroundStyle(
                            Self.hslColor(hue: hue, saturation: 0.6, lightness: palette.isLight ? 0.34 : 0.68, alpha: 1)
                        )
                }
            }
            .frame(width: size, height: size)
            .background(ground(under: logo, hue: hue))
            .clipShape(RoundedRectangle(cornerRadius: 4, style: .continuous))
            .task(id: shared.logo) {
                if let wanted = shared.logo, !wanted.isEmpty { OrgLogos.shared.want(wanted) }
            }
            .opacity(faded)
        } else {
            IconView(icon: Icons.folder, size: size)
                .foregroundStyle(palette.live)
                .opacity(faded)
        }
    }

    private func ground(under logo: OrgLogo?, hue: Double) -> Color {
        guard let logo else { return Self.hslColor(hue: hue, saturation: 0.5, lightness: 0.5, alpha: 0.2) }
        return logo.isPale && palette.isLight ? OrgLogo.paleTile : .clear
    }

    private var faded: Double { org?.access.isOver == true ? 0.45 : 1 }

    private static func orgHue(_ key: String) -> Double {
        var hash: UInt32 = 0
        for scalar in key.unicodeScalars {
            hash = hash &* 31 &+ scalar.value
        }
        return Double(hash % 360) / 360.0
    }

    private static func hslColor(hue: Double, saturation: Double, lightness: Double, alpha: Double) -> Color {
        let c = (1 - abs(2 * lightness - 1)) * saturation
        let x = c * (1 - abs((hue * 6).truncatingRemainder(dividingBy: 2) - 1))
        let m = lightness - c / 2
        let (r, g, b): (Double, Double, Double) =
            switch hue * 6 {
            case 0..<1: (c, x, 0)
            case 1..<2: (x, c, 0)
            case 2..<3: (0, c, x)
            case 3..<4: (0, x, c)
            case 4..<5: (x, 0, c)
            default: (c, 0, x)
            }
        return Color(red: r + m, green: g + m, blue: b + m, opacity: alpha)
    }
}

/// Fills `size` with an org's mark; a line icon weighs more, so it draws a little smaller.
struct PlaceGlyph: View {
    @Environment(\.palette) private var palette
    let mark: PlaceMark
    let size: CGFloat

    var body: some View {
        Group {
            switch mark {
            case .org(let org): ProjectGlyph(org: org, size: size)
            case .icon(let name):
                IconView(icon: Icons.ofSpace(name), size: size - 2).foregroundStyle(palette.secondary)
            case .folder: ProjectGlyph(org: nil, size: size - 1)
            }
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

/// Where an agent works, small and quiet beside its name; a long name gives way.
struct PlaceLabel: View {
    let place: ProjectPlace
    let font: Font
    let color: Color
    var glyph: CGFloat = 14
    var gap: CGFloat = 5

    var body: some View {
        HStack(spacing: gap) {
            PlaceGlyph(mark: place.mark, size: glyph)
            Text(verbatim: place.name).font(font).foregroundStyle(color).lineLimit(1)
        }
        .accessibilityElement(children: .combine)
    }
}

extension ProjectPlace {
    /// The place as an agent's row carries it at its end.
    @MainActor var rowTag: AnyView { AnyView(PlaceRowTag(place: self)) }
}

private struct PlaceRowTag: View {
    @Environment(\.palette) private var palette
    let place: ProjectPlace

    var body: some View {
        PlaceLabel(place: place, font: Theme.ui(11.5), color: palette.inkFaint, glyph: 13, gap: 4)
    }
}

extension Icons {
    /// A Space's icon by the name the core gives it, which is the Mac's file name for it.
    static func ofSpace(_ name: String?) -> IconDef {
        guard let name, !name.isEmpty else { return folder }
        return named(name) ?? named("Icon\(name.prefix(1).uppercased())\(name.dropFirst())") ?? folder
    }
}
