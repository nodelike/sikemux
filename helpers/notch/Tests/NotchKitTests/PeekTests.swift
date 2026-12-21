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

final class FrontmostAppCacheTests: XCTestCase {
    func testFallbackSeedsCacheAndIgnoresStaleAsyncResult() {
        var cache = FrontmostAppCache()
        let initialGeneration = cache.generation
        cache.applyFallback(101, generation: initialGeneration)
        XCTAssertEqual(cache.pid, 101)

        cache.invalidate()
        let staleGeneration = cache.generation
        cache.activate(202)
        cache.applyFallback(101, generation: staleGeneration)
        XCTAssertEqual(cache.pid, 202)
    }

    func testClearMatchesOnlyFrontmostAndRejectsInvalidPids() {
        var cache = FrontmostAppCache()
        cache.activate(303)
        let before = cache.generation

        cache.clear(ifMatching: 404)
        XCTAssertEqual(cache.pid, 303)
        XCTAssertEqual(cache.generation, before)

        cache.clear(ifMatching: 303)
        XCTAssertNil(cache.pid)
        XCTAssertNotEqual(cache.generation, before)

        cache.activate(-1)
        XCTAssertNil(cache.pid)
        cache.applyFallback(0, generation: cache.generation)
        XCTAssertNil(cache.pid)
    }
}

final class PanelsRebuildTests: XCTestCase {
    func testPanelFrameAlignsHalfPointNotchCenterToIntegralPoints() {
        let screen = CGRect(x: 0, y: 0, width: 1800, height: 1169)
        let geometry = NotchGeometry(notchWidth: 221, height: 38, centerX: 901.5)
        let frame = Panels.panelFrame(for: screen, geometry: geometry)
        XCTAssertEqual(frame, CGRect(x: 522, y: 0, width: Panels.width, height: 1169))
        XCTAssertEqual(frame, frame.integral)
    }

    func testRebuildGateDefersDuringSleepAndCoalescesOnWake() {
        var gate = RebuildGate()
        XCTAssertTrue(gate.requestRebuild())

        gate.noteScreensSleep(hadScheduledWork: false)
        XCTAssertTrue(gate.isSleeping)
        XCTAssertFalse(gate.requestRebuild())
        XCTAssertTrue(gate.pendingRebuild)
        XCTAssertEqual(gate.noteScreensWake(), RebuildGate.WakeResult(woke: true, needsRebuild: true))
        XCTAssertFalse(gate.isSleeping)
        XCTAssertFalse(gate.pendingRebuild)
        XCTAssertEqual(gate.noteScreensWake(), RebuildGate.WakeResult(woke: false, needsRebuild: false))

        gate.noteSystemSleep(hadScheduledWork: true)
        XCTAssertTrue(gate.pendingRebuild)
        XCTAssertEqual(gate.noteScreensWake(), RebuildGate.WakeResult(woke: false, needsRebuild: false))
        XCTAssertEqual(gate.noteSystemWake(), RebuildGate.WakeResult(woke: true, needsRebuild: true))
        XCTAssertFalse(gate.isSleeping)

        gate.noteScreensSleep(hadScheduledWork: false)
        gate.noteSystemSleep(hadScheduledWork: false)
        XCTAssertEqual(gate.noteSystemWake(), RebuildGate.WakeResult(woke: true, needsRebuild: false))
        XCTAssertFalse(gate.isSleeping)
    }
}
