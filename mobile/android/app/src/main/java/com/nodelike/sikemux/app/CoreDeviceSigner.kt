package com.nodelike.sikemux.app

import com.nodelike.sikemux.auth.DeviceSigner
import com.nodelike.sikemux.core.DeviceIdentityStore
import kotlinx.coroutines.runBlocking

internal class CoreDeviceSigner(
    private val identityStore: DeviceIdentityStore,
) : DeviceSigner {
    @Volatile
    private var cachedKey: String? = null

    @Volatile
    private var cachedName: String? = null

    suspend fun prime() {
        cachedKey = identityStore.deviceIdentity().id()
        cachedName = identityStore.deviceName()
    }

    override val key: String
        get() =
            cachedKey ?: runBlocking {
                identityStore.deviceIdentity().id().also { cachedKey = it }
            }

    override val name: String
        get() =
            cachedName ?: runBlocking {
                identityStore.deviceName().also { cachedName = it }
            }

    override val installationId: String?
        get() = identityStore.installationId()

    override suspend fun replacedKeys(): List<String> = identityStore.replacedKeys()

    override suspend fun clearReplacedKeys(keys: List<String>) = identityStore.clearReplacedKeys(keys)

    override suspend fun signRegistration(
        nonce: String,
        userId: String,
    ): String {
        val identity = identityStore.deviceIdentity()
        cachedKey = identity.id()
        return identity.signRegistration(nonce = nonce, userId = userId)
    }

    override suspend fun signLive(nonce: String): String {
        val identity = identityStore.deviceIdentity()
        cachedKey = identity.id()
        return identity.signLive(nonce = nonce)
    }

    override suspend fun rotate() {
        identityStore.rotateKey()
        cachedKey = null
        prime()
    }
}
