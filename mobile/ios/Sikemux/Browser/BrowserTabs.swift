import Foundation
import Observation
import SikemuxCore
import UIKit

/// The browser tabs an agent has open on its host, as the host's window lists them.
@MainActor @Observable
final class BrowserTabsWatch {
    private(set) var tabs: [BrowserTabSummary] = []
    private(set) var activeTabId: String?
    /// The host answers for its tabs; an older host only streams the agent's front tab.
    private(set) var listed = false
    private(set) var canClose = true

    let core: String
    let agentId: String

    init(core: String, agentId: String) {
        self.core = core
        self.agentId = agentId
    }

    /// Keeps the list fresh while the caller's task runs.
    func follow(every interval: Duration = .seconds(4)) async {
        while !Task.isCancelled {
            await refresh()
            try? await Task.sleep(for: interval)
        }
    }

    func refresh() async {
        guard let connection = Hub.shared.live(core).connection else { return }
        do {
            let list = try await connection.call(PhoneCall.BrowserTabs.self, BrowserTabsParams(agentId: agentId))
            tabs = list.tabs
            activeTabId = list.activeTabId
            listed = true
        } catch {
            if isUnsupportedHostCall(error) { listed = false }
        }
    }

    func newTab() async throws -> String {
        guard let connection = Hub.shared.live(core).connection else { throw ChatProblem(CallWords.notConnected) }
        let opened = try await connection.call(
            PhoneCall.BrowserNewTab.self, BrowserNewTabParams(agentId: agentId, url: nil))
        await refresh()
        return opened.tabId
    }

    func close(_ tabId: String) async {
        guard let connection = Hub.shared.live(core).connection else { return }
        tabs.removeAll { $0.id == tabId }
        do {
            _ = try await connection.call(
                PhoneCall.BrowserCloseTab.self, BrowserCloseTabParams(agentId: agentId, tabId: tabId))
        } catch {
            if isUnsupportedHostCall(error) { canClose = false }
        }
        BrowserThumbs.shared.forget(core: core, tabId: tabId)
        await refresh()
    }
}

/// The last frame streamed from each tab, so the tab grid shows tabs already looked at without streaming them again.
@MainActor
final class BrowserThumbs {
    static let shared = BrowserThumbs()
    private var frames: [String: UIImage] = [:]
    private var icons: [String: UIImage] = [:]

    func keep(_ image: UIImage, core: String, tabId: String) { frames["\(core)|\(tabId)"] = image }
    func frame(core: String, tabId: String) -> UIImage? { frames["\(core)|\(tabId)"] }
    func forget(core: String, tabId: String) { frames["\(core)|\(tabId)"] = nil }

    /// A tab's favicon, which the host sends as a `data:` address.
    func icon(_ address: String?) -> UIImage? {
        guard let address, let comma = address.firstIndex(of: ",") else { return nil }
        if let known = icons[address] { return known }
        guard address[..<comma].hasSuffix(";base64"),
            let data = Data(base64Encoded: String(address[address.index(after: comma)...])),
            let image = UIImage(data: data)
        else { return nil }
        icons[address] = image
        return image
    }
}

extension BrowserTabSummary {
    var shownTitle: String { title.isEmpty ? domain : title }
    var domain: String { URL(string: url)?.host() ?? url }
}
