package com.nodelike.sikemux.notify

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNotEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class NotifierTest {
    @Test
    fun aCardOnAChannelThisAppDoesNotMakeGoesToNeedsYou() {
        assertEquals(Notifier.FINISHED, Notifier.channel(Notifier.FINISHED))
        assertEquals(Notifier.PROBLEMS, Notifier.channel(Notifier.PROBLEMS))
        assertEquals(Notifier.NEEDS_YOU, Notifier.channel("reminders"))
        assertEquals(Notifier.NEEDS_YOU, Notifier.channel(null))
    }

    @Test
    fun eachCardsAnswersAreTheirOwnIntents() {
        val allow = CardActions.answerData("card-1", "allow")
        assertNotEquals(allow, CardActions.answerData("card-1", "reject"))
        assertNotEquals(allow, CardActions.answerData("card-2", "allow"))
        assertNotEquals(CardActions.answerData("a/b", "c"), CardActions.answerData("a", "b/c"))
        assertEquals(allow, CardActions.answerData("card-1", "allow"))
    }

    @Test
    fun shortChipTextStaysUnderAndroidSixteenLimit() {
        listOf(
            LiveAgents.formatShortText(needed = 1, working = 0),
            LiveAgents.formatShortText(needed = 10, working = 2),
            LiveAgents.formatShortText(needed = 120, working = 0),
            LiveAgents.formatShortText(needed = 0, working = 1),
            LiveAgents.formatShortText(needed = 0, working = 12),
            LiveAgents.formatShortText(needed = 0, working = 120),
        ).forEach { chip ->
            assertTrue(chip.length < 7, "expected < 7 chars for status chip, got '$chip'")
        }
    }
}
