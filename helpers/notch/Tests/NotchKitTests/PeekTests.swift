import os
import XCTest
@testable import NotchKit

/// The island once peeked "Needs you" with nothing beside it: a new item the person was needed
/// for had no row to draw, such as a linked host going out of reach or a snoozed agent's request.
final class PeekTests: XCTestCase {
    private func view(items: String) throws -> DeviceView {
        let json = """
        {
          "workspace": {"projects": [{"id": "p1", "name": "sikemux", "path": "/p1"}], "launchers": [], "palette": {}},
          "attentions": [], "faceStyle": {"motion": true},
          "inbox": {"working": 0, "remoteAgents": [], "agents": [
            {"agentId": "a1", "name": "Otter", "cli": "claude", "project": "p1", "projectName": "sikemux", "title": "Fix it", "titled": true, "turn": {"state": "needsYou", "since": 1}, "group": "blocked", "failed": false, "subagents": 0, "tasks": 0},
            {"agentId": "a2", "name": "Moss", "cli": "claude", "project": "p1", "projectName": "sikemux", "title": "Later", "titled": true, "snoozedUntil": 9999999999999, "turn": {"state": "needsYou", "since": 1}, "group": "blocked", "failed": false, "subagents": 0, "tasks": 0}
          ], "items": [\(items)]}
        }
        """
        return try JSONDecoder().decode(DeviceView.self, from: Data(json.utf8))
    }

    private func peek(_ items: String) throws -> NotchStore.Peek? {
        let view = try view(items: items)
        return NotchStore.peek(items: view.inbox.items, before: [:], entries: view.entries([]), calls: [], waited: [])
    }

    func testHostOutOfReachDoesNotPeek() throws {
        XCTAssertNil(try peek("""
            {"id": "host-alert:temple:away", "tier": "needs", "kind": "hostAlert", "heading": "temple", "what": "Out of reach", "at": 1, "host": "temple"}
            """))
    }

    func testSnoozedAgentsRequestDoesNotPeek() throws {
        XCTAssertNil(try peek("""
            {"id": "input:a2", "tier": "needs", "kind": "input", "heading": "Later", "agentId": "a2", "name": "Moss", "cli": "claude", "project": "p1", "what": "Waits for you to type", "at": 1}
            """))
    }

    func testListedAgentsRequestPeeks() throws {
        XCTAssertEqual(try peek("""
            {"id": "input:a1", "tier": "needs", "kind": "input", "heading": "Fix it", "agentId": "a1", "name": "Otter", "cli": "claude", "project": "p1", "what": "Waits for you to type", "at": 1}
            """), .ask("input:a1"))
    }
}

/// A new call's card folded within a second of peeking: the check for a pointer that left
/// unnoticed closed it before the person could read it.
final class CallPeekTests: XCTestCase {
    func testCallPeekOutlastsThePointerCheck() {
        let island = IslandModel(geometry: NotchGeometry(notchWidth: 180, height: 32, centerX: 700))
        island.peek(.call("c1"), for: 6)
        island.checkPointer()
        XCTAssertEqual(island.mode, .call("c1"))
    }

    func testOpenedCallStillFoldsOncePointerLeaves() {
        let island = IslandModel(geometry: NotchGeometry(notchWidth: 180, height: 32, centerX: 700))
        island.peek(.call("c1"), for: 6)
        island.pointer(entered: true, opensOnHover: false)
        island.checkPointer()
        XCTAssertEqual(island.mode, .closed)
    }

    func testParkingClosedIslandSkipsHiddenAndModeMutations() {
        let island = IslandModel(geometry: NotchGeometry(notchWidth: 180, height: 32, centerX: 700))
        let mutated = OSAllocatedUnfairLock(initialState: false)
        withObservationTracking {
            _ = island.hidden
            _ = island.mode
            _ = island.hovering
        } onChange: {
            mutated.withLock { $0 = true }
        }
        island.park()
        XCTAssertFalse(mutated.withLock { $0 })
        XCTAssertFalse(island.hidden)
        XCTAssertEqual(island.mode, .closed)
    }

    func testParkingOpenIslandFoldsWithoutFlippingHidden() {
        let island = IslandModel(geometry: NotchGeometry(notchWidth: 180, height: 32, centerX: 700))
        island.set(.open)
        island.hovering = true
        island.callsOpen = true
        let hiddenMutated = OSAllocatedUnfairLock(initialState: false)
        withObservationTracking {
            _ = island.hidden
        } onChange: {
            hiddenMutated.withLock { $0 = true }
        }
        island.park()
        XCTAssertFalse(hiddenMutated.withLock { $0 })
        XCTAssertFalse(island.hidden)
        XCTAssertEqual(island.mode, .closed)
        XCTAssertFalse(island.hovering)
        XCTAssertFalse(island.callsOpen)
    }
}
