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
}
