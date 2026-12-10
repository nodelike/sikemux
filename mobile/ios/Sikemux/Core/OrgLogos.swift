import SwiftUI
import UIKit

/// Org logos by the id the core names them with, fetched once from whichever host has them.
@MainActor @Observable
final class OrgLogos {
    static let shared = OrgLogos()

    private(set) var logos: [String: UIImage] = [:]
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

    private func fetch(_ logo: String) async -> UIImage? {
        for (_, connection) in Hub.shared.openConnections {
            guard let picture = try? await connection.call(PhoneCall.OrgLogo.self, OrgLogoParams(logo: logo)),
                let data = Data(base64Encoded: picture.data)
            else { continue }
            if let image = await Task.detached(priority: .utility, operation: { UIImage(data: data) }).value {
                return image
            }
        }
        return nil
    }
}
