package com.nodelike.sikemux.auth

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.RevokeReason
import kotlinx.serialization.Serializable

@Immutable
data class AccountProfile(
    val userId: String,
    val name: String?,
    val imageUrl: String?,
    val providerName: String?,
    val signsInWithApple: Boolean,
) {
    companion object {
        fun of(
            user: ClerkUser,
            signedInWith: String? = null,
        ) = AccountProfile(
            userId = user.id,
            name = user.name,
            imageUrl = user.bestImageUrl(signedInWith),
            providerName = user.providerName(signedInWith),
            signsInWithApple = user.signsInWithApple,
        )
    }
}

enum class FarewellReason {
    Removed,
    Deleted,
    DeletedHere,
    ;

    companion object {
        fun of(reason: RevokeReason): FarewellReason? =
            when (reason) {
                RevokeReason.REMOVED -> Removed
                RevokeReason.ACCOUNT_DELETED -> Deleted
                RevokeReason.SIGNED_OUT, RevokeReason.UNKNOWN -> null
            }
    }
}

@Immutable
@Serializable
data class FoldWaiting(
    val id: String,
    val secret: String,
    val expiresAt: String,
    val words: String,
)

@Immutable
sealed interface FoldStep {
    data class Caught(
        val caught: FoldCatch,
    ) : FoldStep

    data class Confirm(
        val waiting: FoldWaiting,
    ) : FoldStep
}

@Immutable
sealed interface Registration {
    data object Registering : Registration

    data object Registered : Registration

    data class PendingApproval(
        val message: String,
    ) : Registration

    data class Failed(
        val problem: String,
        val retrying: Boolean,
    ) : Registration
}

@Immutable
data class AccountHosts(
    val hosts: List<WireDevice> = emptyList(),
    val loaded: Boolean = false,
    val problem: String? = null,
    val retrying: Boolean = false,
)

@Immutable
sealed interface AccountState {
    data object Loading : AccountState

    data class SignedOut(
        val waiting: FoldWaiting?,
    ) : AccountState

    data class Farewell(
        val reason: FarewellReason,
    ) : AccountState

    data class Confirming(
        val profile: AccountProfile,
    ) : AccountState

    data class Folding(
        val profile: AccountProfile,
        val step: FoldStep,
    ) : AccountState

    data class Deleted(
        val profile: AccountProfile,
        val deletesAt: String,
    ) : AccountState

    data class SignedIn(
        val profile: AccountProfile,
        val registration: Registration,
        val hosts: AccountHosts,
    ) : AccountState

    /** The server refused the kept session. Its hosts stay listed until the person signs in again or out. */
    data class Expired(
        val profile: AccountProfile,
        val hosts: AccountHosts,
    ) : AccountState
}

/** Who this phone is signed in as, also while the server wants them to sign in again. */
val AccountState.keptProfile: AccountProfile?
    get() =
        when (this) {
            is AccountState.SignedIn -> profile
            is AccountState.Expired -> profile
            else -> null
        }

/** Whether there is an account here to sign out of. */
internal val AccountState.hasAccount: Boolean
    get() = this != AccountState.Loading && this !is AccountState.SignedOut && this !is AccountState.Farewell

internal fun AccountState.withProfile(profile: AccountProfile): AccountState =
    when (this) {
        is AccountState.SignedIn -> copy(profile = profile)
        is AccountState.Confirming -> copy(profile = profile)
        is AccountState.Folding -> copy(profile = profile)
        is AccountState.Deleted -> copy(profile = profile)
        else -> this
    }
