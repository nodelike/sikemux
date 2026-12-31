import Foundation
import Observation

/// Every screen the app opens, named as the Android app's routes are. Links and notifications name them by path:
/// `/device/<core>?tab=calls`, `/device/<core>/chat/<agent>`, `/device/<core>/new?project=…`.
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

    private static let cloudWebOrigins: Set<String> = [
        "https://app.sikemux.com",
        "https://sikemux.com",
        "https://www.sikemux.com",
        ServerId.cloudOrigin,
    ]

    /// The route a link names, from its path and query, without the scheme.
    init?(url: URL) {
        guard let parts = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return nil }
        let scheme = parts.scheme?.lowercased()
        let items = parts.queryItems ?? []
        var query: [String: String] = [:]
        for item in items { query[item.name] = item.value }

        if scheme == "http" { return nil }
        if scheme == "https" {
            guard parts.user == nil, parts.password == nil, let rawHost = parts.host, !rawHost.isEmpty else {
                return nil
            }
            let host = rawHost.contains(":") && !rawHost.hasPrefix("[") ? "[\(rawHost)]" : rawHost
            let originRaw = parts.port.map { "https://\(host):\($0)" } ?? "https://\(host)"
            guard let pageOrigin = ServerId.canonicalOrigin(originRaw) else { return nil }
            guard let explicitServer = Self.parseOptionalServerOrigin(items) else { return nil }
            let resolvedServer = explicitServer ?? (Self.cloudWebOrigins.contains(pageOrigin) ? nil : pageOrigin)
            let rawPath = parts.percentEncodedPath
            guard !rawPath.contains("//") else { return nil }
            let rawSegments = rawPath.split(separator: "/", omittingEmptySubsequences: true)
            let safeSegments = rawSegments.allSatisfy { segment in
                let lower = segment.lowercased()
                return lower != "." && lower != ".." && !lower.contains("%2f") && !lower.contains("%5c")
            }
            guard safeSegments else { return nil }
            let segments = url.pathComponents.filter { $0 != "/" }
            guard segments.count == rawSegments.count else { return nil }
            switch segments.first {
            case "host-sign-in" where segments.count == 1:
                let code = query["code"]?.trimmingCharacters(in: .whitespacesAndNewlines)
                self = .hostSignIn(code: code?.isEmpty == false ? code : nil, serverOrigin: resolvedServer)
            case "s" where segments.count == 2, "share" where segments.count == 2:
                let key = query["key"] ?? parts.fragment
                self = .share(id: segments[1], key: key, serverOrigin: resolvedServer)
            default:
                return nil
            }
            return
        }

        // `sikemux://device/x` puts the first word in the host.
        let words = ([url.host].compactMap { $0 } + url.pathComponents.filter { $0 != "/" })
        switch words.first {
        case "device":
            guard words.count >= 2 else { return nil }
            let core = words[1]
            switch words.count > 2 ? words[2] : nil {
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
            guard let serverOrigin = Self.parseOptionalServerOrigin(items) else { return nil }
            let code = query["code"]?.trimmingCharacters(in: .whitespacesAndNewlines)
            self = .hostSignIn(code: code?.isEmpty == false ? code : nil, serverOrigin: serverOrigin)
        case "delete-account": self = .deleteAccount
        case "share":
            guard words.count >= 2 else { return nil }
            // A shared chat's key rides in the link's fragment, which never reaches a server.
            guard let serverOrigin = Self.parseOptionalServerOrigin(items) else { return nil }
            self = .share(id: words[1], key: query["key"] ?? parts.fragment, serverOrigin: serverOrigin)
        case "servers": self = .servers
        case "sign-in", "signin": self = .signIn(email: query["email"])
        default: return nil
        }
    }

    /// Returns `.some(nil)` when absent, `.some(canonical)` when valid, or `nil` when malformed/conflicting.
    private static func parseOptionalServerOrigin(_ items: [URLQueryItem]) -> String?? {
        var found: String?
        for item in items where item.name == "server" {
            guard let raw = item.value?.trimmingCharacters(in: .whitespacesAndNewlines),
                !raw.isEmpty,
                let canonical = ServerId.canonicalOrigin(raw)
            else { return nil }
            if let existing = found, existing != canonical { return nil }
            found = canonical
        }
        guard let found else { return .some(nil) }
        return .some(cloudWebOrigins.contains(found) ? nil : found)
    }

    /// The screens a link to this one opens over; Home sits at the root underneath.
    var under: [Route] { [] }
}

