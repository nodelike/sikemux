package com.nodelike.sikemux.auth

import com.nodelike.sikemux.core.RevokeReason
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.time.Instant

class LiveMessagesTest {
    private val now = Instant.parse("2026-11-30T12:00:00Z").toEpochMilli()
    private val own = "own-key"

    private fun event(
        id: Long,
        type: AccountEventType,
        key: String? = null,
        role: DeviceRole? = null,
        at: String = "2026-11-30T11:59:00Z",
        reason: RevokeReason? = null,
    ) = AccountEvent(id, type, at, key, role, reason)

    @Test
    fun eventsAtOrBelowTheMarkAreNotReadTwice() {
        val news =
            readLiveEvents(listOf(event(4, AccountEventType.StashAdded)), mark = 4, ownKey = own, nowMillis = now)
        assertFalse(news.stashChanged)
        assertEquals(4, news.mark)
    }

    @Test
    fun theMarkMovesToTheNewestEventWhateverTheOrder() {
        val events = listOf(event(9, AccountEventType.StashSeen), event(7, AccountEventType.StashAdded))
        assertEquals(9, readLiveEvents(events, mark = 0, ownKey = own, nowMillis = now).mark)
    }

    @Test
    fun thisPhoneRemovedStopsReadingWhatFollows() {
        val events =
            listOf(
                event(1, AccountEventType.DeviceRevoked, key = own),
                event(2, AccountEventType.StashAdded),
            )
        val news = readLiveEvents(events, mark = 0, ownKey = own, nowMillis = now)
        assertEquals(RevokeReason.REMOVED, news.gone)
        assertFalse(news.stashChanged)
        assertEquals(1, news.mark)
    }

    @Test
    fun anotherDeviceRemovedIsNotThisPhoneGone() {
        val news =
            readLiveEvents(
                listOf(event(1, AccountEventType.DeviceRevoked, key = "other", role = DeviceRole.Host)),
                mark = 0,
                ownKey = own,
                nowMillis = now,
            )
        assertNull(news.gone)
        assertTrue(news.hostsChanged)
    }

    @Test
    fun onlyRecentlyAddedOtherDevicesAreAnnounced() {
        val events =
            listOf(
                event(1, AccountEventType.DeviceAdded, key = "fresh"),
                event(2, AccountEventType.DeviceAdded, key = "old", at = "2026-11-30T10:00:00Z"),
                event(3, AccountEventType.DeviceAdded, key = own),
            )
        assertEquals(listOf("fresh"), readLiveEvents(events, mark = 0, ownKey = own, nowMillis = now).added)
    }

    @Test
    fun unreadableOrUnknownMessagesAreIgnored() {
        assertEquals(LiveServerMessage.Unknown, parseLiveServerMessage("not json"))
        assertEquals(LiveServerMessage.Unknown, parseLiveServerMessage("""{"type":"something-new"}"""))
        assertEquals(LiveServerMessage.Unknown, parseLiveServerMessage("""{"type":"challenge"}"""))
    }

    @Test
    fun unknownEventTypesStillParse() {
        val message = parseLiveServerMessage("""{"type":"events","events":[{"id":3,"type":"later.thing","at":"x"}]}""")
        assertEquals(AccountEventType.Unknown, (message as LiveServerMessage.Events).value.events.single().type)
    }

    @Test
    fun retriesBackOffWithinACeilingOfAMinute() {
        for (attempt in 0..12) {
            val ceiling = minOf(60_000L, 1_000L shl attempt)
            assertTrue(retryDelayMillis(attempt, 0.0) >= ceiling / 2)
            assertTrue(retryDelayMillis(attempt, 1.0) <= ceiling)
        }
    }
}
