import Foundation

/// Every screen the app opens, named as the Android app's routes are. Links and notifications name them by path:
/// `/device/<core>?tab=calls`, `/device/<core>/chat/<agent>`, `/device/<core>/new?project=...`.
enum Route: Hashable {
    enum DeviceTab: String {
        case agents, recent, calls, artifacts
    }

    case device(core: String, tab: DeviceTab? = nil)
    case chat(core: String, agent: String)
    case terminal(core: String, session: UInt64, title: String)
    /// Every call waiting on the person, scrolled to call `call`.
    case call(core: String, call: String)
    case artifact(core: String, id: String, title: String? = nil)
    case newChat(core: String, project: String? = nil, launcher: String? = nil)
    case pairing(core: String)
    case hostSignIn(code: String? = nil, serverOrigin: String? = nil)
    case deleteAccount
    case share(id: String, key: String?, serverOrigin: String? = nil)
    case servers
    case signIn(email: String? = nil)

    /// The route a link names, from its path and query, without the scheme.
    init?(url: URL) {
        guard !DeepLinkValidation.hasControlChars(url.absoluteString),
            let parts = URLComponents(url: url, resolvingAgainstBaseURL: false),
            parts.user == nil,
            parts.password == nil,
            let scheme = parts.scheme?.lowercased()
        else { return nil }
        let items = parts.queryItems ?? []
        var query: [String: String] = [:]
        for item in items {
            if DeepLinkValidation.hasControlChars(item.name) { return nil }
            if let value = item.value {
                if DeepLinkValidation.hasControlChars(value) { return nil }
                query[item.name] = value
            }
        }
        if let fragment = parts.fragment, DeepLinkValidation.hasControlChars(fragment) { return nil }

        if scheme == "https" {
            guard let pageOrigin = DeepLinkValidation.extractHttpsOrigin(parts),
                let segments = DeepLinkValidation.safePathSegments(parts)
            else { return nil }
            let resolvedServer: String
            switch DeepLinkValidation.parseOptionalServerOrigin(items) {
            case .invalid: return nil
            case .valid(let explicit): resolvedServer = explicit
            case .absent: resolvedServer = pageOrigin
            }
            switch segments.first?.lowercased() {
            case "host-sign-in" where segments.count == 1:
                let normalizedCode: String?
                if let rawCode = query["code"] {
                    guard let valid = DeepLinkValidation.normalizeHostSignInCode(rawCode) else { return nil }
                    normalizedCode = valid
                } else {
                    normalizedCode = nil
                }
                self = .hostSignIn(code: normalizedCode, serverOrigin: resolvedServer)
            case "s" where segments.count == 2, "share" where segments.count == 2:
                guard DeepLinkValidation.isValidShareId(segments[1]) else { return nil }
                // HTTPS share keys ride strictly in the fragment so E2EE keys never hit servers via query params.
                let key = parts.fragment?.isEmpty == false ? parts.fragment : nil
                self = .share(id: segments[1], key: key, serverOrigin: resolvedServer)
            default:
                return nil
            }
            return
        }

        guard DeepLinkValidation.allowedCustomSchemes.contains(scheme),
            let rawHost = parts.host,
            !rawHost.isEmpty,
            !DeepLinkValidation.hasControlChars(rawHost),
            let pathSegments = DeepLinkValidation.safePathSegments(parts)
        else { return nil }
        // `sikemux://device/x` puts the first word in the host.
        let words = [rawHost] + pathSegments
        switch words.first?.lowercased() {
        case "device":
            guard words.count >= 2 else { return nil }
            let core = words[1]
            switch words.count > 2 ? words[2].lowercased() : nil {
            case nil: self = .device(core: core, tab: query["tab"].flatMap(DeviceTab.init))
            case "chat" where words.count > 3:
                self = .chat(core: core, agent: words[3])
            case "call" where words.count > 3:
                self = .call(core: core, call: words[3])
            case "artifact" where words.count > 3, "page" where words.count > 3:
                self = .artifact(core: core, id: words[3])
            case "new": self = .newChat(core: core, project: query["project"], launcher: query["launcher"])
            case "pairing": self = .pairing(core: core)
            default: return nil
            }
        case "host-sign-in":
            guard words.count == 1 else { return nil }
            let serverOrigin: String?
            switch DeepLinkValidation.parseOptionalServerOrigin(items) {
            case .invalid: return nil
            case .valid(let explicit): serverOrigin = explicit
            case .absent: serverOrigin = nil
            }
            let normalizedCode: String?
            if let rawCode = query["code"] {
                guard let valid = DeepLinkValidation.normalizeHostSignInCode(rawCode) else { return nil }
                normalizedCode = valid
            } else {
                normalizedCode = nil
            }
            self = .hostSignIn(code: normalizedCode, serverOrigin: serverOrigin)
        case "delete-account": self = .deleteAccount
        case "share":
            guard words.count == 2, DeepLinkValidation.isValidShareId(words[1]) else { return nil }
            // A shared chat's key rides in the link's fragment, which never reaches a server.
            let serverOrigin: String?
            switch DeepLinkValidation.parseOptionalServerOrigin(items) {
            case .invalid: return nil
            case .valid(let explicit): serverOrigin = explicit
            case .absent: serverOrigin = nil
            }
            let fragmentKey = parts.fragment?.isEmpty == false ? parts.fragment : nil
            let queryKey = query["key"]?.isEmpty == false ? query["key"] : nil
            self = .share(id: words[1], key: fragmentKey ?? queryKey, serverOrigin: serverOrigin)
        case "servers": self = .servers
        case "sign-in", "signin": self = .signIn(email: query["email"])
        default: return nil
        }
    }

    /// The screens a link to this one opens over; Home sits at the root underneath.
    var under: [Route] { [] }
}
