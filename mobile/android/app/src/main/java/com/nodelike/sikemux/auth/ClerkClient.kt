package com.nodelike.sikemux.auth

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.serialization.KSerializer
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.longOrNull
import okhttp3.FormBody
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.OkHttpClient
import okhttp3.Request
import java.io.IOException
import java.util.Base64

class ClerkReply(
    val response: JsonElement,
    val client: ClerkClientState?,
) {
    fun <T> decode(serializer: KSerializer<T>): T =
        try {
            accountJson.decodeFromJsonElement(serializer, response)
        } catch (error: SerializationException) {
            throw AccountProblem.unreadable(error)
        }
}

class ClerkClient(
    private val config: AccountConfig,
    private val secrets: SecretStore,
    private val http: OkHttpClient,
    private val now: () -> Long = System::currentTimeMillis,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
) {
    private class CachedToken(
        val sessionId: String,
        val jwt: String,
        val expiresAtMillis: Long,
    )

    private val tokenLock = Mutex()

    @Volatile private var cached: CachedToken? = null

    @Volatile private var minted = 0L

    private val clientTokenKey: String = config.secretKey(CLIENT_TOKEN)

    val hasClientToken: Boolean get() = secrets.read(clientTokenKey) != null

    suspend fun call(
        method: String,
        path: String,
        form: Map<String, String> = emptyMap(),
    ): ClerkReply =
        withContext(ioDispatcher) {
            val url =
                "${config.clerkUrl}/$path"
                    .toHttpUrl()
                    .newBuilder()
                    .addQueryParameter("_is_native", "1")
                    .apply { if (method == "GET") form.forEach { (name, value) -> addQueryParameter(name, value) } }
                    .build()
            val body =
                if (method == "GET") {
                    null
                } else {
                    FormBody.Builder().apply { form.forEach { (name, value) -> add(name, value) } }.build()
                }
            val request =
                Request
                    .Builder()
                    .url(url)
                    .method(method, body)
                    .header("x-mobile", "1")
                    .apply { secrets.read(clientTokenKey)?.let { header("Authorization", it) } }
                    .build()
            val (status, text) =
                try {
                    http.await(request, ioDispatcher) { response ->
                        val clientToken = response.header("Authorization")
                        if (!clientToken.isNullOrEmpty()) secrets.write(clientTokenKey, clientToken)
                        response.code to response.body?.string().orEmpty()
                    }
                } catch (error: IOException) {
                    throw AccountProblem.offline(error)
                }
            readClerkReply(status, text)
        }

    suspend fun clientState(): ClerkClientState? {
        val reply = call("GET", "v1/client")
        return if (reply.response is JsonNull) null else reply.decode(ClerkClientState.serializer())
    }

    suspend fun token(
        sessionId: String,
        fresh: Boolean = false,
    ): String {
        val asked = minted
        return tokenLock.withLock {
            val current = cached?.takeIf { it.sessionId == sessionId && (!fresh || minted != asked) }
            if (current != null && current.expiresAtMillis - now() > TOKEN_MARGIN_MILLIS) {
                current.jwt
            } else {
                val jwt = call("POST", "v1/client/sessions/$sessionId/tokens").decode(ClerkToken.serializer()).jwt
                remember(sessionId, jwt)
                jwt
            }
        }
    }

    fun remember(
        sessionId: String,
        jwt: String,
    ) {
        cached = CachedToken(sessionId, jwt, jwtExpiryMillis(jwt) ?: 0L)
        minted += 1
    }

    suspend fun removeSession(sessionId: String) {
        call("POST", "v1/client/sessions/$sessionId/remove")
    }

    fun forget() {
        cached = null
        secrets.write(clientTokenKey, null)
    }

    companion object {
        const val CLIENT_TOKEN = "sikemux.clerk-client"
        private const val TOKEN_MARGIN_MILLIS = 10_000L
        private const val HTTP_OK_FIRST = 200
        private const val HTTP_OK_LAST = 299
        private const val MILLIS_PER_SECOND = 1_000L

        fun readClerkReply(
            status: Int,
            text: String,
        ): ClerkReply {
            val element = parseOrNull(text)
            if (status !in HTTP_OK_FIRST..HTTP_OK_LAST) throw clerkProblem(status, element ?: JsonNull)
            if (element == null) throw AccountProblem.unreadable()
            val wrapped = (element as? JsonObject)?.takeIf { "response" in it } ?: return ClerkReply(element, null)
            val client =
                wrapped["client"]
                    ?.takeIf { it !is JsonNull }
                    ?.let { accountJson.decodeFromJsonElement(ClerkClientState.serializer(), it) }
            return ClerkReply(wrapped["response"] ?: JsonNull, client)
        }

        private fun parseOrNull(text: String): JsonElement? =
            if (text.isBlank()) {
                JsonNull
            } else {
                try {
                    accountJson.parseToJsonElement(text)
                } catch (ignored: SerializationException) {
                    null
                }
            }

        fun clerkProblem(
            status: Int,
            element: JsonElement,
        ): AccountProblem {
            val fields = ((element as? JsonObject)?.get("errors") as? JsonArray)?.firstOrNull() as? JsonObject
            val code = fields?.get("code")?.jsonPrimitive?.contentOrNull
            val message =
                fields?.get("long_message")?.jsonPrimitive?.contentOrNull
                    ?: fields?.get("message")?.jsonPrimitive?.contentOrNull
                    ?: "Something went wrong; try again."
            return AccountProblem(status, code, message)
        }

        fun jwtExpiryMillis(jwt: String): Long? {
            val payload = jwt.split('.').getOrNull(1) ?: return null
            return try {
                val json = String(Base64.getUrlDecoder().decode(payload), Charsets.UTF_8)
                accountJson
                    .parseToJsonElement(json)
                    .jsonObject["exp"]
                    ?.jsonPrimitive
                    ?.longOrNull
                    ?.times(MILLIS_PER_SECOND)
            } catch (ignored: IllegalArgumentException) {
                null
            }
        }
    }
}
