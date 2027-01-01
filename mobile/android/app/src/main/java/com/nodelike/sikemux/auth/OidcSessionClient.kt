package com.nodelike.sikemux.auth

import android.app.Activity
import android.net.Uri
import androidx.browser.customtabs.CustomTabsIntent
import com.nodelike.sikemux.core.OidcAuthConfig
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.longOrNull
import kotlinx.serialization.json.put
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.io.IOException
import java.time.Instant
import java.time.format.DateTimeParseException

class OidcSessionClient(
    private val config: AccountConfig,
    private val secrets: SecretStore,
    private val http: OkHttpClient,
    private val now: () -> Long = System::currentTimeMillis,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val launchBrowser: (Activity, String) -> Unit = { activity, url ->
        CustomTabsIntent.Builder().build().launchUrl(activity, Uri.parse(url))
    },
) {
    private val sessionKey: String = config.secretKey(SESSION_KEY)
    private val refreshMutex = Mutex()

    @Volatile
    private var cached: OidcSession? = null

    @Volatile
    private var pendingCallback: PendingOidcFlow? = null

    private class PendingOidcFlow(
        val pkce: PkceChallenge,
        val deferred: CompletableDeferred<OidcCallbackResult>,
    )

    fun savedSession(): OidcSession? {
        cached?.let { return it }
        val raw = secrets.read(sessionKey) ?: return null
        val decoded =
            try {
                accountJson.decodeFromString(OidcSession.serializer(), raw)
            } catch (ignored: SerializationException) {
                null
            }
        cached = decoded
        return decoded
    }

    suspend fun signIn(
        activity: Activity,
        prompt: String? = null,
    ): OidcSession {
        val oidc = requireOidcConfig()
        val pkce = PkceChallenge.generate()
        val authorizeUrl =
            OidcPkce.buildAuthorizeUrl(
                oidc = oidc,
                apiOrigin = config.apiUrl,
                redirectUri = config.oidcCallback,
                pkce = pkce,
                prompt = prompt,
            )
        val callback = CompletableDeferred<OidcCallbackResult>()
        pendingCallback = PendingOidcFlow(pkce, callback)
        withContext(Dispatchers.Main.immediate) { launchBrowser(activity, authorizeUrl) }
        val result =
            try {
                callback.await()
            } finally {
                if (pendingCallback?.deferred === callback) pendingCallback = null
            }
        return when (result) {
            is OidcCallbackResult.Success -> exchangeCode(result.code, pkce.verifier, config.oidcCallback)
            is OidcCallbackResult.Error ->
                refuse(result.code, result.description ?: "Sign-in failed (${result.code}).")
            OidcCallbackResult.StateMismatch ->
                refuse("oidc_state_mismatch", "Sign-in response did not match this request.")
            OidcCallbackResult.OtherServer ->
                refuse("oidc_other_server", "This sign-in came back from a different server. Try again.")
        }
    }

    private fun refuse(
        code: String,
        message: String,
    ): Nothing = throw AccountProblem(null, code, message)

    private fun requireOidcConfig(): OidcAuthConfig =
        config.oidc ?: throw AccountProblem(null, "oidc_unconfigured", "OIDC is not configured.")

    fun handBack(uri: Uri): Boolean {
        val pending = pendingCallback ?: return false
        val callback = uri.toString()
        val parsed = OidcPkce.parseCallback(callback, config.scheme, pending.pkce.state) ?: return false
        val stranger = parsed is OidcCallbackResult.Success && !OidcPkce.cameFrom(callback, config.apiUrl)
        pendingCallback = null
        pending.deferred.complete(if (stranger) OidcCallbackResult.OtherServer else parsed)
        return true
    }

    fun resumed() {
        val pending = pendingCallback ?: return
        pendingCallback = null
        pending.deferred.completeExceptionally(SignInCancelled())
    }

    suspend fun exchangeCode(
        code: String,
        codeVerifier: String,
        redirectUri: String,
    ): OidcSession {
        val oidc = config.oidc ?: throw AccountProblem(null, "oidc_unconfigured", "OIDC is not configured.")
        val url = oidc.resolvedMobileExchangeUrl(config.apiUrl)
        val payload =
            buildJsonObject {
                put("code", code)
                put("codeVerifier", codeVerifier)
                put("redirectUri", redirectUri)
            }
        val body = postJson(url, payload, includeAuthHeader = true)
        val session = parseOidcSession(body, existingUser = null, oidc = oidc, nowMs = now())
        persist(session)
        return session
    }

    suspend fun token(fresh: Boolean = false): String =
        refreshMutex.withLock {
            val current = savedSession() ?: throw AccountProblem.signInAgain()
            if (current.expired) throw AccountProblem.signInAgain()
            val expiresAt = current.expiresAtMs ?: ClerkClient.jwtExpiryMillis(current.accessToken)
            val valid = current.accessToken.isNotBlank() && (expiresAt == null || expiresAt - now() > REFRESH_MARGIN_MS)
            if (!fresh && valid) return@withLock current.accessToken
            val refreshToken =
                current.refreshToken?.takeIf { it.isNotBlank() } ?: run {
                    markExpiredLocked(current)
                    throw AccountProblem.signInAgain()
                }
            refreshLocked(current, refreshToken)
        }

    fun markExpired() {
        savedSession()?.let(::markExpiredLocked)
    }

    private fun markExpiredLocked(current: OidcSession) {
        if (current.expired && current.refreshToken == null && current.accessToken.isEmpty()) return
        persist(
            OidcSession(
                accessToken = "",
                refreshToken = null,
                expiresAtMs = null,
                user = current.user,
                expired = true,
            ),
        )
    }

    /** Forgets the session at once, then tells the server, which may be out of reach. */
    suspend fun logout() {
        val refreshToken = savedSession()?.refreshToken?.takeIf { it.isNotBlank() }
        cached = null
        secrets.write(sessionKey, null)
        val oidc = config.oidc
        if (refreshToken == null || oidc == null) return
        try {
            val payload = buildJsonObject { put("refreshToken", refreshToken) }
            postJson(oidc.resolvedLogoutUrl(config.apiUrl), payload, includeAuthHeader = true)
        } catch (ignored: AccountProblem) {
            Unit
        }
    }

    private suspend fun refreshLocked(
        current: OidcSession,
        refreshToken: String,
    ): String {
        val oidc = config.oidc ?: return throwSignInAgain()
        val payload = buildJsonObject { put("refreshToken", refreshToken) }
        val body =
            try {
                postJson(oidc.resolvedRefreshUrl(config.apiUrl), payload, includeAuthHeader = true)
            } catch (problem: AccountProblem) {
                // A lapsed licence answers 402 or 403, and so do proxies, while the session is still good.
                if (isTerminalRefreshFailure(problem)) {
                    if (savedSession() == current) markExpiredLocked(current)
                    throw AccountProblem.signInAgain(problem)
                }
                throw problem
            }
        val refreshed =
            parseOidcSession(
                raw = body,
                existingUser = current.user,
                oidc = oidc,
                nowMs = now(),
                fallbackRefreshToken = refreshToken,
            )
        // Someone may have signed out, or in as someone else, while this was on its way.
        if (savedSession() == current) persist(refreshed)
        return refreshed.accessToken
    }

    private fun throwSignInAgain(): Nothing = throw AccountProblem.signInAgain()

    private suspend fun postJson(
        url: String,
        payload: JsonObject,
        includeAuthHeader: Boolean,
    ): String =
        withContext(ioDispatcher) {
            val request =
                Request
                    .Builder()
                    .url(url)
                    .post(payload.toString().toRequestBody(JSON_MEDIA_TYPE))
                    .header("Accept", "application/json")
                    .apply { if (includeAuthHeader) header("X-Sikemux-Auth", "1") }
                    .build()
            val (status, text) =
                try {
                    http.await(request, ioDispatcher) { response ->
                        response.code to response.body?.string().orEmpty()
                    }
                } catch (error: IOException) {
                    throw AccountProblem.offline(error)
                }
            if (status !in HTTP_OK_FIRST..HTTP_OK_LAST) {
                throw parseServerError(status, text)
            }
            text
        }

    private fun persist(session: OidcSession) {
        cached = session
        secrets.write(sessionKey, accountJson.encodeToString(OidcSession.serializer(), session))
    }

    companion object {
        private const val SESSION_KEY = "sikemux.oidc-session"
        private const val INVALID_GRANT = "invalid_grant"
        private const val REFRESH_MARGIN_MS = 30_000L
        private const val HTTP_OK_FIRST = 200
        private const val HTTP_OK_LAST = 299
        private const val MILLIS_PER_SECOND = 1_000L
        private const val UNIX_SECONDS_THRESHOLD = 10_000_000_000L
        private val JSON_MEDIA_TYPE = "application/json; charset=utf-8".toMediaType()

        internal fun parseOidcSession(
            raw: String,
            existingUser: OidcUser?,
            oidc: OidcAuthConfig?,
            nowMs: Long,
            fallbackRefreshToken: String? = null,
        ): OidcSession {
            val root =
                try {
                    accountJson.parseToJsonElement(raw).jsonObject
                } catch (error: Exception) {
                    throw AccountProblem.unreadable(error)
                }
            val accessToken =
                root.stringField("accessToken")
                    ?: root.stringField("access_token")
                    ?: root.stringField("token")
                    ?: throw AccountProblem.unreadable()
            val refreshToken =
                root.stringField("refreshToken")
                    ?: root.stringField("refresh_token")
                    ?: fallbackRefreshToken
            val expiresAtMs = parseExpiry(root, accessToken, nowMs)
            val user = parseUser(root, existingUser, oidc)
            return OidcSession(
                accessToken = accessToken,
                refreshToken = refreshToken,
                expiresAtMs = expiresAtMs,
                user = user,
            )
        }

        private fun parseExpiry(
            root: JsonObject,
            accessToken: String,
            nowMs: Long,
        ): Long? {
            val expiresAtElem = root["expiresAt"] ?: root["expires_at"]
            parseTimestamp(expiresAtElem)?.let { return it }
            val expiresIn =
                root["expiresIn"]?.jsonPrimitive?.longOrNull
                    ?: root["expires_in"]?.jsonPrimitive?.longOrNull
            if (expiresIn != null && expiresIn > 0L) return nowMs + expiresIn * MILLIS_PER_SECOND
            return ClerkClient.jwtExpiryMillis(accessToken)
        }

        private fun parseTimestamp(element: JsonElement?): Long? {
            val primitive = element as? JsonPrimitive ?: return null
            val numeric = primitive.longOrNull
            if (numeric != null) {
                return if (numeric < UNIX_SECONDS_THRESHOLD) numeric * MILLIS_PER_SECOND else numeric
            }
            val text = primitive.contentOrNull?.takeIf { it.isNotBlank() } ?: return null
            return try {
                Instant.parse(text).toEpochMilli()
            } catch (_: DateTimeParseException) {
                null
            }
        }

        private fun parseUser(
            root: JsonObject,
            existingUser: OidcUser?,
            oidc: OidcAuthConfig?,
        ): OidcUser {
            val userObj = (root["user"] as? JsonObject) ?: root
            val id =
                userObj.stringField("id")
                    ?: userObj.stringField("userId")
                    ?: userObj.stringField("sub")
                    ?: existingUser?.id
                    ?: throw AccountProblem.unreadable()
            val name =
                userObj.stringField("name")
                    ?: userObj.stringField("fullName")
                    ?: userObj.stringField("displayName")
                    ?: existingUser?.name
            val email = userObj.stringField("email") ?: existingUser?.email
            val imageUrl =
                userObj.stringField("imageUrl")
                    ?: userObj.stringField("avatarUrl")
                    ?: userObj.stringField("picture")
                    ?: existingUser?.imageUrl
            val providerName =
                userObj.stringField("providerName")
                    ?: oidc?.label
                    ?: existingUser?.providerName
            return OidcUser(id = id, name = name, email = email, imageUrl = imageUrl, providerName = providerName)
        }

        private fun isTerminalRefreshFailure(problem: AccountProblem): Boolean =
            problem.status == AccountProblem.UNAUTHORIZED || problem.code.equals(INVALID_GRANT, ignoreCase = true)

        private fun parseServerError(
            status: Int,
            body: String,
        ): AccountProblem {
            val obj = runCatching { accountJson.parseToJsonElement(body).jsonObject }.getOrNull()
            val nested = obj?.get("error") as? JsonObject
            val code = nested?.stringField("code") ?: obj?.stringField("error") ?: obj?.stringField("code")
            val message =
                nested?.stringField("message")
                    ?: nested?.stringField("error_description")
                    ?: obj?.stringField("message")
                    ?: obj?.stringField("error_description")
                    ?: if (status == AccountProblem.UNAUTHORIZED) "Sign in again." else "Sign-in failed."
            return AccountProblem(status = status, code = code, message = message)
        }

        private fun JsonObject.stringField(key: String): String? =
            (this[key] as? JsonPrimitive)?.contentOrNull?.takeIf { it.isNotBlank() }
    }
}
