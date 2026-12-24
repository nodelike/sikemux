package com.nodelike.sikemux.auth

interface DeviceSigner {
    val key: String

    val name: String

    val installationId: String?

    suspend fun replacedKeys(): List<String>

    suspend fun clearReplacedKeys(keys: List<String>)

    suspend fun signRegistration(
        nonce: String,
        userId: String,
    ): String

    suspend fun signLive(nonce: String): String

    suspend fun rotate()
}

interface SignedOutCleanup {
    suspend fun forgetAccountData()

    /** Someone else is signing in to the same server, so only what came from that server goes. */
    suspend fun forgetServerData() = forgetAccountData()
}
