package com.nodelike.sikemux.auth

import androidx.compose.runtime.Immutable
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

@Serializable(with = ClerkStatusSerializer::class)
enum class ClerkStatus(
    override val wire: String,
) : WireValue {
    Complete("complete"),
    Active("active"),
    Transferable("transferable"),
    NeedsFirstFactor("needs_first_factor"),
    NeedsSecondFactor("needs_second_factor"),
    NeedsClientTrust("needs_client_trust"),
    Other("other"),
}

object ClerkStatusSerializer : WireEnumSerializer<ClerkStatus>("ClerkStatus", ClerkStatus.entries, ClerkStatus.Other)

@Immutable
@Serializable
data class ClerkFactor(
    val strategy: String,
    @SerialName("email_address_id") val emailAddressId: String? = null,
)

@Immutable
@Serializable
data class ClerkVerification(
    val status: ClerkStatus? = null,
    @SerialName("external_verification_redirect_url") val externalVerificationRedirectUrl: String? = null,
)

@Immutable
@Serializable
data class ClerkSignIn(
    val id: String,
    val status: ClerkStatus,
    @SerialName("supported_first_factors") val supportedFirstFactors: List<ClerkFactor>? = null,
    @SerialName("supported_second_factors") val supportedSecondFactors: List<ClerkFactor>? = null,
    @SerialName("first_factor_verification") val firstFactorVerification: ClerkVerification? = null,
    @SerialName("created_session_id") val createdSessionId: String? = null,
)

@Immutable
@Serializable
data class ClerkSignUp(
    val id: String,
    val status: ClerkStatus,
    @SerialName("created_session_id") val createdSessionId: String? = null,
)

@Immutable
@Serializable
data class ClerkSessionVerification(
    val status: ClerkStatus,
    @SerialName("supported_first_factors") val supportedFirstFactors: List<ClerkFactor>? = null,
)

@Immutable
@Serializable
data class ClerkEmailAddress(
    val id: String,
    @SerialName("email_address") val emailAddress: String,
)

@Immutable
@Serializable
data class ClerkExternalAccount(
    val provider: String,
    @SerialName("updated_at") val updatedAt: Long? = null,
    @SerialName("avatar_url") val avatarUrl: String? = null,
    @SerialName("image_url") val imageUrl: String? = null,
)

@Immutable
@Serializable
data class ClerkUser(
    val id: String,
    @SerialName("first_name") val firstName: String? = null,
    @SerialName("last_name") val lastName: String? = null,
    @SerialName("image_url") val imageUrl: String? = null,
    @SerialName("has_image") val hasImage: Boolean = false,
    @SerialName("primary_email_address_id") val primaryEmailAddressId: String? = null,
    @SerialName("email_addresses") val emailAddresses: List<ClerkEmailAddress> = emptyList(),
    @SerialName("external_accounts") val externalAccounts: List<ClerkExternalAccount> = emptyList(),
    @SerialName("password_enabled") val passwordEnabled: Boolean = false,
) {
    val name: String?
        get() = listOfNotNull(firstName, lastName).joinToString(" ").trim().ifEmpty { null }

    val email: String?
        get() =
            (emailAddresses.firstOrNull { it.id == primaryEmailAddressId } ?: emailAddresses.firstOrNull())
                ?.emailAddress

    val providerName: String?
        get() = providerName(signedInWith = null)

    fun providerName(signedInWith: String?): String? {
        if (!signedInWith.isNullOrBlank()) {
            if (signedInWith.equals("email", ignoreCase = true)) return null
            return PROVIDER_NAMES[signedInWith.lowercase().removePrefix("oauth_")] ?: signedInWith
        }
        val latest = externalAccounts.maxByOrNull { it.updatedAt ?: Long.MIN_VALUE }
        val ordered = if (latest?.updatedAt != null) listOf(latest) + externalAccounts else externalAccounts
        return ordered.firstNotNullOfOrNull { PROVIDER_NAMES[it.provider.removePrefix("oauth_")] }
    }

    fun bestImageUrl(signedInWith: String? = null): String? {
        if (hasImage && !imageUrl.isNullOrBlank()) return imageUrl
        val preferred =
            signedInWith?.lowercase()?.removePrefix("oauth_")?.let { key ->
                externalAccounts.firstOrNull { it.provider.removePrefix("oauth_") == key }
            }
        val ordered =
            listOfNotNull(preferred) + externalAccounts.sortedByDescending { it.updatedAt ?: Long.MIN_VALUE }
        return ordered.firstNotNullOfOrNull { account ->
            account.avatarUrl?.takeIf { it.isNotBlank() } ?: account.imageUrl?.takeIf { it.isNotBlank() }
        }
    }

    val signsInWithApple: Boolean
        get() = externalAccounts.any { it.provider.removePrefix("oauth_") == "apple" }

    private companion object {
        val PROVIDER_NAMES =
            mapOf("google" to "Google", "github" to "GitHub", "apple" to "Apple", "microsoft" to "Microsoft")
    }
}

@Immutable
@Serializable
data class ClerkToken(
    val jwt: String,
)

@Immutable
@Serializable
data class ClerkSession(
    val id: String,
    val status: ClerkStatus,
    val user: ClerkUser? = null,
    @SerialName("last_active_token") val lastActiveToken: ClerkToken? = null,
)

@Immutable
@Serializable
data class ClerkClientState(
    val sessions: List<ClerkSession> = emptyList(),
    @SerialName("last_active_session_id") val lastActiveSessionId: String? = null,
) {
    val activeSession: ClerkSession?
        get() =
            sessions.firstOrNull { it.id == lastActiveSessionId && it.status == ClerkStatus.Active }
                ?: sessions.firstOrNull { it.status == ClerkStatus.Active }
}
