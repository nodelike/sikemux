package com.nodelike.sikemux.auth

import androidx.compose.runtime.Stable
import com.nodelike.sikemux.core.RevokeReason
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import okhttp3.OkHttpClient
import java.time.Instant
import java.time.format.DateTimeParseException
import kotlin.random.Random

@Serializable
private data class Saved(
    val sessionId: String,
    val user: ClerkUser,
    val signedInWith: String? = null,
)

private fun decodeSaved(raw: String): Saved? =
    try {
        accountJson.decodeFromString(Saved.serializer(), raw)
    } catch (ignored: SerializationException) {
        null
    }

private fun signedInHosts(state: AccountState): AccountHosts =
    (state as? AccountState.SignedIn)?.hosts ?: AccountHosts()

private fun caughtState(
    profile: AccountProfile,
    caught: FoldCatch,
): AccountState =
    caught.deletesAt?.let {
        AccountState.Deleted(profile, it)
    } ?: AccountState.Folding(profile, FoldStep.Caught(caught))

@Stable
class AccountStore(
    val config: AccountConfig,
    private val secrets: SecretStore,
    private val signer: DeviceSigner,
    private val cleanup: SignedOutCleanup,
    private val scope: CoroutineScope,
    http: OkHttpClient = accountHttpClient(),
    now: () -> Long = System::currentTimeMillis,
) {
    val clerk = ClerkClient(config, secrets, http, now)
    val api = AccountApi(config, http) { fresh -> token(fresh) }
    private val fold = FoldGate(api, secrets, now)
    private val live =
        LiveAccount(config, http, signer, secrets, { token(false) }, scope, LiveEvents(), now)

    private val mutableState = MutableStateFlow<AccountState>(AccountState.Loading)
    val state: StateFlow<AccountState> = mutableState.asStateFlow()
    val hosts = HostReader(api, scope, mutableState)

    private val mutableStash = MutableSharedFlow<Unit>(extraBufferCapacity = 1)
    val stashChanges: SharedFlow<Unit> = mutableStash

    private val mutableNewDevices = MutableSharedFlow<WireDevice>(extraBufferCapacity = 4)
    val newDevices: SharedFlow<WireDevice> = mutableNewDevices

    private val mutablePhoneRegistered = MutableSharedFlow<Long>(extraBufferCapacity = 1)
    val phoneRegistered: SharedFlow<Long> = mutablePhoneRegistered

    val tokenProvider: suspend () -> String? = { token(false) }

    @Volatile var sessionId: String? = null
        private set

    @Volatile private var user: ClerkUser? = null

    @Volatile private var signedInWith: String? = null
    private var retry: Job? = null
    private var attempt = 0
    private var inFront = true
    private val leaving = Mutex()

    fun load() {
        val saved = secrets.read(SAVED)?.takeIf { clerk.hasClientToken }?.let(::decodeSaved)
        if (saved == null) {
            mutableState.value = AccountState.SignedOut(fold.waiting)
            return
        }
        apply(saved.sessionId, saved.user, saved.signedInWith)
        scope.launch { refresh() }
    }

    suspend fun activate(
        sessionId: String,
        client: ClerkClientState?,
        provider: String? = null,
    ) {
        val session =
            client?.sessions?.firstOrNull { it.id == sessionId }?.takeIf { it.user != null }
                ?: clerk.clientState()?.sessions?.firstOrNull { it.id == sessionId }
        val signedIn = session?.user ?: throw AccountProblem.signInAgain()
        session.lastActiveToken?.let { clerk.remember(sessionId, it.jwt) }
        apply(sessionId, signedIn, provider)
    }

    suspend fun token(fresh: Boolean = false): String? {
        val session = sessionId ?: return null
        return try {
            clerk.token(session, fresh)
        } catch (problem: AccountProblem) {
            if (problem.status == AccountProblem.UNAUTHORIZED || problem.status == AccountProblem.NOT_FOUND) {
                signOutHere(confirmed = false)
            }
            throw problem
        }
    }

    suspend fun signOut() {
        val confirmed =
            try {
                api.removeDevice(signer.key)
                true
            } catch (ignored: AccountProblem) {
                false
            }
        signOutHere(confirmed = confirmed)
    }

    suspend fun signOutHere(
        farewell: FarewellReason? = null,
        confirmed: Boolean,
    ) {
        if (!leaving.tryLock()) return
        try {
            retry?.cancel()
            live.stop()
            live.forgetCursor()
            cleanup.forgetAccountData()
            if (!confirmed) signer.rotate()
            sessionId?.let { session ->
                try {
                    clerk.removeSession(session)
                } catch (ignored: AccountProblem) {
                    Unit
                }
            }
            clerk.forget()
            secrets.write(SAVED, null)
            sessionId = null
            user = null
            signedInWith = null
            mutableState.update { current ->
                val kept = (current as? AccountState.Farewell)?.reason
                val keepsHere = kept == FarewellReason.DeletedHere && farewell == FarewellReason.Deleted
                val reason = if (keepsHere) kept else farewell
                reason?.let(AccountState::Farewell) ?: AccountState.SignedOut(fold.waiting)
            }
        } finally {
            leaving.unlock()
        }
    }

    fun dismissFarewell() {
        mutableState.value = AccountState.SignedOut(fold.waiting)
    }

    fun dropFold() {
        fold.drop()
        mutableState.update { if (it is AccountState.SignedOut) AccountState.SignedOut(null) else it }
    }

    suspend fun startFold(why: FoldWhy) {
        fold.hold(api.startFold(why))
        signOutHere(confirmed = true)
    }

    suspend fun confirmFold(waiting: FoldWaiting) {
        api.confirmFold(waiting.id, waiting.secret)
        fold.drop()
    }

    suspend fun keepNewAccount() {
        api.keepNewAccount()
        open()
    }

    suspend fun restoreAccount() {
        api.restore()
        askAgain()
    }

    suspend fun deleteAccount(appleAuthorizationCode: String?) {
        token(fresh = true)
        api.delete(appleAuthorizationCode)
        signOutHere(FarewellReason.DeletedHere, confirmed = true)
    }

    fun askAgain() {
        val current = user ?: return
        fold.unsettle(current.id)
        scope.launch { follow(current) }
    }

    fun openFold() {
        scope.launch { open() }
    }

    fun foreground() {
        inFront = true
        if (registered) live.start() else retryRegistration()
    }

    fun background() {
        inFront = false
        retry?.cancel()
        live.stop()
    }

    fun networkBack() {
        if (!registered) return retryRegistration()
        live.nudge()
        hosts.retry()
    }

    fun retryRegistration() {
        if (user == null || registered) return
        retry?.cancel()
        scope.launch { register() }
    }

    private fun apply(
        session: String,
        signedIn: ClerkUser,
        provider: String?,
    ) {
        sessionId = session
        user = signedIn
        signedInWith = provider
        secrets.write(SAVED, accountJson.encodeToString(Saved.serializer(), Saved(session, signedIn, provider)))
        scope.launch { follow(signedIn) }
    }

    private suspend fun refresh() {
        val client =
            try {
                clerk.clientState()
            } catch (problem: AccountProblem) {
                if (problem.status == AccountProblem.UNAUTHORIZED) signOutHere(confirmed = false)
                return
            }
        val active = client?.activeSession
        val signedIn = active?.user
        if (active == null || signedIn == null) return signOutHere(confirmed = false)
        sessionId = active.id
        user = signedIn
        val via = signedInWith
        secrets.write(SAVED, accountJson.encodeToString(Saved.serializer(), Saved(active.id, signedIn, via)))
        val refreshed = AccountProfile.of(signedIn, via)
        mutableState.update { current ->
            when (current) {
                is AccountState.SignedIn -> current.copy(profile = refreshed)
                is AccountState.Confirming -> current.copy(profile = refreshed)
                is AccountState.Folding -> current.copy(profile = refreshed)
                is AccountState.Deleted -> current.copy(profile = refreshed)
                else -> current
            }
        }
    }

    private suspend fun follow(signedIn: ClerkUser) {
        val profile = AccountProfile.of(signedIn, signedInWith)
        mutableState.value = AccountState.Confirming(profile)
        when (val decision = fold.check(signedIn.id)) {
            FoldGate.Decision.Open -> open()
            is FoldGate.Decision.Ask -> mutableState.value = caughtState(profile, decision.caught)
            is FoldGate.Decision.Confirm ->
                mutableState.value = AccountState.Folding(profile, FoldStep.Confirm(decision.waiting))
        }
    }

    private suspend fun open() {
        val current = user ?: return
        fold.settle(current.id)
        register()
    }

    private suspend fun register() {
        val current = user ?: return
        val profile = AccountProfile.of(current, signedInWith)
        mutableState.update { AccountState.SignedIn(profile, Registration.Registering, signedInHosts(it)) }
        try {
            when (val decision = fold.beforeJoining(signer.key)) {
                FoldGate.Decision.Open -> Unit
                is FoldGate.Decision.Ask -> {
                    mutableState.value = caughtState(profile, decision.caught)
                    return
                }
                is FoldGate.Decision.Confirm -> return
            }
            val challenge = api.challenge()
            val signature = signer.signRegistration(challenge.nonce, current.id)
            val replaces = signer.replacedKeys().filter { it != signer.key }.takeIf { it.isNotEmpty() }
            val phone =
                api.register(
                    DeviceRegistration(
                        key = signer.key,
                        role = DeviceRole.Client,
                        name = signer.name.take(MAX_NAME),
                        platform = DevicePlatform.Android,
                        replaces = replaces,
                        installationId = signer.installationId,
                        nonce = challenge.nonce,
                        signature = signature,
                    ),
                )
            if (replaces != null) signer.clearReplacedKeys(replaces)
            attempt = 0
            mutableState.update { AccountState.SignedIn(profile, Registration.Registered, signedInHosts(it)) }
            parseIsoEpochMs(phone.createdAt)?.let(mutablePhoneRegistered::tryEmit)
            hosts.read()
            if (inFront) live.start()
        } catch (deleting: AccountDeleting) {
            mutableState.value = AccountState.Deleted(profile, deleting.deletesAt)
        } catch (problem: AccountProblem) {
            if (problem.code == ApiCode.ADDRESS_PROVEN) return later { askAgain() }
            val retrying = problem.retryable
            mutableState.update {
                AccountState.SignedIn(profile, Registration.Failed(problemText(problem), retrying), signedInHosts(it))
            }
            if (retrying) later { register() }
        }
    }

    private fun later(work: suspend () -> Unit) {
        retry?.cancel()
        val wait = retryDelayMillis(attempt++, Random.nextDouble())
        retry =
            scope.launch {
                delay(wait)
                work()
            }
    }

    private val registered: Boolean
        get() = (state.value as? AccountState.SignedIn)?.registration == Registration.Registered

    private inner class LiveEvents : LiveAccount.Listener {
        override fun hostsChanged() = hosts.read()

        override fun stashChanged() {
            mutableStash.tryEmit(Unit)
        }

        override fun deviceAdded(key: String) {
            scope.launch {
                try {
                    api.devices().firstOrNull { it.key == key }?.let { mutableNewDevices.emit(it) }
                } catch (ignored: AccountProblem) {
                    Unit
                }
            }
        }

        override fun ready() = hosts.retry()

        override fun gone(reason: RevokeReason) {
            scope.launch { signOutHere(FarewellReason.of(reason), confirmed = true) }
        }
    }

    private companion object {
        const val SAVED = "sikemux.account"
        const val MAX_NAME = 64

        fun parseIsoEpochMs(text: String): Long? =
            try {
                Instant.parse(text).toEpochMilli()
            } catch (_: DateTimeParseException) {
                null
            }
    }
}
