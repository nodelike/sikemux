package com.nodelike.sikemux.design

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class BuddyArtTest {
    @Test
    fun hashesMatchCoreAndCatalogue() {
        assertEquals(1_572_119_809u, BuddyArt.hash(""))
        assertEquals(2_235_314_236u, BuddyArt.hash("agent-1"))
        assertEquals(1_043_506_299u, BuddyArt.hash("0192f4a8-7c1e-7b3a-9d2e-5f6a7b8c9d0e"))
        assertEquals(4_157_272_692u, BuddyArt.hash("ünï-🙂"))
    }

    @Test
    fun resolvesGlowPackAndInflatesEveryState() {
        val face = BuddyArt.resolveFace("agent-1", "glow", "mixed")
        assertNotNull(face)
        assertEquals("glow", face!!.pack)
        for (state in BuddyState.entries) {
            val svg = BuddyArt.svg(face, state)
            assertNotNull(svg, "missing svg for state $state")
            assertTrue(svg!!.startsWith("<svg "))
        }
    }

    @Test
    fun inflatesAllPacksCleanly() {
        assertTrue(buddyPacks.any { it.id == "glow" })
        for (pack in buddyPacks) {
            val face = BuddyFace(pack.id, pack.shapes.first(), 0, "0 0 24 24")
            val svg = BuddyArt.svg(face, BuddyState.Idle)
            assertNotNull(svg, "pack ${pack.id} failed to inflate")
        }
    }
}
