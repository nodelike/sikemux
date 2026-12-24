package com.nodelike.sikemux.auth

import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException

@Serializable
internal data class SavedAccount(
    val sessionId: String,
    val user: ClerkUser,
    val signedInWith: String? = null,
) {
    fun encoded(): String = accountJson.encodeToString(serializer(), this)
}

internal fun decodeSaved(raw: String): SavedAccount? =
    try {
        accountJson.decodeFromString(SavedAccount.serializer(), raw)
    } catch (ignored: SerializationException) {
        null
    }