/// The stack of screens over Home.
@MainActor @Observable
final class Router {
    static let shared = Router()

    var path: [Route] = []
    /// The stack over Welcome, before anyone is signed in.
    var entry: [Route] = []
    /// Links wait here while the app is locked, so one cannot open a chat or start anything behind the lock.
    var holding = false
    private var held: Route?
    private var heldDictate: DictateRequest?
    private var heldOrgJoin: OrgJoinLinkResult?

    /// Active inbound quick-dictation request from `sikemux://dictate`, App Intents, or ControlWidget.
    private(set) var pendingDictateRequest: DictateRequest?
    /// Incremented whenever a `PendingDictationDraft` is queued so an open chat consumes it immediately.
    private(set) var dictationDraftVersion: UInt64 = 0
    private var pendingDictationDraft: PendingDictationDraft?

    func push(_ route: Route) {
        path.append(route)
    }

    /// Takes the top screen's place, as starting a chat replaces the new-chat screen with the chat.
    func replace(_ route: Route) {
        if path.isEmpty { path = [route] } else { path[path.count - 1] = route }
    }

    func back() {
        if !path.isEmpty { path.removeLast() }
    }

    func root() {
        path = []
        entry = []
    }

    /// Opens what a link names over the devices list, unless the app is locked; it opens once it is not.
    func open(_ url: URL) {
        if let invite = ServerInviteLink.parse(url) {
            ServerRegistry.shared.onInvite(invite)
            return
        }
        if let dictate = Self.parseDictateURL(url) {
            openDictate(dictate)
            return
        }
        if let joinResult = OrgJoinLink.parse(url) {
            if holding {
                heldOrgJoin = joinResult
                return
            }
            ServerRegistry.shared.handleOrgJoin(joinResult)
            return
        }
        guard let route = Route(url: url) else { return }
        open(route)
    }

    /// Routes an inbound quick-dictation trigger through the biometric lock gate before surfacing it.
    func openDictate(core: String? = nil, project: String? = nil, source: String? = nil) {
        openDictate(DictateRequest(core: core, project: project, source: source))
    }

    func openDictate(_ request: DictateRequest) {
        if holding {
            heldDictate = request
            return
        }
        pendingDictateRequest = request
    }

    func consumeDictateRequest() -> DictateRequest? {
        let current = pendingDictateRequest
        pendingDictateRequest = nil
        return current
    }

    /// Hands off a dictated transcript to `@Chief`'s chat composer without ever auto-sending it.
    func handoffDictationDraft(core: String, agentId: String, project: String? = nil, text: String) {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        pendingDictationDraft = PendingDictationDraft(core: core, agentId: agentId, project: project, text: trimmed)
        dictationDraftVersion &+= 1
        let destination = Route.chat(core: core, agent: agentId)
        if path.last != destination {
            open(destination)
        }
    }

    func takeDictationDraft(core: String, agentId: String) -> PendingDictationDraft? {
        guard let draft = pendingDictationDraft, draft.core == core, draft.agentId == agentId else { return nil }
        pendingDictationDraft = nil
        return draft
    }

    private static func parseDictateURL(_ url: URL) -> DictateRequest? {
        let parts = URLComponents(url: url, resolvingAgainstBaseURL: false)
        let words = ([url.host].compactMap { $0 } + url.pathComponents.filter { $0 != "/" })
        guard words.first == "dictate" else { return nil }
        var query: [String: String] = [:]
        for item in parts?.queryItems ?? [] { query[item.name] = item.value }
        return DictateRequest(core: query["core"], project: query["project"], source: query["source"])
    }

    func open(_ route: Route) {
        if holding {
            held = route
            return
        }
        if case .signIn = route {
            entry = [route]
            // Home isn't there yet, and would open with this over it once the person is in.
            if Account.shared.state == .signedOut, !ServerRegistry.shared.hasSignedInServer { return }
        }
        path = route.under + [route]
    }

    func release() {
        holding = false
        if let held {
            self.held = nil
            open(held)
        }
        if let heldDictate {
            self.heldDictate = nil
            openDictate(heldDictate)
        }
        if let heldOrgJoin {
            self.heldOrgJoin = nil
            ServerRegistry.shared.handleOrgJoin(heldOrgJoin)
        }
    }
}
