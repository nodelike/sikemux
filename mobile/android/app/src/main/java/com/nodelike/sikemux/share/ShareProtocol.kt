package com.nodelike.sikemux.share

import kotlinx.serialization.json.Json

private val shareJson =
    Json {
        ignoreUnknownKeys = true
        explicitNulls = false
        encodeDefaults = true
    }

fun decodeShareServerMessage(raw: String): ShareServerMessage? =
    runCatching { shareJson.decodeFromString(ShareServerMessage.serializer(), raw) }.getOrNull()

object ShareClientEncoder {
    val PONG: String =
        shareJson.encodeToString(ShareClientMessage.serializer(), ShareClientMessage.Pong(SharePong()))

    fun hello(
        token: String?,
        shareId: String,
        proof: String,
        since: Long?,
    ): String =
        shareJson.encodeToString(
            ShareClientMessage.serializer(),
            ShareClientMessage.Hello(
                ShareHello(
                    role = ShareRole.Viewer,
                    token = token,
                    share = shareId,
                    proof = proof,
                    since = since,
                ),
            ),
        )

    fun ask(sealed: String): String =
        shareJson.encodeToString(
            ShareClientMessage.serializer(),
            ShareClientMessage.Ask(WireShareAsk(sealed = sealed)),
        )

    fun auth(token: String): String =
        shareJson.encodeToString(
            ShareClientMessage.serializer(),
            ShareClientMessage.Auth(ShareAuth(token = token)),
        )
}
