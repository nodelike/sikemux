package com.nodelike.sikemux.auth

interface DeviceSigner {
    val key: String

    val name: String

    suspend fun signRegistration(
        nonce: String,
        userId: String,
    ): String

    suspend fun signLive(nonce: String): String

    suspend fun rotate()
}

interface SignedOutCleanup {
    suspend fun forgetAccountData()
}
