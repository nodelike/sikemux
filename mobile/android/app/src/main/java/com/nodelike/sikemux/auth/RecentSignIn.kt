package com.nodelike.sikemux.auth

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.core.AuthMode
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

@Immutable
sealed interface ReverifyFactor {
    data object Password : ReverifyFactor

    data class EmailCode(
        val emailAddressId: String,
    ) : ReverifyFactor
}

@Immutable
data class Reverify(
    val factor: ReverifyFactor,
    val entry: String = "",
    val checking: Boolean = false,
    val problem: String? = null,
)

// Runs requests the server takes only after a sign-in from the last ten minutes. When it asks for one, `verify`
// holds what the person must prove, and the request carries on by itself once they have. `elsewhere` says where
// else to do it, for an account the app can't verify.
@Stable
class RecentSignIn(
    private val store: AccountStore,
    private val elsewhere: String,
    private val reverifyOidc: (suspend () -> Unit)? = null,
) {
    private val mutableVerify = MutableStateFlow<Reverify?>(null)
    val verify: StateFlow<Reverify?> = mutableVerify.asStateFlow()
    private var waiting: CompletableDeferred<Unit>? = null

    suspend fun <T> run(work: suspend () -> T): T =
        try {
            work()
        } catch (problem: AccountProblem) {
            if (problem.reverifyWithinMinutes == null) throw problem
            if (store.config.authMode == AuthMode.Oidc) {
                reverifyWithOidc()
            } else {
                ask()
                store.token(fresh = true)
            }
            work()
        }

    private suspend fun reverifyWithOidc() {
        val action =
            reverifyOidc
                ?: throw AccountProblem(null, null, "This account can't confirm it's you in the app. $elsewhere")
        try {
            action()
        } catch (cancelled: SignInCancelled) {
            throw ReverifyCancelled().apply { initCause(cancelled) }
        }
    }

    fun enter(entry: String) {
        mutableVerify.update { if (it == null || it.checking) it else it.copy(entry = entry, problem = null) }
    }

    fun cancel() {
        mutableVerify.value = null
        waiting?.completeExceptionally(ReverifyCancelled())
        waiting = null
    }

    suspend fun check() {
        val asked = mutableVerify.value ?: return
        val session = store.sessionId ?: return
        if (asked.checking) return
        mutableVerify.value = asked.copy(checking = true, problem = null)
        val form =
            when (asked.factor) {
                ReverifyFactor.Password -> mapOf("strategy" to "password", "password" to asked.entry)
                is ReverifyFactor.EmailCode -> mapOf("strategy" to EMAIL_CODE, "code" to asked.entry)
            }
        val result =
            try {
                store.clerk
                    .call("POST", "${sessions(session)}/verify/attempt_first_factor", form)
                    .decode(ClerkSessionVerification.serializer())
            } catch (problem: AccountProblem) {
                mutableVerify.update { it?.copy(checking = false, entry = "", problem = problemText(problem)) }
                return
            }
        if (result.status != ClerkStatus.Complete) {
            return giveUp("This account also needs a second step to confirm it. $elsewhere")
        }
        mutableVerify.value = null
        waiting?.complete(Unit)
        waiting = null
    }

    private suspend fun ask() {
        val session = store.sessionId ?: throw AccountProblem.signInAgain()
        val started =
            store.clerk
                .call("POST", "${sessions(session)}/verify", mapOf("level" to "first_factor"))
                .decode(ClerkSessionVerification.serializer())
        val factors = started.supportedFirstFactors.orEmpty()
        val email = factors.firstOrNull { it.strategy == EMAIL_CODE && it.emailAddressId != null }
        val factor =
            when {
                factors.any { it.strategy == "password" } -> ReverifyFactor.Password
                email?.emailAddressId != null -> {
                    store.clerk.call(
                        "POST",
                        "${sessions(session)}/verify/prepare_first_factor",
                        mapOf("strategy" to EMAIL_CODE, "email_address_id" to email.emailAddressId),
                    )
                    ReverifyFactor.EmailCode(email.emailAddressId)
                }
                else -> throw AccountProblem(null, null, "This account can't confirm it's you in the app. $elsewhere")
            }
        val answer = CompletableDeferred<Unit>()
        waiting = answer
        mutableVerify.value = Reverify(factor)
        answer.await()
    }

    private fun giveUp(problem: String) {
        mutableVerify.value = null
        waiting?.completeExceptionally(AccountProblem(null, null, problem))
        waiting = null
    }

    private fun sessions(session: String) = "v1/client/sessions/$session"

    private companion object {
        const val EMAIL_CODE = "email_code"
    }
}
