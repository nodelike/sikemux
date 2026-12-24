package com.nodelike.sikemux.notify

import android.content.Context
import androidx.core.content.edit
import com.google.android.gms.tasks.Task
import com.google.firebase.messaging.FirebaseMessaging
import com.nodelike.sikemux.auth.AccountApi
import com.nodelike.sikemux.auth.AccountProblem
import com.nodelike.sikemux.core.DeviceIdentityStore
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.core.WireJson
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.Serializable
import uniffi.sikemux_mobile.MobileException
import java.io.IOException
import java.security.MessageDigest
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

/** What the server last took from this phone, so an unchanged token is not sent again. */
@Serializable
data class SentToken(
    val device: String,
    val tokenSha256: String,
    val app: String,
    val at: Long,
) {
    fun stillGood(
        wanted: SentToken,
        now: Long,
    ) = device == wanted.device && tokenSha256 == wanted.tokenSha256 && app == wanted.app && now - at <= RESEND_MS

    companion object {
        /** FCM tokens can go quiet without changing; sending one again now and then keeps the server's copy fresh. */
        const val RESEND_MS = 30L * 24 * 60 * 60 * 1000
    }
}

@Serializable
private data class PushRegistration(
    val platform: String,
    val token: String,
    val app: String,
    val nonce: String,
    val signature: String,
)

/** Keeps the account server's copy of this phone's push token matching what the person chose and the system allows. */
class PushTokens(
    private val context: Context,
    private val api: AccountApi,
    private val identityStore: DeviceIdentityStore,
    private val prefs: NotifyPrefsStore,
    private val scope: CoroutineScope,
    private val serverId: ServerId = ServerId.CLOUD,
    private val pushAllowed: () -> Boolean = { true },
) {
    private val stored = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)
    private val sentKey = if (serverId.isCloud) SENT else "$SENT.${serverId.value}"
    private val syncing = Mutex()
    private val app = if (context.packageName.endsWith(".dev")) "dev" else "production"

    fun syncSoon() {
        scope.launch {
            try {
                sync()
            } catch (_: AccountProblem) {
            } catch (_: IOException) {
            } catch (_: MobileException) {
            }
        }
    }

    suspend fun sync() =
        syncing.withLock {
            val sent = readSent()
            val wanted = pushAllowed() && prefs.choice.value == NotifyChoice.ON && Notifier.allowed(context)
            if (!wanted) {
                if (sent != null) stop()
                return@withLock
            }
            val device = identityStore.deviceIdentity()
            val id = device.id()
            if (serverId.isCloud) NotifyKeys(context).phone = id
            val token = FirebaseMessaging.getInstance().token.awaited()
            val next = SentToken(id, sha256(token), app, System.currentTimeMillis())
            if (sent?.stillGood(next, next.at) == true) return@withLock
            val nonce = api.challenge().nonce
            val registration = PushRegistration("fcm", token, app, nonce, device.signPush(nonce, next.tokenSha256))
            api.send("PUT", "/v1/devices/$id/push", AccountApi.encode(PushRegistration.serializer(), registration))
            stored.edit { putString(sentKey, AccountApi.encode(SentToken.serializer(), next).toString()) }
        }

    /** Takes this phone's token off the server; throws when the server can't be reached, so signing out can ask first. */
    suspend fun stop() {
        val id = identityStore.deviceIdentity().id()
        try {
            api.send("DELETE", "/v1/devices/$id/push")
        } catch (problem: AccountProblem) {
            if (problem.status != AccountProblem.NOT_FOUND) throw problem
        }
        stored.edit { remove(sentKey) }
    }

    /** Forgets everything notifications kept here, as signing out does, and has the system drop its token. */
    fun forget() {
        if (serverId.isCloud) {
            LiveAgents(context).forget()
            Notifier(context).cancelAll()
            FirebaseMessaging.getInstance().deleteToken()
        }
        stored.edit { remove(sentKey) }
    }

    /** The server drops a phone's token when the phone leaves the account, so one sent before it was added goes again. */
    fun phoneAdded(createdAtMs: Long) {
        val sent = readSent() ?: return
        if (sent.at < createdAtMs) {
            stored.edit { remove(sentKey) }
            syncSoon()
        }
    }

    private fun readSent(): SentToken? =
        stored.getString(sentKey, null)?.let { text ->
            try {
                WireJson.decodeFromString(SentToken.serializer(), text)
            } catch (_: IllegalArgumentException) {
                null
            }
        }

    companion object {
        private const val FILE = "sikemux-push"
        private const val SENT = "sent"

        fun sha256(text: String): String =
            MessageDigest.getInstance("SHA-256").digest(text.toByteArray()).joinToString("") { "%02x".format(it) }
    }
}

private suspend fun <T> Task<T>.awaited(): T =
    suspendCancellableCoroutine { waiting ->
        addOnCompleteListener { task ->
            val error = task.exception
            if (error == null) waiting.resume(task.result) else waiting.resumeWithException(IOException(error))
        }
    }
