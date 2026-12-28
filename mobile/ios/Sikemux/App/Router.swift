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
    case hostSignIn
    case deleteAccount
    case share(id: String, key: String?, serverOrigin: String? = nil)
    case servers
    case signIn(email: String? = nil)

    /// The route a link names, from its path and query, without the scheme.
    init?(url: URL) {
        let parts = URLComponents(url: url, resolvingAgainstBaseURL: false)
        // `sikemux://device/x` puts the first word in the host.
        let words = ([url.host].compactMap { $0 } + url.pathComponents.filter { $0 != "/" })
        var query: [String: String] = [:]
        for item in parts?.queryItems ?? [] { query[item.name] = item.value }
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
        case "host-sign-in": self = .hostSignIn
        case "delete-account": self = .deleteAccount
        case "share":
            guard words.count >= 2 else { return nil }
            // A shared chat's key rides in the link's fragment, which never reaches a server.
            let serverOrigin = query["server"].flatMap { ServerId.canonicalOrigin($0) }
            self = .share(id: words[1], key: query["key"] ?? parts?.fragment, serverOrigin: serverOrigin)
        case "servers": self = .servers
        case "sign-in", "signin": self = .signIn(email: query["email"])
        default: return nil
        }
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
