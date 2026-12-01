package com.nodelike.sikemux.core

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test

class NewChatHostPrefsTest {
    @Test
    fun selectedFilterWinsOverLastUsedAndOnline() {
        val hosts =
            listOf(
                NewChatHostCandidate(core = "host-a", fullAccess = true, online = true),
                NewChatHostCandidate(core = "host-b", fullAccess = true, online = false),
            )

        assertEquals(
            "host-b",
            resolveDefaultNewChatCore(
                selectedCore = "host-b",
                lastUsedCore = "host-a",
                hosts = hosts,
            ),
        )
    }

    @Test
    fun lastUsedOnlineHostWinsOverFirstOnlineHost() {
        val hosts =
            listOf(
                NewChatHostCandidate(core = "host-a", fullAccess = true, online = true),
                NewChatHostCandidate(core = "host-b", fullAccess = true, online = true),
            )

        assertEquals(
            "host-b",
            resolveDefaultNewChatCore(
                selectedCore = null,
                lastUsedCore = "host-b",
                hosts = hosts,
            ),
        )
    }

    @Test
    fun offlineLastUsedFallsBackToFirstOnlineFullAccessHost() {
        val hosts =
            listOf(
                NewChatHostCandidate(core = "watch-only", fullAccess = false, online = true),
                NewChatHostCandidate(core = "host-last", fullAccess = true, online = false),
                NewChatHostCandidate(core = "host-live", fullAccess = true, online = true),
            )

        assertEquals(
            "host-live",
            resolveDefaultNewChatCore(
                selectedCore = null,
                lastUsedCore = "host-last",
                hosts = hosts,
            ),
        )
    }

    @Test
    fun allOfflineFallsBackToFirstPairedFullAccessHost() {
        val hosts =
            listOf(
                NewChatHostCandidate(core = "watch-only", fullAccess = false, online = false),
                NewChatHostCandidate(core = "host-first", fullAccess = true, online = false),
                NewChatHostCandidate(core = "host-second", fullAccess = true, online = false),
            )

        assertEquals(
            "host-first",
            resolveDefaultNewChatCore(
                selectedCore = null,
                lastUsedCore = "host-second",
                hosts = hosts,
            ),
        )
    }

    @Test
    fun returnsNullWhenNoFullAccessHostsExist() {
        val hosts =
            listOf(
                NewChatHostCandidate(core = "watch-only", fullAccess = false, online = true),
            )

        assertNull(resolveDefaultNewChatCore(selectedCore = null, lastUsedCore = "watch-only", hosts = hosts))
        assertNull(resolveDefaultNewChatCore(selectedCore = null, lastUsedCore = null, hosts = emptyList()))
    }
}
