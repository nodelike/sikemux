package com.nodelike.sikemux.core

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNotEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.io.File
import java.nio.file.Files

class DeviceIdentityStoreTest {
    private class MemoryVault : KeyValueVault {
        private val entries = mutableMapOf<String, String>()

        override fun read(key: String): String? = entries[key]

        override fun write(
            key: String,
            value: String,
        ) {
            entries[key] = value
        }

        override fun delete(key: String) {
            entries.remove(key)
        }
    }

    @Test
    fun prefersFriendlyAndroidNameOverRawModelCode() {
        assertEquals(
            "Xiaomi 17 Pro",
            chooseAndroidDeviceName(
                candidates = listOf("Xiaomi 17 Pro", "25098PN5AC"),
                manufacturer = "Xiaomi",
                model = "25098PN5AC",
            ),
        )
        assertEquals(
            "Xiaomi 17 Pro",
            chooseAndroidDeviceName(
                candidates = listOf("25098PN5AC", "Xiaomi 17 Pro"),
                manufacturer = "Xiaomi",
                model = "25098PN5AC",
            ),
        )
        assertEquals(
            "Pixel 9 Pro",
            chooseAndroidDeviceName(
                candidates = listOf("Pixel 9 Pro"),
                manufacturer = "Google",
                model = "Pixel 9 Pro",
            ),
        )
        assertEquals(
            "Xiaomi 25098PN5AC",
            chooseAndroidDeviceName(
                candidates = listOf(null, " ", "25098PN5AC"),
                manufacturer = "Xiaomi",
                model = "25098PN5AC",
            ),
        )
    }

    @Test
    fun installationIdHashIsStableHexScopedByPackage() {
        val prod = hashInstallationId("com.nodelike.sikemux.mobile", "abc123")
        val prodAgain = hashInstallationId("com.nodelike.sikemux.mobile", "abc123")
        val dev = hashInstallationId("com.nodelike.sikemux.mobile.dev", "abc123")
        assertEquals(prod, prodAgain)
        assertTrue(prod != null && Regex("^[0-9a-f]{64}$").matches(prod))
        assertNotEquals(prod, dev)
        assertNull(hashInstallationId("com.nodelike.sikemux.mobile", " "))
    }

    @Test
    fun rotateKeyTracksRetiredPublicKeysAndClearsOnlySentOnes() =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob())
            val tempDir = Files.createTempDirectory("sikemux-id-test").toFile()
            try {
                val vault = MemoryVault()
                val relay = RelayDirectory(File(tempDir, "relays.json"), scope, OkHttpClient())
                var counter = 0
                val store =
                    DeviceIdentityStore(
                        vault = vault,
                        relayDirectory = relay,
                        scope = scope,
                        generateKeyBytes = {
                            counter += 1
                            ByteArray(32) { counter.toByte() }
                        },
                        keyIdForBytes = { bytes -> bytes.toLowerHex() },
                    )

                val firstKey = store.keyHex()
                store.rotateKey()
                val secondKey = store.keyHex()
                store.rotateKey()

                assertEquals(listOf(firstKey, secondKey), store.replacedKeys())

                store.clearReplacedKeys(listOf(firstKey))
                assertEquals(listOf(secondKey), store.replacedKeys())

                store.clearReplacedKeys(listOf(secondKey))
                assertEquals(emptyList<String>(), store.replacedKeys())
            } finally {
                scope.cancel()
                tempDir.deleteRecursively()
            }
        }
}
