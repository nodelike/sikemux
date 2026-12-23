import Foundation
import SikemuxCore

extension ChatDetail {
    static let choices: [ChatDetail] = [.quiet, .compact, .full]

    var normalized: ChatDetail {
        switch self {
        case .quiet, .compact, .full: self
        case .unknown: .quiet
        }
    }

    static func parse(_ raw: String?) -> ChatDetail {
        switch raw {
        case "quiet": .quiet
        case "compact": .compact
        case "full": .full
        default: .quiet
        }
    }

    var label: String {
        switch normalized {
        case .quiet: String(localized: "Quiet")
        case .compact: String(localized: "Compact")
        case .full: String(localized: "Full")
        case .unknown: String(localized: "Quiet")
        }
    }

    var caption: String {
        switch normalized {
        case .quiet: String(localized: "Replies and cards only. Work tucks into one quiet line.")
        case .compact: String(localized: "Thinking, tools, and system notes each fold to one line.")
        case .full: String(localized: "Show thinking, tool runs, and system messages open inline.")
        case .unknown: String(localized: "Replies and cards only. Work tucks into one quiet line.")
        }
    }
}

/// How much work a chat transcript shows inline, persisted locally and synced with connected cores when supported.
@MainActor @Observable
final class ChatDetailStore {
    static let shared = ChatDetailStore()

    private static let storageKey = "sikemux.chatDetail"

    private(set) var detail: ChatDetail

    private init() {
        detail = ChatDetail.parse(UserDefaults.standard.string(forKey: Self.storageKey))
    }

    func set(_ next: ChatDetail) {
        let clean = next.normalized
        guard clean != detail else { return }
        detail = clean
        UserDefaults.standard.set(clean.rawValue, forKey: Self.storageKey)
        let payload = #"{"key":"chatDetail","value":"\#(clean.rawValue)"}"#
        for device in Hub.shared.devices where device.access == .full {
            guard let connection = Hub.shared.live(device.core).connection, connection.isOpen() else { continue }
            Task { _ = try? await connection.call(method: "setPreference", paramsJson: payload) }
        }
    }

    /// Reads only `chatDetail` defensively from a host's preferences JSON so older cores remain compatible.
    func sync(from connection: Connection) {
        Task {
            guard let json = try? await connection.call(method: "preferences", paramsJson: "{}"),
                let pref = try? JSONDecoder().decode(ChatDetailPref.self, from: Data(json.utf8)),
                let raw = pref.chatDetail
            else { return }
            let resolved = ChatDetail.parse(raw)
            if resolved != detail {
                detail = resolved
                UserDefaults.standard.set(resolved.rawValue, forKey: Self.storageKey)
            }
        }
    }
}

private struct ChatDetailPref: Decodable {
    let chatDetail: String?
}
