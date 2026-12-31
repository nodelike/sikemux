package com.nodelike.sikemux.auth

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update
import java.time.Instant
import java.time.format.DateTimeParseException

internal sealed interface RegisterOutcome {
    data class Registered(
        val createdAtMs: Long?,
    ) : RegisterOutcome

    data object Stop : RegisterOutcome

    data object AskAgainLater : RegisterOutcome

    data object RetryLater : RegisterOutcome
}

internal suspend fun performDeviceRegistration(
    userId: String,
    profile: AccountProfile,
    isOidc: Boolean,
    api: AccountApi,
    fold: FoldGate,
    signer: DeviceSigner,
    mutableState: MutableStateFlow<AccountState>,
    quiet: Boolean,
): RegisterOutcome {
    mutableState.update {
        if (quiet && it is AccountState.SignedIn) {
            it
        } else {
            AccountState.SignedIn(profile, Registration.Registering, signedInHostsOf(it))
        }
    }
    return try {
        if (!isOidc) {
            when (val decision = fold.beforeJoining(signer.key)) {
                FoldGate.Decision.Open -> Unit
                is FoldGate.Decision.Ask -> {
                    mutableState.value = caughtStateOf(profile, decision.caught)
                    return RegisterOutcome.Stop
                }
                is FoldGate.Decision.Confirm -> return RegisterOutcome.Stop
            }
        }
        val challenge = api.challenge()
        val signature = signer.signRegistration(challenge.nonce, userId)
        val replaces = signer.replacedKeys().filter { it != signer.key }.takeIf { it.isNotEmpty() }
        val phone =
            api.register(
                DeviceRegistration(
                    key = signer.key,
                    role = DeviceRole.Client,
                    name = signer.name.take(MAX_DEVICE_NAME),
                    platform = DevicePlatform.Android,
                    replaces = replaces,
                    installationId = signer.installationId,
                    nonce = challenge.nonce,
                    signature = signature,
                ),
            )
        if (replaces != null) signer.clearReplacedKeys(replaces)
        mutableState.update { AccountState.SignedIn(profile, Registration.Registered, signedInHostsOf(it)) }
        RegisterOutcome.Registered(parseIsoEpochMs(phone.createdAt))
    } catch (deleting: AccountDeleting) {
        mutableState.value = AccountState.Deleted(profile, deleting.deletesAt)
        RegisterOutcome.Stop
    } catch (problem: AccountProblem) {
        classifyRegisterProblem(profile, problem, mutableState)
    }
}

private fun classifyRegisterProblem(
    profile: AccountProfile,
    problem: AccountProblem,
    mutableState: MutableStateFlow<AccountState>,
): RegisterOutcome {
    if (mutableState.value !is AccountState.SignedIn) return RegisterOutcome.Stop
    if (problem.code == ApiCode.ADDRESS_PROVEN) return RegisterOutcome.AskAgainLater
    if (problem.code == ApiCode.DEVICE_PENDING_APPROVAL) {
        mutableState.update {
            AccountState.SignedIn(profile, Registration.PendingApproval(problemText(problem)), signedInHostsOf(it))
        }
        return RegisterOutcome.RetryLater
    }
    val retrying = problem.retryable
    mutableState.update {
        AccountState.SignedIn(profile, Registration.Failed(problemText(problem), retrying), signedInHostsOf(it))
    }
    return if (retrying) RegisterOutcome.RetryLater else RegisterOutcome.Stop
}

internal fun expiredStateOf(
    current: AccountState,
    profile: AccountProfile,
): AccountState =
    if (current is AccountState.SignedOut || current is AccountState.Farewell) {
        current
    } else {
        AccountState.Expired(profile, signedInHostsOf(current))
    }

internal fun signedOutStateOf(
    current: AccountState,
    farewell: FarewellReason?,
    waiting: FoldWaiting?,
): AccountState {
    val kept = (current as? AccountState.Farewell)?.reason
    val keepsHere = kept == FarewellReason.DeletedHere && farewell == FarewellReason.Deleted
    val reason = if (keepsHere) kept else farewell
    return reason?.let(AccountState::Farewell) ?: AccountState.SignedOut(waiting)
}

internal fun signedInHostsOf(state: AccountState): AccountHosts =
    when (state) {
        is AccountState.SignedIn -> state.hosts
        is AccountState.Expired -> state.hosts
        else -> AccountHosts()
    }

internal fun caughtStateOf(
    profile: AccountProfile,
    caught: FoldCatch,
): AccountState =
    caught.deletesAt?.let { AccountState.Deleted(profile, it) }
        ?: AccountState.Folding(profile, FoldStep.Caught(caught))

private fun parseIsoEpochMs(text: String): Long? =
    try {
        Instant.parse(text).toEpochMilli()
    } catch (_: DateTimeParseException) {
        null
    }

private const val MAX_DEVICE_NAME = 64
