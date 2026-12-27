import SwiftUI
import UIKit

/// Logos by address, read once and kept, so a list does not blink as its rows come and go.
@MainActor @Observable
final class LogoPictures {
    static let shared = LogoPictures()

    private(set) var pictures: [String: OrgLogo] = [:]
    @ObservationIgnored private var asked: Set<String> = []

    func want(_ address: String) {
        guard !asked.contains(address), let url = URL(string: address), url.scheme == "https" || url.scheme == "data"
        else { return }
        asked.insert(address)
        Task {
            let data = try? await URLSession.shared.data(from: url).0
            let image = await Task.detached(priority: .utility) { data.flatMap(OrgLogo.init(data:)) }.value
            if let image { pictures[address] = image } else { asked.remove(address) }
        }
    }
}

/// A company's logo on a rounded tile, or the first letter of its name when it has none.
struct LogoTile: View {
    @Environment(\.palette) private var palette
    let name: String
    /// An `https:` or `data:` address.
    var address: String?
    /// Already read, as org logos are.
    var logo: OrgLogo?
    /// Draws Sikemux's own mark instead.
    var isSikemux = false
    var size: CGFloat = 40

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
        let picture = isSikemux ? nil : logo ?? address.flatMap { LogoPictures.shared.pictures[$0] }
        ZStack {
            shape.fill(picture?.isPale == true && palette.isLight ? OrgLogo.paleTile : palette.raised)
            if isSikemux {
                IconView(icon: Icons.logo, size: size * 0.86).foregroundStyle(palette.accent)
            } else if let picture {
                Image(uiImage: picture.image).resizable().scaledToFill()
            } else {
                Text(verbatim: name.first.map { String($0).uppercased() } ?? "")
                    .font(Theme.ui(size * 0.42, .semibold))
                    .foregroundStyle(palette.ink)
            }
        }
        .frame(width: size, height: size)
        .clipShape(shape)
        .overlay(shape.strokeBorder(size > 48 ? palette.borderStrong : palette.border, lineWidth: 1))
        .onChange(of: address, initial: true) { _, now in
            if let now { LogoPictures.shared.want(now) }
        }
        .accessibilityHidden(true)
    }

    private var radius: CGFloat {
        size > 60 ? 18 : size >= 48 ? 13 : size >= 32 ? 10 : size >= 20 ? 6 : 4
    }
}

/// A logo with a name and a line beside it, at the top of a sheet about one server.
struct LogoHeading<Tile: View>: View {
    @Environment(\.palette) private var palette
    let title: String
    let detail: String
    var mono = false
    @ViewBuilder var tile: Tile

    var body: some View {
        HStack(spacing: 13) {
            tile
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: title)
                    .font(Theme.ui(18, .semibold))
                    .tracking(-0.3)
                    .foregroundStyle(palette.ink)
                    .accessibilityAddTraits(.isHeader)
                Text(verbatim: detail)
                    .font(mono ? Theme.mono(12) : Theme.ui(14))
                    .foregroundStyle(mono ? palette.tertiary : palette.secondary)
            }
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, 2)
        .padding(.vertical, 4)
        .accessibilityElement(children: .combine)
    }
}
