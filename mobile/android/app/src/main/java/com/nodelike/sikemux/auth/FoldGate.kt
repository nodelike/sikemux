package com.nodelike.sikemux.auth

import kotlinx.serialization.SerializationException
import java.time.Instant
import java.time.format.DateTimeParseException

class FoldGate(
    private val api: AccountApi,
    private val secrets: SecretStore,
    private val now: () -> Long = System::currentTimeMillis,
    private val keyScope: (String) -> String = { it },
) {
    sealed interface Decision {
        data object Open : Decision

        data class Ask(
            val caught: FoldCatch,
        ) : Decision

        data class Confirm(
            val waiting: FoldWaiting,
        ) : Decision
    }

    private var failures = 0
    private var firstFailureAt = 0L

    private val waitingKey = keyScope(WAITING)
    private val signedInHereKey = keyScope(SIGNED_IN_HERE)

    val waiting: FoldWaiting?
        get() {
            val raw = secrets.read(waitingKey) ?: return null
            val waiting =
                try {
                    accountJson.decodeFromString(FoldWaiting.serializer(), raw)
                } catch (ignored: SerializationException) {
                    null
                }
            return waiting?.takeIf { expiresAfterNow(it.expiresAt) } ?: run {
                drop()
                null
            }
        }

    suspend fun check(userId: String): Decision {
        waiting?.let { return Decision.Confirm(it) }
        if (secrets.read(settledName(userId)) != null) return Decision.Open
        return try {
            decide(api.catchFold(hint()))
        } catch (ignored: AccountProblem) {
            Decision.Open
        }
    }

    suspend fun beforeJoining(deviceKey: String): Decision {
        if (api.devices().any { it.key == deviceKey }) return Decision.Open
        return try {
            decide(api.catchFold(hint())).also { failures = 0 }
        } catch (problem: AccountProblem) {
            if (failures == 0) firstFailureAt = now()
            failures += 1
            val givenUp = failures >= GIVE_UP_FAILURES && now() - firstFailureAt >= GIVE_UP_MILLIS
            if (givenUp || !problem.retryable) Decision.Open else throw problem
        }
    }

    fun settle(userId: String) {
        secrets.write(settledName(userId), "1")
        secrets.write(signedInHereKey, "1")
    }

    fun unsettle(userId: String) = secrets.write(settledName(userId), null)

    fun hold(intent: FoldIntent) =
        secrets.write(
            waitingKey,
            accountJson.encodeToString(
                FoldWaiting.serializer(),
                FoldWaiting(intent.id, intent.secret, intent.expiresAt, intent.waitingWords),
            ),
        )

    fun drop() = secrets.write(waitingKey, null)

    private fun hint(): String? = if (secrets.read(signedInHereKey) != null) "browser" else null

    private fun decide(caught: FoldCatch): Decision = if (caught.ask) Decision.Ask(caught) else Decision.Open

    private fun expiresAfterNow(at: String): Boolean =
        try {
            Instant.parse(at).toEpochMilli() > now()
        } catch (ignored: DateTimeParseException) {
            false
        }

    private fun settledName(userId: String) = keyScope("sikemux.one-account.$userId")

    private companion object {
        const val WAITING = "sikemux.fold-waiting"
        const val SIGNED_IN_HERE = "sikemux.signed-in-here"
        const val GIVE_UP_FAILURES = 3
        const val GIVE_UP_MILLIS = 60_000L
    }
}
