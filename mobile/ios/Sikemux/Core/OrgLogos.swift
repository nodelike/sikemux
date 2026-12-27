import SwiftUI
import UIKit

/// A company's logo, and whether a light theme needs a dark tile under it.
struct OrgLogo: Sendable {
    /// The ground a near-white logo stands on while the theme is light, as on the Mac.
    static let paleTile = Color(hex: "#17171c")

    let image: UIImage
    /// Mostly near-white over nothing, so a light theme's surface would swallow it.
    let isPale: Bool

    init?(data: Data) {
        guard let image = UIImage(data: data) else { return nil }
        self.image = image
        isPale = image.cgImage.map(Self.isPale) ?? false
    }

    /// The Mac's rule: over a twentieth as much clear as drawn, and over half of what is drawn near-white.
    private static func isPale(_ image: CGImage) -> Bool {
        let (width, height) = (image.width, image.height)
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        let drawn = pixels.withUnsafeMutableBytes { bytes in
            guard
                let context = CGContext(
                    data: bytes.baseAddress, width: width, height: height, bitsPerComponent: 8,
                    bytesPerRow: width * 4, space: CGColorSpaceCreateDeviceRGB(),
                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
            else { return false }
            context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
            return true
        }
        guard drawn else { return false }
        var (seen, white) = (0, 0)
        for at in stride(from: 0, to: pixels.count, by: 4) {
            let alpha = Int(pixels[at + 3])
            guard alpha > 127 else { continue }
            seen += 1
            if Int(min(pixels[at], pixels[at + 1], pixels[at + 2])) * 255 >= 200 * alpha { white += 1 }
        }
        return (width * height - seen) * 20 > seen && white * 2 > seen
    }
}

/// Org logos by the id the core names them with, fetched once from whichever host has them.
@MainActor @Observable
final class OrgLogos {
    static let shared = OrgLogos()

    private(set) var logos: [String: OrgLogo] = [:]
    @ObservationIgnored private var asked: Set<String> = []

    func want(_ logo: String) {
        guard !asked.contains(logo) else { return }
        asked.insert(logo)
        Task {
            if let image = await fetch(logo) {
                logos[logo] = image
            } else {
                asked.remove(logo)
            }
        }
    }

    private func fetch(_ logo: String) async -> OrgLogo? {
        for (_, connection) in Hub.shared.openConnections {
            guard let picture = try? await connection.call(PhoneCall.OrgLogo.self, OrgLogoParams(logo: logo)),
                let data = Data(base64Encoded: picture.data)
            else { continue }
            if let logo = await Task.detached(priority: .utility, operation: { OrgLogo(data: data) }).value {
                return logo
            }
        }
        return nil
    }
}
