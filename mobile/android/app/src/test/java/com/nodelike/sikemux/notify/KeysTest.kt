package com.nodelike.sikemux.notify

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNotEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test

class KeysTest {
    @Test
    fun readsBackTheEntryItStored() {
        assertEquals(
            Pair(4_294_967_295L, "AAEC+/=="),
            NotifyKeys.parseEntry(NotifyKeys.entry(4_294_967_295L, "AAEC+/==")),
        )
    }

    @Test
    fun ignoresAnEntryItDidNotWrite() {
        assertNull(NotifyKeys.parseEntry("no separator"))
        assertNull(NotifyKeys.parseEntry("seven:AAEC"))
        assertNull(NotifyKeys.parseEntry("7:"))
        assertNull(NotifyKeys.parseEntry(""))
    }

    @Test
    fun eachHostGetsAKeyOfItsOwn() {
        val first = NotifyKeys.made("host-a")
        val second = NotifyKeys.made("host-a")
        assertEquals(32, first.key.size)
        assertNotEquals(first.key.toList(), second.key.toList())
    }
}
