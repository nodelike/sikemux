package com.nodelike.sikemux.widgets

import com.nodelike.sikemux.core.AccountUsage
import com.nodelike.sikemux.core.Usage
import com.nodelike.sikemux.core.UsageResetAt
import com.nodelike.sikemux.core.UsageWindow
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class LimitTest {
    private val now = 1_800_000_000_000L

    private fun account(
        label: String,
        used: Double,
        readAt: Long,
        signedIn: Boolean = true,
    ) = AccountUsage(
        launcher = "claude",
        provider = "claude",
        label = label,
        signedIn = signedIn,
        usage =
            Usage(
                provider = "claude",
                windows =
                    listOf(
                        UsageWindow(
                            label = "5h",
                            usedPercent = used,
                            resetsAt = UsageResetAt.Unix(now / 1_000 + 7_200),
                        ),
                    ),
            ),
        readAt = readAt,
    )

    @Test
    fun anAccountTwoHostsShareShowsOnceFromTheNewestReading() {
        val limits =
            Limit.of(
                listOf(listOf(account("Work", 40.0, readAt = 1)), listOf(account("Work", 55.0, readAt = 2))),
                now,
            )
        assertEquals(listOf(Limit("Work · 5h", 55.0, "2h")), limits)
    }

    @Test
    fun signedOutAccountsAreLeftOut() {
        assertTrue(Limit.of(listOf(listOf(account("Home", 10.0, readAt = 1, signedIn = false))), now).isEmpty())
    }

    @Test
    fun theBarWarnsFromEightyAndNeverOverfills() {
        val nearly = Limit("Work · 5h", 79.9, "")
        val over = Limit("Work · 5h", 130.4, "")
        assertFalse(nearly.warn)
        assertTrue(over.warn)
        assertEquals(100, over.share)
        assertEquals("130%", over.usedText)
    }

    @Test
    fun resetTimesReadEitherWay() {
        assertEquals(1_000L, Limit.resetsAtMs(UsageResetAt.Unix(1)))
        assertEquals(0L, Limit.resetsAtMs(UsageResetAt.Iso("1970-01-01T00:00:00Z")))
        assertEquals(null, Limit.resetsAtMs(UsageResetAt.Iso("soon")))
    }
}
