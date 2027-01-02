import Foundation
import Observation
import SwiftUI

/// The stack of screens over Home.
@MainActor @Observable
final class Router {
    static let shared = Router()

    var path: [Route] = []
    /// The stack over Welcome, before anyone is signed in.
    var entry: [Route] = []
    /// Settings, over the whole stack of screens, in the look of the host it was opened from.
    var settingsShown = false
    private(set) var settingsLook = Palette.standard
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

    func openSettings(look: Palette) {
        settingsLook = look
        settingsShown = true
    }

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
        settingsShown = false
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
        settingsShown = false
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
