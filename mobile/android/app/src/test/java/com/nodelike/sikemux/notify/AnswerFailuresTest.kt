package com.nodelike.sikemux.notify

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class AnswerFailuresTest {
    @Test
    fun aFailedAnswerIsStillThereAfterTheAppRestarts() {
        val prefs = MemoryPrefs()
        AnswerFailures(prefs).record("host-a", "call-1", "Couldn't reach Desk")
        val again = AnswerFailures(prefs)
        assertEquals("Couldn't reach Desk", again.problem("host-a", "call-1"))
        assertNull(again.problem("host-b", "call-1"))
    }

    @Test
    fun anAnswerThatLaterGoesThroughClearsTheFailure() {
        val failures = AnswerFailures(MemoryPrefs())
        failures.record("host-a", "call-1", "Couldn't reach Desk")
        failures.record("host-a", "call-2", "Couldn't reach Desk")
        failures.clear("host-a", "call-1")
        assertNull(failures.problem("host-a", "call-1"))
        assertEquals(setOf(AnswerFailures.key("host-a", "call-2")), failures.failures.value.keys)
    }

    @Test
    fun theSendingCardOutlivesTheAnswersOwnTimeout() {
        assertTrue(Notifier.SENDING_MS > AnswerWorker.TIMEOUT_MS)
    }
}
