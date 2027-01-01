package com.nodelike.sikemux.auth

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.KSerializer
import kotlinx.serialization.json.JsonElement
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.io.IOException

class AccountApi(
    private val config: AccountConfig,
    private val http: OkHttpClient,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val onUnauthorized: () -> Unit = {},
    private val token: suspend (fresh: Boolean) -> String?,
) {
    suspend fun <T> send(
        method: String,
        path: String,
        answer: KSerializer<T>,
        body: JsonElement? = null,
        signedIn: Boolean = true,
    ): T = sendInternal(method, path, answer, body, signedIn, notifyUnauthorized = true)

    private suspend fun <T> sendInternal(
        method: String,
        path: String,
        answer: KSerializer<T>,
        body: JsonElement?,
        signedIn: Boolean,
        notifyUnauthorized: Boolean,
    ): T {
        val initial = execute(method, path, body, if (signedIn) bearer(fresh = false) else null)
        val (status, text) =
            if (signedIn && initial.first == AccountProblem.UNAUTHORIZED) {
                execute(method, path, body, bearer(fresh = true))
            } else {
                initial
            }
        if (signedIn && notifyUnauthorized && status == AccountProblem.UNAUTHORIZED) {
            onUnauthorized()
        }
        return readAnswer(status, text, answer)
    }

    private suspend fun execute(
        method: String,
        path: String,
        body: JsonElement?,
        bearer: String?,
    ): Pair<Int, String> =
        withContext(ioDispatcher) {
            val request =
                Request
                    .Builder()
                    .url(config.apiUrl + path)
                    .method(method, body?.toString()?.toRequestBody(JSON) ?: EMPTY.takeIf { method != "GET" })
                    .apply { bearer?.let { header("Authorization", "Bearer $it") } }
                    .build()
            try {
                http.await(request, ioDispatcher) { it.code to it.body?.string().orEmpty() }
            } catch (error: IOException) {
                throw AccountProblem.offline(error)
            }
        }

    suspend fun send(
        method: String,
        path: String,
        body: JsonElement? = null,
    ) {
        send(method, path, JsonElement.serializer(), body)
    }

    private suspend fun bearer(fresh: Boolean): String = token(fresh) ?: throw AccountProblem.signInAgain()

    private suspend fun deletingSince(): String? =
        try {
            account().takeIf { it.status == AccountStatus.Deleting }?.deletesAt
        } catch (ignored: AccountProblem) {
            null
        }

    suspend fun challenge(): Challenge = send("POST", "/v1/devices/challenge", Challenge.serializer())

    suspend fun register(registration: DeviceRegistration): WireDevice =
        try {
            sendInternal(
                "POST",
                "/v1/devices",
                WireDevice.serializer(),
                encode(DeviceRegistration.serializer(), registration),
                signedIn = true,
                notifyUnauthorized = false,
            )
        } catch (problem: AccountProblem) {
            if (problem.status == AccountProblem.UNAUTHORIZED) {
                val deletesAt = deletingSince()
                if (deletesAt != null) throw AccountDeleting(deletesAt)
                onUnauthorized()
            }
            throw problem
        }

    suspend fun removeDevice(key: String) {
        try {
            send("DELETE", "/v1/devices/$key")
        } catch (problem: AccountProblem) {
            if (problem.status != AccountProblem.NOT_FOUND) throw problem
        }
    }

    suspend fun hosts(): List<WireDevice> = send("GET", "/v1/devices?role=host", DeviceList.serializer()).devices

    suspend fun devices(): List<WireDevice> = send("GET", "/v1/devices", DeviceList.serializer()).devices

    suspend fun join(
        phone: String,
        host: String,
    ): JoinTicket =
        send(
            "POST",
            "/v1/devices/$phone/join",
            JoinTicket.serializer(),
            encode(JoinRequest.serializer(), JoinRequest(host)),
        )

    suspend fun account(): WireAccount = send("GET", "/v1/account", WireAccount.serializer())

    suspend fun restore() = send("POST", "/v1/account/restore")

    suspend fun delete(appleAuthorizationCode: String?) =
        send(
            "DELETE",
            "/v1/account",
            encode(AccountDeletionRequest.serializer(), AccountDeletionRequest(appleAuthorizationCode)),
        )

    suspend fun catchFold(hint: String?): FoldCatch =
        send(
            "POST",
            "/v1/account/fold/catch",
            FoldCatch.serializer(),
            encode(FoldCatchRequest.serializer(), FoldCatchRequest(hint = hint?.let(FoldHint::fromWire))),
        )

    suspend fun startFold(why: FoldWhy): FoldIntent =
        send("POST", "/v1/account/folds", FoldIntent.serializer(), encode(FoldStart.serializer(), FoldStart(why)))

    suspend fun previewFold(
        id: String,
        secret: String,
    ): FoldPreview =
        send(
            "POST",
            "/v1/account/folds/$id/preview",
            FoldPreview.serializer(),
            encode(FoldSecret.serializer(), FoldSecret(secret)),
        )

    suspend fun confirmFold(
        id: String,
        secret: String,
    ) = send("POST", "/v1/account/folds/$id/confirm", encode(FoldSecret.serializer(), FoldSecret(secret)))

    suspend fun keepNewAccount() = send("POST", "/v1/account/fold/keep-new")

    suspend fun pendingHost(code: String): PendingHost =
        send("GET", "/v1/host-sign-ins/$code", PendingHost.serializer())

    suspend fun approveHost(code: String) = send("POST", "/v1/host-sign-ins/$code/approve")

    suspend fun refuseHost(code: String) = send("DELETE", "/v1/host-sign-ins/$code")

    companion object {
        private val JSON = "application/json".toMediaType()
        private val EMPTY = ByteArray(0).toRequestBody()
        private const val HTTP_OK_FIRST = 200
        private const val HTTP_OK_LAST = 299

        fun <T> encode(
            serializer: KSerializer<T>,
            value: T,
        ): JsonElement = accountJson.encodeToJsonElement(serializer, value)

        fun <T> readAnswer(
            status: Int,
            text: String,
            answer: KSerializer<T>,
        ): T {
            if (status !in HTTP_OK_FIRST..HTTP_OK_LAST) throw apiProblem(status, text)
            return try {
                accountJson.decodeFromString(answer, text.ifBlank { "{}" })
            } catch (error: IllegalArgumentException) {
                throw AccountProblem.unreadable(error)
            }
        }

        fun apiProblem(
            status: Int,
            text: String,
        ): AccountProblem {
            val detail =
                runCatching { accountJson.decodeFromString(ApiError.serializer(), text).error }.getOrNull()
                    ?: return AccountProblem(status, null, "The accounts server answered $status.")
            return AccountProblem(status, detail.code.wire, detail.message, detail.reverifyWithinMinutes?.toInt())
        }
    }
}
