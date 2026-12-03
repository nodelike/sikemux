package com.nodelike.sikemux.lock

import com.nodelike.sikemux.core.KeyValueVault
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertInstanceOf
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class LockStoreTest {
    private class MemoryVault : KeyValueVault {
        private val map = HashMap<String, String>()

        override fun read(key: String): String? = map[key]

        override fun write(
            key: String,
            value: String,
        ) {
            map[key] = value
        }

        override fun delete(key: String) {
            map.remove(key)
        }
    }

    @Test
    fun `grace period keeps app unlocked on brief switch and locks after timeout`() {
        val vault = MemoryVault()
        var now = 10_000L
        val store = LockStore(vault = vault, gracePeriodMs = 60_000L, clockMs = { now })

        store.followSignedIn(accountSignedIn = true)
        assertEquals(LockPhase.Open, store.state.value.phase)

        store.setEnabled(true)
        assertTrue(store.state.value.on)

        store.onAppBackground()
        assertEquals(LockPhase.Covered, store.state.value.phase)

        now += 30_000L
        val shouldPromptBrief = store.onAppForeground()
        assertFalse(shouldPromptBrief)
        assertEquals(LockPhase.Open, store.state.value.phase)

        store.onAppBackground()
        assertEquals(LockPhase.Covered, store.state.value.phase)

        now += 60_000L
        val shouldPromptExpired = store.onAppForeground()
        assertTrue(shouldPromptExpired)
        assertEquals(LockPhase.Locked, store.state.value.phase)
    }

    @Test
    fun `passcode hashing verifies valid code and locks out after five failed attempts`() {
        val vault = MemoryVault()
        var now = 100_000L
        val store = LockStore(vault = vault, gracePeriodMs = 1_000L, clockMs = { now })

        store.followSignedIn(accountSignedIn = true)
        store.setEnabled(true)
        store.setPasscode("246810")
        assertTrue(store.state.value.hasPasscode)

        store.onAppBackground()
        now += 2_000L
        store.onAppForeground()
        assertEquals(LockPhase.Locked, store.state.value.phase)

        for (attempt in 1..4) {
            val result = store.verifyPasscode("000000")
            val invalid = assertInstanceOf(PasscodeVerifyResult.Invalid::class.java, result)
            assertEquals(5 - attempt, invalid.remainingBeforeLockout)
        }

        val fifth = store.verifyPasscode("000000")
        val lockedOut = assertInstanceOf(PasscodeVerifyResult.LockedOut::class.java, fifth)
        assertEquals(LockStore.BASE_LOCKOUT_MS, lockedOut.retryAfterMs)

        val blockedEvenWithRightCode = store.verifyPasscode("246810")
        assertInstanceOf(PasscodeVerifyResult.LockedOut::class.java, blockedEvenWithRightCode)

        now += LockStore.BASE_LOCKOUT_MS + 1L
        val unlocked = store.verifyPasscode("246810")
        assertEquals(PasscodeVerifyResult.Unlocked, unlocked)
        assertEquals(LockPhase.Open, store.state.value.phase)
        assertEquals(0, store.state.value.failedAttempts)
    }

    @Test
    fun `cold launch with lock enabled stays locked when signed in and opens when signed out`() {
        val vault = MemoryVault().apply { write("sikemux.lock", "on") }

        val signedInStore = LockStore(vault = vault)
        signedInStore.followSignedIn(accountSignedIn = true)
        assertEquals(LockPhase.Locked, signedInStore.state.value.phase)

        val signedOutStore = LockStore(vault = vault)
        signedOutStore.followSignedIn(accountSignedIn = false)
        assertEquals(LockPhase.Open, signedOutStore.state.value.phase)
    }
}
