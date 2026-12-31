package com.nodelike.sikemux.auth

import android.app.Activity
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.core.AuthMode
import com.nodelike.sikemux.core.RevokeReason
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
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
import okhttp3.OkHttpClient
import kotlin.random.Random

@Stable
class AccountStore(
    val config: AccountConfig,
    private val secrets: SecretStore,
    private val signer: DeviceSigner,
    private val cleanup: SignedOutCleanup,
    private val scope: CoroutineScope,
    http: OkHttpClient = accountHttpClient(),
    now: () -> Long = System::currentTimeMillis,
    oidcClientFactory: ((AccountConfig, SecretStore, OkHttpClient, () -> Long) -> OidcSessionClient)? = null,
) {
    private val savedKey = config.secretKey(SAVED)
    val clerk = ClerkClient(config, secrets, http, now)
    val oidcClient: OidcSessionClient? =
        if (config.authMode == AuthMode.Oidc) {
            oidcClientFactory?.invoke(config, secrets, http, now) ?: OidcSessionClient(config, secrets, http, now)
        } else {
            null
        }
    val api = AccountApi(config, http, onUnauthorized = { if (oidcClient != null) expire() }) { fresh -> token(fresh) }
    private val fold = FoldGate(api, secrets, now, config::secretKey)
    private val live =
        LiveAccount(config, http, signer, secrets, { fresh -> token(fresh) }, scope, LiveEvents(), now)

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

    @Volatile private var oidcUser: OidcUser? = null

    @Volatile private var signedInWith: String? = null
    private var retry: Job? = null
    private var attempt = 0
    private var inFront = true
    private val leaving = Mutex()

    fun load() {
        val oidc = oidcClient
        if (oidc != null) {
            val saved = oidc.savedSession()
            when {
                saved == null -> mutableState.value = AccountState.SignedOut(null)
                saved.expired -> {
                    signedInWith = saved.user.providerName ?: config.oidc?.label
                    mutableState.value =
                        AccountState.Expired(saved.user.toAccountProfile(config.oidc?.label), AccountHosts())
                }
                else -> activateOidc(saved)
            }
            return
        }
        val saved = secrets.read(savedKey)?.takeIf { clerk.hasClientToken }?.let(::decodeSaved)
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

    suspend fun signInWithOidc(
        activity: Activity,
        prompt: String? = null,
    ) {
        val oidc = oidcClient ?: throw AccountProblem(null, "oidc_unconfigured", "OIDC is not configured.")
        val before = oidc.savedSession()?.user?.id
        val session = oidc.signIn(activity, prompt)
        if (before != null && before != session.user.id) {
            retry?.cancel()
            live.forget()
            cleanup.forgetServerData()
            signer.rotate()
            mutableState.value = AccountState.Loading
        }
        activateOidc(session)
    }

    fun activateOidc(session: OidcSession) {
        sessionId = null
        user = null
        oidcUser = session.user
        signedInWith = session.user.providerName ?: config.oidc?.label
        scope.launch { register() }
    }

    suspend fun token(fresh: Boolean = false): String? {
        if (state.value is AccountState.Expired) return null
        val oidc = oidcClient
        if (oidc != null && oidcUser == null && oidc.savedSession() == null) return null
        return try {
            if (oidc != null) oidc.token(fresh) else sessionId?.let { clerk.token(it, fresh) }
        } catch (problem: AccountProblem) {
            val refused = problem.status == AccountProblem.UNAUTHORIZED
            when {
                oidc != null -> if (refused) expire()
                refused || problem.status == AccountProblem.NOT_FOUND -> signOutHere(confirmed = false)
            }
            throw problem
        }
    }

    private fun expire() {
        val label = config.oidc?.label
        val profile = currentProfile ?: oidcClient?.savedSession()?.user?.toAccountProfile(label) ?: return
        retry?.cancel()
        live.stop()
        oidcClient?.markExpired()
        oidcUser = null
        mutableState.update { expiredStateOf(it, profile) }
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
            live.forget()
            // Giving up on a first sign-in is not signing out, so the rest of the phone stays as it was.
            if (state.value.hasAccount) cleanup.forgetAccountData()
            if (!confirmed) signer.rotate()
            val oidc = oidcClient
            if (oidc != null) {
                // Forgets the session before this returns; only telling the server is left to finish later.
                scope.launch(start = CoroutineStart.UNDISPATCHED) { oidc.logout() }
            } else {
                sessionId?.let { runCatching { clerk.removeSession(it) } }
                clerk.forget()
            }
            secrets.write(savedKey, null)
            sessionId = null
            user = null
            oidcUser = null
            signedInWith = null
            mutableState.update { current ->
                signedOutStateOf(current, farewell, if (oidc == null) fold.waiting else null)
            }
        } finally {
            leaving.unlock()
        }
    }

    fun dismissFarewell() {
        mutableState.value = AccountState.SignedOut(if (oidcClient == null) fold.waiting else null)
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

    suspend fun keepNewAccount() = api.keepNewAccount().also { open() }

    suspend fun restoreAccount() = api.restore().also { askAgain() }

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
        if (registered) live.start() else retryRegistration(quiet = true)
    }

    fun background() {
        inFront = false
        retry?.cancel()
        live.stop()
    }

    fun networkBack() {
        if (registered) {
            live.nudge()
            hosts.retry()
        } else {
            retryRegistration(quiet = true)
        }
    }

    fun retryRegistration(quiet: Boolean = false) {
        if (currentUserId == null || registered) return
        retry?.cancel()
        if (!quiet) attempt = 0
        scope.launch { register() }
    }

    private val currentUserId: String? get() = user?.id ?: oidcUser?.id
    private val currentProfile: AccountProfile?
        get() = user?.let { AccountProfile.of(it, signedInWith) } ?: oidcUser?.toAccountProfile(config.oidc?.label)

    private fun apply(
        session: String,
        signedIn: ClerkUser,
        provider: String?,
    ) {
        sessionId = session
        user = signedIn
        oidcUser = null
        signedInWith = provider
        secrets.write(savedKey, SavedAccount(session, signedIn, provider).encoded())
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
        secrets.write(savedKey, SavedAccount(active.id, signedIn, via).encoded())
        val refreshed = AccountProfile.of(signedIn, via)
        mutableState.update { it.withProfile(refreshed) }
    }

    private val follow: suspend (ClerkUser) -> Unit = { signedIn ->
        val profile = AccountProfile.of(signedIn, signedInWith)
        mutableState.value = AccountState.Confirming(profile)
        when (val decision = fold.check(signedIn.id)) {
            FoldGate.Decision.Open -> open()
            is FoldGate.Decision.Ask -> mutableState.value = caughtStateOf(profile, decision.caught)
            is FoldGate.Decision.Confirm ->
                mutableState.value = AccountState.Folding(profile, FoldStep.Confirm(decision.waiting))
        }
    }

    private val open: suspend () -> Unit = {
        val current = user
        if (current != null) {
            fold.settle(current.id)
            register()
        }
    }

    private suspend fun register() {
        val userId = currentUserId ?: return
        val profile = currentProfile ?: return
        when (
            val outcome =
                performDeviceRegistration(
                    userId = userId,
                    profile = profile,
                    isOidc = oidcClient != null,
                    api = api,
                    fold = fold,
                    signer = signer,
                    mutableState = mutableState,
                    quiet = attempt > 0,
                )
        ) {
            is RegisterOutcome.Registered -> {
                attempt = 0
                outcome.createdAtMs?.let(mutablePhoneRegistered::tryEmit)
                hosts.read()
                if (inFront) live.start()
            }
            RegisterOutcome.AskAgainLater, RegisterOutcome.RetryLater -> {
                retry?.cancel()
                val wait = retryDelayMillis(attempt++, Random.nextDouble())
                retry =
                    scope.launch {
                        delay(wait)
                        if (outcome == RegisterOutcome.AskAgainLater) askAgain() else register()
                    }
            }
            RegisterOutcome.Stop -> Unit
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

        override fun lost() = hosts.read()

        override fun gone(reason: RevokeReason) {
            scope.launch { signOutHere(FarewellReason.of(reason), confirmed = true) }
        }

        override fun expired() {
            if (oidcClient != null) expire()
        }
    }

    private companion object {
        const val SAVED = "sikemux.account"
    }
}
