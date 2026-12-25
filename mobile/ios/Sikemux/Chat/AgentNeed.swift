import SwiftUI

/// What an agent needs done on its host before it can work there. Neither can be done from a phone.
enum AgentNeed {
    case signIn, install

    init?(_ launcher: LauncherInfo) {
        switch launcher.status {
        case "signedOut": self = .signIn
        case "missing": self = .install
        default: return nil
        }
    }

    var icon: IconDef {
        switch self {
        case .signIn: Icons.key
        case .install: Icons.download
        }
    }

    /// Beside an account in a list.
    var mark: String {
        switch self {
        case .signIn: String(localized: "Signed out")
        case .install: String(localized: "Not installed")
        }
    }

    func title(_ agent: String, on host: String) -> String {
        switch self {
        case .signIn: String(localized: "Sign in to \(agent) on \(host)")
        case .install: String(localized: "Install \(agent) on \(host)")
        }
    }
}

/// What a new chat waits for on its host, and the way round it.
struct AgentNeedNote: View {
    @Environment(\.palette) private var palette
    let need: AgentNeed
    let title: String
    let hint: String?

    var body: some View {
        VStack(spacing: 4) {
            HStack(spacing: 7) {
                IconView(icon: need.icon, size: 14).foregroundStyle(palette.tertiary)
                Text(title).font(Theme.ui(14, .medium)).foregroundStyle(palette.secondary)
            }
            if let hint { Text(hint).metaStyle(palette) }
        }
        .multilineTextAlignment(.center)
        .accessibilityElement(children: .combine)
    }
}
