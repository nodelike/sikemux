import SwiftUI
import XCTest
@testable import NotchKit

private func deviceView(agents: Int, title: String = "Fix it", state: String = "working", ask: Bool = false) throws -> DeviceView {
    let rows = (0..<agents).map { ix in
        """
        {"agentId": "a\(ix)", "name": "Otter\(ix)", "cli": "claude", "project": "p1", "projectName": "sikemux", "title": "\(title)", "titled": true,
         "turn": {"state": "\(ask && ix == 0 ? "needsYou" : state)", "since": 1}, "group": "working", "failed": false, "subagents": 0, "tasks": 0}
        """
    }
    let attention = #"{"id": "n1", "agentId": "a0", "choices": {"allowOnce": "yes", "reject": "no", "command": "ls"}}"#
    let item = #"{"id": "permission:a0:n1", "tier": "needs", "kind": "permission", "heading": "Fix it", "agentId": "a0", "name": "Otter0", "cli": "claude", "project": "p1", "what": "Needs your permission", "at": 1, "requestId": "n1"}"#
    let json = """
    {"workspace": {"projects": [{"id": "p1", "name": "sikemux", "path": "/p1"}], "launchers": [], "palette": {}},
     "attentions": [\(ask ? attention : "")], "faceStyle": {"motion": true},
     "inbox": {"working": 0, "remoteAgents": [], "agents": [\(rows.joined(separator: ","))], "items": [\(ask ? item : "")]}}
    """
    return try JSONDecoder().decode(DeviceView.self, from: Data(json.utf8))
}

/// The open list once built every row on each streamed update, which hung the island with many agents.
@MainActor
final class ListHeightTests: XCTestCase {
    private struct Host: View {
        let store: NotchStore
        let island: IslandModel
        @Namespace private var marks

        var body: some View { AgentList(store: store, island: island, marks: marks).environment(\.stillMarks, true) }
    }

    private func height(agents: Int, ask: Bool = false) throws -> CGFloat {
        let store = NotchStore(options: Options())
        store.apply(try deviceView(agents: agents, ask: ask))
        let island = IslandModel(geometry: NotchGeometry(notchWidth: 180, height: 32, centerX: 700))
        let host = NSHostingView(rootView: Host(store: store, island: island).frame(width: 618))
        return host.fittingSize.height
    }

    func testShortListsShrinkToTheirRows() throws {
        for agents in 1...9 { XCTAssertEqual(try height(agents: agents), CGFloat(agents) * 36, "\(agents) agents") }
    }

    func testLongListsStopAtTheRoom() throws {
        for agents in [10, 11, 64] { XCTAssertEqual(try height(agents: agents), 330, "\(agents) agents") }
    }

    func testAnAskCardCountsAtItsFullHeight() throws {
        let card = try height(agents: 1, ask: true)
        XCTAssertGreaterThan(card, 36)
        XCTAssertEqual(try height(agents: 4, ask: true), card + 3 * 36)
        XCTAssertEqual(try height(agents: 9, ask: true), 330)
    }
}

final class StandAlikeTests: XCTestCase {
    func testOnlyWordsChangingLeavesRowsStanding() throws {
        let shown = try deviceView(agents: 3).entries([])
        XCTAssertTrue(NotchStore.standAlike(try deviceView(agents: 3, title: "Fixed it").entries([]), shown))
        XCTAssertFalse(NotchStore.standAlike(try deviceView(agents: 4).entries([]), shown))
        XCTAssertFalse(NotchStore.standAlike(try deviceView(agents: 3, state: "failed").entries([]), shown))
        XCTAssertFalse(NotchStore.standAlike(try deviceView(agents: 3, ask: true).entries([]), shown))
    }

    func testOnlyWhatThePersonShouldSeeAtOnceIsUrgent() throws {
        let shown = try deviceView(agents: 3)
        XCTAssertFalse(try deviceView(agents: 3, title: "Fixed it").isUrgent(after: shown))
        XCTAssertTrue(try deviceView(agents: 2).isUrgent(after: shown))
        XCTAssertTrue(try deviceView(agents: 3, ask: true).isUrgent(after: shown))
    }
}

final class ViewThrottleTests: XCTestCase {
    private func run(_ seconds: TimeInterval) { RunLoop.main.run(until: Date().addingTimeInterval(seconds)) }

    func testStreamedViewsArriveOnceWithTheNewest() throws {
        var heard: [Int] = []
        let throttle = ViewThrottle(interval: 0.3) { heard.append($0.inbox.agents.count) }
        throttle.send(try deviceView(agents: 1), now: true)
        run(0.05)
        XCTAssertEqual(heard, [1])
        for agents in 2...6 { throttle.send(try deviceView(agents: agents), now: false) }
        run(0.05)
        XCTAssertEqual(heard, [1])
        run(0.5)
        XCTAssertEqual(heard, [1, 6])
    }

    func testAnUrgentViewSkipsTheWaitAndIsNotRepeated() throws {
        var heard: [Int] = []
        let throttle = ViewThrottle(interval: 0.3) { heard.append($0.inbox.agents.count) }
        throttle.send(try deviceView(agents: 1), now: true)
        run(0.05)
        throttle.send(try deviceView(agents: 2), now: false)
        throttle.send(try deviceView(agents: 3), now: true)
        run(0.05)
        XCTAssertEqual(heard, [1, 3])
        run(0.5)
        XCTAssertEqual(heard, [1, 3])
    }

    func testADroppedViewNeverArrives() throws {
        var heard = 0
        let throttle = ViewThrottle(interval: 0.1) { _ in heard += 1 }
        throttle.send(try deviceView(agents: 1), now: true)
        throttle.drop()
        run(0.3)
        XCTAssertEqual(heard, 0)
    }
}
