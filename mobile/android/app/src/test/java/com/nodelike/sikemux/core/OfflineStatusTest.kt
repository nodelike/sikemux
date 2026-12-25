package com.nodelike.sikemux.core

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class OfflineStatusTest {
    @Test
    fun `summarizeHostStatus distinguishes phone offline from host offline`() {
        val offline = HostSnapshot(core = "core-1", phase = HostPhase.Offline("Can't reach this host."))
        assertEquals("Asleep or offline", summarizeHostStatus(offline, phoneOffline = false).line)
        assertEquals("Phone offline", summarizeHostStatus(offline, phoneOffline = true).line)

        val connecting = HostSnapshot(core = "core-1", phase = HostPhase.Connecting())
        assertEquals("Connecting…", summarizeHostStatus(connecting, phoneOffline = false).line)
        assertEquals("Phone offline", summarizeHostStatus(connecting, phoneOffline = true).line)

        val unpaired =
            HostSnapshot(
                core = "core-1",
                phase = HostPhase.Offline("Unpaired", blocked = HostBlocked.Unpaired),
            )
        assertEquals("No longer knows this phone", summarizeHostStatus(unpaired, phoneOffline = true).line)
    }

    @Test
    fun `problemOf hides raw transport dumps behind plain English copy`() {
        val raw =
            HostCallError.Transport(
                "error sending request for url (https://relay.sikemux.com/v1/dial): dns error",
            )
        assertEquals("Can't reach this host.", problemOf(raw))

        val refused = HostCallError.Refused("chat.prompt", "That chat is closed.", null)
        assertEquals("That chat is closed.", problemOf(refused))
    }
}
